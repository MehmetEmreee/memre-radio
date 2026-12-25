use crate::dsp::{AUDIO_RATE, FRAME_SAMPLES};
use std::collections::VecDeque;

type Stereo = [i16; 2];
const FRAME: usize = FRAME_SAMPLES / 2;
/// Audio may be slowed down by at most this much. A tempo change becomes noticeable at about 5 %.
const MAX_STRETCH: f32 = 0.02;
/// One splice repeats 2.5–20 ms, and only where the audio repeats itself anyway.
const MIN_LAG: usize = AUDIO_RATE as usize / 400;
const MAX_LAG: usize = FRAME;
const MIN_SIMILARITY: f32 = 0.9;
/// Below this level (about -55 dBFS) any splice is inaudible.
const QUIET_RMS: f32 = 60.0;
const ALIGN_STEP: usize = AUDIO_RATE as usize / 2000;
const ALIGN_POINTS: usize = 240;

#[derive(Default)]
pub struct FmBuffer {
    /// Up to `MAX_LAG` played samples, then the unplayed ones.
    pcm: VecDeque<Stereo>,
    played: usize,
    /// Samples that may be repeated without exceeding `MAX_STRETCH`.
    credit: f32,
    /// Pending jump relative to the play position, crossfaded over the next frame.
    jump: isize,
}

impl FmBuffer {
    pub fn push(&mut self, frame: &[i16; FRAME_SAMPLES]) {
        self.pcm.extend(frame.chunks_exact(2).map(|p| [p[0], p[1]]));
    }

    fn unplayed(&self) -> usize {
        self.pcm.len() - self.played
    }

    pub fn millis(&self) -> usize {
        self.unplayed() / (AUDIO_RATE as usize / 1000)
    }

    pub fn trim_to_ms(&mut self, target_ms: usize) {
        let target = target_ms * (AUDIO_RATE as usize / 1000);
        self.jump = self.unplayed().saturating_sub(target) as isize;
    }

    /// Moves the play position. Going back is limited to the last 20 ms.
    pub fn shift_ms(&mut self, ms: i32) {
        self.jump = ms as isize * (AUDIO_RATE as isize / 1000);
    }

    pub fn pop(&mut self, fill_reserve: bool) -> Option<[i16; FRAME_SAMPLES]> {
        if self.unplayed() < FRAME {
            return None;
        }
        let read = self.played;
        let latest = (self.pcm.len() - FRAME) as isize;
        let mut start = (read as isize + std::mem::take(&mut self.jump)).clamp(0, latest) as usize;
        if fill_reserve && start == read {
            self.credit = (self.credit + FRAME as f32 * MAX_STRETCH).min(1.5 * MAX_LAG as f32);
            if let Some(lag) = self.repeatable(read) {
                self.credit -= lag as f32;
                start = read - lag;
            }
        }
        let samples = self.pcm.make_contiguous();
        let mut packet = [0; FRAME_SAMPLES];
        for (i, out) in packet.chunks_exact_mut(2).enumerate() {
            let pair = if start == read {
                samples[read + i]
            } else {
                blend(samples[read + i], samples[start + i], i as f32 / FRAME as f32)
            };
            out.copy_from_slice(&pair);
        }
        self.played = start + FRAME;
        self.pcm.drain(..self.played.saturating_sub(MAX_LAG));
        self.played = self.played.min(MAX_LAG);
        Some(packet)
    }

    /// Finds how far back playback can jump so that the next frame crossfades into a copy of
    /// itself. The whole frame is compared, so an attack or a syllable is never repeated.
    fn repeatable(&mut self, read: usize) -> Option<usize> {
        let longest = (self.credit as usize).min(MAX_LAG).min(read);
        if longest < MIN_LAG {
            return None;
        }
        let samples = self.pcm.make_contiguous();
        let next = &samples[read..read + FRAME];
        let power: f32 = next.iter().flatten().map(|&v| f32::from(v).powi(2)).sum();
        if (power / FRAME_SAMPLES as f32).sqrt() < QUIET_RMS {
            return Some(longest);
        }
        let score = |lag: usize| similarity(next, &samples[read - lag..read - lag + FRAME]);
        let coarse = (MIN_LAG..=longest)
            .step_by(4)
            .max_by(|&a, &b| score(a).total_cmp(&score(b)))?;
        let lag = (coarse.saturating_sub(3).max(MIN_LAG)..=(coarse + 3).min(longest))
            .max_by(|&a, &b| score(a).total_cmp(&score(b)))?;
        (score(lag) >= MIN_SIMILARITY).then_some(lag)
    }

