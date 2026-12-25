//! Finds the FM gain of a station that has never been tuned before while it is playing.
//!
//! The sweep in `optimize_fm_gain` needs about 300 ms of silence. This search starts from a
//! gain that is already usable and only moves when the station is weak or overloads the ADC,
//! one neighbouring step at a time.

pub const DEFAULT_GAIN_DB: f32 = 34.0;
const STEPS: [f32; 7] = [26.0, 34.0, 40.0, 44.0, 48.0, 52.0, 56.0];
const MAX_CLEAN_PEAK: f32 = 0.78;
/// Stereo blend and high blend are fully open here. More gain would not be audible.
const GOOD_SNR_DB: f32 = 26.0;
const MIN_IMPROVEMENT_DB: f32 = 0.4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Wait,
    Set(f32),
    /// Final gain and the SNR measured there.
    Done(f32, f32),
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Start,
    Up,
    Down,
}

pub struct GainSearch {
    index: usize,
    start: usize,
    best: Option<(usize, f32)>,
    phase: Phase,
    /// Meter reading that is the first to be measured entirely with the current gain.
    ready_at: u64,
}

impl GainSearch {
    /// Snaps the estimate to a step. Apply `gain()` before the first `update`.
    pub fn new(estimate_db: f32) -> Self {
        let index = (0..STEPS.len())
            .min_by(|&a, &b| {
                (STEPS[a] - estimate_db)
                    .abs()
                    .total_cmp(&(STEPS[b] - estimate_db).abs())
            })
            .expect("gain steps");
        Self {
            index,
            start: index,
            best: None,
            phase: Phase::Start,
            ready_at: 1,
        }
    }

    pub fn gain(&self) -> f32 {
        STEPS[self.index]
    }

    /// `reading` counts the SNR measurements since the receiver was (re)started.
    pub fn update(&mut self, reading: u64, snr_db: f32, peak: f32) -> Action {
        if reading < self.ready_at {
            return Action::Wait;
        }
        let clean = peak < MAX_CLEAN_PEAK;
        let better = clean
            && self
                .best
                .is_none_or(|(_, best)| snr_db > best + MIN_IMPROVEMENT_DB);
        if better {
            self.best = Some((self.index, snr_db));
        }
        let next = match self.phase {
            Phase::Start if clean && snr_db >= GOOD_SNR_DB => None,
            Phase::Start if clean => {
                self.phase = Phase::Up;
                self.up().or_else(|| self.down_from_start())
            }
            Phase::Start => self.down_from_start(),
            Phase::Up if better => self.up(),
            // The first step up did not help: try the other direction once.
            Phase::Up if self.best.is_some_and(|(index, _)| index == self.start) => {
                self.down_from_start()
            }
            Phase::Up => None,
            // Keep going down while the ADC still overloads.
            Phase::Down if better || self.best.is_none() => self.index.checked_sub(1),
            Phase::Down => None,
        };
        if let Some(index) = next {
            self.index = index;
            // The reading in progress still contains samples from the previous gain.
            self.ready_at = reading + 2;
            return Action::Set(self.gain());
        }
        let (index, snr) = self.best.unwrap_or((self.index, snr_db));
        self.index = index;
        Action::Done(self.gain(), snr)
    }

    fn up(&self) -> Option<usize> {
        Some(self.index + 1).filter(|&index| index < STEPS.len())
    }

    fn down_from_start(&mut self) -> Option<usize> {
        self.phase = Phase::Down;
        self.start.checked_sub(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the search against a station model, returns every gain that was applied.
    fn run(estimate: f32, model: impl Fn(f32) -> (f32, f32)) -> (Vec<f32>, f32) {
        let mut search = GainSearch::new(estimate);
        let mut applied = vec![search.gain()];
        for reading in 1..40 {
            let (snr, peak) = model(*applied.last().unwrap());
            match search.update(reading, snr, peak) {
                Action::Wait => {}
                Action::Set(gain) => applied.push(gain),
                Action::Done(gain, _) => return (applied, gain),
            }
        }
        panic!("gain search did not finish: {applied:?}");
    }

    #[test]
    fn strong_station_keeps_the_first_gain_without_any_step() {
        assert_eq!(run(35.0, |_| (28.0, 0.1)), (vec![34.0], 34.0));
    }

    #[test]
    fn weak_station_climbs_only_while_snr_improves() {
        let (applied, gain) = run(34.0, |gain| (12.0 - (gain - 46.0).abs() * 0.3, 0.1));
        assert_eq!(gain, 44.0);
        assert_eq!(applied, [34.0, 40.0, 44.0, 48.0]);
    }

    #[test]
    fn overloaded_front_end_goes_down_until_the_adc_is_clean() {
        let (applied, gain) = run(44.0, |gain| (15.0, if gain > 30.0 { 0.97 } else { 0.4 }));
        assert_eq!((applied, gain), (vec![44.0, 40.0, 34.0, 26.0], 26.0));
        // A blocker nearby can also make less gain sound better without clipping.
        let (_, gain) = run(44.0, |gain| (50.0 - gain, 0.3));
        assert_eq!(gain, 26.0);
    }

    #[test]
    fn a_reading_that_spans_a_gain_change_is_ignored() {
        let mut search = GainSearch::new(34.0);
        assert_eq!(search.update(1, 10.0, 0.1), Action::Set(40.0));
        assert_eq!(search.update(1, 10.0, 0.1), Action::Wait);
        assert_eq!(search.update(2, 10.0, 0.1), Action::Wait);
        assert_eq!(search.update(3, 12.0, 0.1), Action::Set(44.0));
    }
}