    /// How much louder FM is than DAB+, measured on the same programme when `offset_ms` is known.
    pub fn level_ratio(
        &mut self,
        dab: &VecDeque<[i16; FRAME_SAMPLES]>,
        offset_ms: Option<i32>,
    ) -> f32 {
        const LENGTH: usize = 12 * FRAME;
        let skip = |ms: i32| ms.max(0) as usize * (AUDIO_RATE as usize / 1000);
        let offset = offset_ms.unwrap_or(0);
        let rms = |samples: &mut dyn Iterator<Item = i16>| {
            let (sum, count) = samples.fold((0.0_f32, 0), |(sum, count), v| {
                (sum + f32::from(v).powi(2), count + 1)
            });
            (sum / count.max(1) as f32).sqrt()
        };
        let fm = rms(
            &mut self
                .pcm
                .iter()
                .skip(self.played + skip(offset))
                .take(LENGTH)
                .flatten()
                .copied(),
        );
        let dab = rms(
            &mut dab
                .iter()
                .flatten()
                .copied()
                .skip(2 * skip(-offset))
                .take(2 * LENGTH),
        );
        // Different moments of the programme say less about the level difference.
        let limit = if offset_ms.is_some() { 2.0 } else { 1.4 };
        if fm.min(dab) > 64.0 {
            (fm / dab).clamp(1.0 / limit, limit)
        } else {
            1.0
        }
    }

    pub fn alignment(&mut self, dab: &VecDeque<[i16; FRAME_SAMPLES]>) -> (Option<i32>, f32) {
        let fm: Vec<_> = self
            .pcm
            .make_contiguous()[self.played..]
            .chunks_exact(ALIGN_STEP)
            .map(|part| part.iter().map(|&p| mono(p)).sum::<f32>() / ALIGN_STEP as f32)
            .collect();
        let dab: Vec<_> = dab
            .iter()
            .take(12)
            .flat_map(|frame| {
                frame
                    .chunks_exact(ALIGN_STEP * 2)
                    .map(|part| part.iter().map(|&v| f32::from(v)).sum::<f32>() / ALIGN_STEP as f32)
            })
            .collect();
        if fm.len() < ALIGN_POINTS || dab.len() < ALIGN_POINTS {
            return (None, 0.0);
        }
        // Search both directions. A positive offset is FM still in the
        // queue, a negative offset skips audio the listener just heard.
        let min = -(i32::try_from(dab.len() - ALIGN_POINTS).unwrap_or(0));
        let max = i32::try_from(fm.len() - ALIGN_POINTS).unwrap_or(0);
        let scores: Vec<_> = (min..=max)
            .map(|offset| {
                let f = offset.max(0) as usize;
                let d = (-offset).max(0) as usize;
                let score = correlation(&fm[f..f + ALIGN_POINTS], &dab[d..d + ALIGN_POINTS]);
                (offset, score)
            })
            .collect();
        let &(offset, score) = scores
            .iter()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .expect("lag zero");
        let ambiguous = scores
            .iter()
            .any(|&(other, value)| (offset - other).abs() > 60 && value > score - 0.09);
        if score >= 0.68 && !ambiguous {
            (Some(offset / 2), score)
        } else {
            (None, score)
        }
    }
}

/// Starts a DAB+ service as soon as one superframe and its delivery jitter are covered, then
/// builds the full reserve unnoticeably instead of making the listener wait for it.
#[derive(Default)]
pub struct DabStart {
    pcm: FmBuffer,
    playing: bool,
    filling: bool,
}

impl DabStart {
    const START_MS: usize = 160;
    const RESERVE_MS: usize = 320;

    pub fn push(&mut self, frame: &[i16; FRAME_SAMPLES]) {
        self.pcm.push(frame);
    }

    pub fn millis(&self) -> usize {
        self.pcm.millis()
    }

    pub fn ready(&mut self) -> bool {
        if !self.playing && self.millis() >= Self::START_MS {
            self.playing = true;
            self.filling = true;
        }
        self.playing
    }

    /// `None` is an underrun: playback waits for `ready` again.
    pub fn pop(&mut self) -> Option<[i16; FRAME_SAMPLES]> {
        self.filling &= self.millis() < Self::RESERVE_MS;
        let frame = self.pcm.pop(self.filling);
        self.playing = frame.is_some();
        frame
    }
}

fn mono(pair: Stereo) -> f32 {
    f32::from(pair[0]) + f32::from(pair[1])
}

/// Normalised correlation over both channels.
fn similarity(a: &[Stereo], b: &[Stereo]) -> f32 {
    let (dot, power_a, power_b) = a.iter().step_by(4).zip(b.iter().step_by(4)).fold(
        (0.0, 0.0, 0.0),
        |(dot, aa, bb), (a, b)| {
            let (a, b) = (a.map(f32::from), b.map(f32::from));
            (
                dot + a[0] * b[0] + a[1] * b[1],
                aa + a[0] * a[0] + a[1] * a[1],
                bb + b[0] * b[0] + b[1] * b[1],
            )
        },
    );
    dot / (power_a * power_b).sqrt().max(1.0)
}

fn correlation(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len() as f32;
    let (sum_a, sum_b, dot, aa, bb) = a.iter().zip(b).fold(
        (0.0, 0.0, 0.0, 0.0, 0.0),
        |(sa, sb, ab, aa, bb), (&a, &b)| (sa + a, sb + b, ab + a * b, aa + a * a, bb + b * b),
    );
    let energy_a = aa - sum_a * sum_a / n;
    let energy_b = bb - sum_b * sum_b / n;
    if energy_a.min(energy_b) < n * 64.0 * 64.0 {
        return 0.0;
    }
    (dot - sum_a * sum_b / n) / (energy_a * energy_b).sqrt()
}

fn blend(a: Stereo, b: Stereo, weight: f32) -> Stereo {
    std::array::from_fn(|i| {
        (f32::from(a[i]) * (1.0 - weight) + f32::from(b[i]) * weight).round() as i16
    })
}

/// Short crossfade from FM to DAB+. The level difference then fades out over two seconds.
#[derive(Default)]
pub struct FmDabFade {
    frames: usize,
    gain: f32,
    aligned: bool,
}

impl FmDabFade {
    const FADE_FRAMES: usize = 3;
    const GAIN_FRAMES: usize = 100;

    pub fn new(gain: f32, aligned: bool) -> Self {
        tracing::info!(gain, aligned, "FM → DAB+ PCM");
        Self {
            frames: 0,
            gain,
            aligned,
        }
    }

    pub fn render(&mut self, fm: Option<&[i16; FRAME_SAMPLES]>, dab: &mut [i16; FRAME_SAMPLES]) {
        if self.frames >= Self::GAIN_FRAMES {
            return;
        }
        for (i, out) in dab.chunks_exact_mut(2).enumerate() {
            let position = self.frames * FRAME + i;
            let gain = 1.0
                + (self.gain - 1.0) * (1.0 - position as f32 / (Self::GAIN_FRAMES * FRAME) as f32);
            let weight = (position as f32 / (Self::FADE_FRAMES * FRAME - 1) as f32).min(1.0);
            // Equal copies add up in amplitude, different moments of a programme in power.
            let (old, new) = if self.aligned {
                (1.0 - weight, weight)
            } else {
                ((1.0 - weight).sqrt(), weight.sqrt())
            };
            for (channel, sample) in out.iter_mut().enumerate() {
                let dab = f32::from(*sample) * gain;
                *sample = match fm {
                    Some(fm) => f32::from(fm[i * 2 + channel]) * old + dab * new,
                    None => dab,
                }
                .round() as i16;
            }
        }
        self.frames += 1;
    }

    pub fn mixing(&self) -> bool {
        self.frames < Self::FADE_FRAMES
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligns_unplayed_fm_against_a_level_shifted_dab_copy() {
        // An aperiodic signal avoids ambiguous offsets. Each pseudo-random
        // value occupies one analysis sample in both sources.
        let mut seed = 71_u32;
        let mut signal = Vec::new();
        for _ in 0..2000 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            signal.extend(std::iter::repeat_n(
                (seed >> 19) as i16 - 4096,
                ALIGN_STEP * 2,
            ));
        }
        let mut fm = FmBuffer::default();
        for frame in signal.chunks_exact(FRAME_SAMPLES) {
            fm.push(frame.try_into().unwrap());
        }
        let offset = 240 * ALIGN_STEP * 2;
        let dab = signal[offset..]
            .chunks_exact(FRAME_SAMPLES)
            .take(12)
            .map(|frame| std::array::from_fn(|i| frame[i] / 2))
            .collect();
        let (lag, score) = fm.alignment(&dab);
        assert_eq!(lag, Some(120));
        assert!(score > 0.99);
    }

    /// Harmonics of a slowly gliding voice, as stereo frames.
    fn voice(frames: usize) -> Vec<[i16; FRAME_SAMPLES]> {
        let mut phase = 0.0_f32;
        let mut samples = (0..frames * FRAME).flat_map(|i| {
            phase += std::f32::consts::TAU * (150.0 + 30.0 * (i as f32 / 30_000.0).sin()) / 48_000.0;
            let value: f32 = (1..12).map(|h| (phase * h as f32).sin() / h as f32).sum();
            [(value * 5000.0) as i16, (value * 4000.0) as i16]
        });
        (0..frames)
            .map(|_| std::array::from_fn(|_| samples.next().unwrap()))
            .collect()
    }

    #[test]
    fn the_reserve_grows_without_an_audible_tempo_change_or_click() {
        let mut fm = FmBuffer::default();
        let mut heard = Vec::new();
        let steepest = |samples: &[i16]| {
            samples
                .chunks_exact(2)
                .collect::<Vec<_>>()
                .windows(2)
                .map(|p| (i32::from(p[1][0]) - i32::from(p[0][0])).abs())
                .max()
                .unwrap()
        };
        let input = voice(1000);
        for frame in &input[..4] {
            fm.push(frame);
        }
        for frame in &input[4..] {
            fm.push(frame);
            heard.extend(fm.pop(true).unwrap());
        }
        let grown = fm.millis() as f32 - 80.0;
        let tempo_change = grown / (996.0 * 20.0);
        assert!((0.008..=0.021).contains(&tempo_change), "{tempo_change}");
        assert!(steepest(&heard) <= steepest(&input.concat()) * 11 / 10);
    }

    #[test]
    fn audio_that_does_not_repeat_is_never_stretched() {
        let mut seed = 5_u32;
        let mut fm = FmBuffer::default();
        for _ in 0..200 {
            let frame = std::array::from_fn(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 18) as i16 - 8192
            });
            fm.push(&frame);
            assert_eq!(fm.pop(true), Some(frame));
        }
    }

    #[test]
    fn trimming_and_shifting_crossfade_to_the_new_position() {
        let input = voice(20);
        let mut fm = FmBuffer::default();
        input.iter().for_each(|frame| fm.push(frame));
        assert_eq!(fm.pop(false), Some(input[0]));
        fm.trim_to_ms(80);
        let jump = fm.pop(false).unwrap();
        assert_eq!(jump[..2], input[1][..2]);
        assert_eq!(fm.millis(), 60);
        assert_eq!(fm.pop(false), Some(input[17]));
        fm.shift_ms(-10);
        fm.pop(false).unwrap();
        assert_eq!(fm.millis(), 30);
    }

    #[test]
    fn level_is_compared_on_the_same_part_of_the_programme() {
        let input = voice(40);
        let mut fm = FmBuffer::default();
        input.iter().for_each(|frame| fm.push(frame));
        let dab = input[10..30].iter().map(|f| f.map(|v| v / 2)).collect();
        let ratio = fm.level_ratio(&dab, Some(200));
        assert!((ratio - 2.0).abs() < 0.01, "{ratio}");
        assert_eq!(fm.level_ratio(&dab, None), 1.4);
    }

    #[test]
    fn dab_start_plays_early_and_grows_its_reserve_without_gaps() {
        let mut start = DabStart::default();
        let mut phase = 0.0_f32;
        let mut tone = || {
            let mut frame = [0; FRAME_SAMPLES];
            for pair in frame.chunks_exact_mut(2) {
                pair.fill((phase.sin() * 9000.0) as i16);
                phase = (phase + 0.06) % std::f32::consts::TAU;
            }
            frame
        };
        for _ in 0..7 {
            start.push(&tone());
            assert!(!start.ready());
        }
        start.push(&tone());
        // One superframe every 120 ms, first one due 60 ms after the start.
        let (mut heard, mut last) = (Vec::new(), None);
        for tick in 0..600 {
            if tick % 6 == 3 {
                (0..6).for_each(|_| start.push(&tone()));
            }
            assert!(start.ready());
            heard.extend(start.pop().expect("no underrun"));
            last = Some(start.millis());
        }
        for pair in heard.chunks_exact(2).collect::<Vec<_>>().windows(2) {
            assert!((i32::from(pair[1][0]) - i32::from(pair[0][0])).abs() < 1200);
        }
        assert!((200..=420).contains(&last.unwrap()), "{last:?}");

        while start.pop().is_some() {}
        start.push(&tone());
        assert!(!start.ready(), "an underrun needs a new reserve");
    }

    #[test]
    fn a_full_reserve_is_played_unchanged() {
        let mut start = DabStart::default();
        for index in 0..16 {
            start.push(&[index; FRAME_SAMPLES]);
        }
        assert!(start.ready());
        for index in 0..16 {
            assert_eq!(start.pop(), Some([index; FRAME_SAMPLES]));
        }
    }

    #[test]
    fn handoff_starts_at_fm_level_and_ends_at_dab_level() {
        let mut fade = FmDabFade::new(10.0 / 7.0, true);
        let fm = [10000; FRAME_SAMPLES];
        let mut dab = [7000; FRAME_SAMPLES];
        fade.render(Some(&fm), &mut dab);
        assert_eq!(&dab[..2], &fm[..2]);
        for _ in 1..FmDabFade::GAIN_FRAMES {
            let mut dab = [7000; FRAME_SAMPLES];
            fade.render(fade.mixing().then_some(&fm), &mut dab);
            assert!(dab.iter().all(|&sample| (7000..=10000).contains(&sample)));
            if fade.frames == FmDabFade::GAIN_FRAMES {
                assert_eq!(&dab[FRAME_SAMPLES - 2..], &[7000, 7000]);
            }
        }
    }
}
