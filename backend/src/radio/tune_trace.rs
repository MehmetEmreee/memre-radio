//! One log line per station change with the time spent in every stage.

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

pub(super) struct TuneTrace {
    requested: Instant,
    target: String,
    /// How the decoder was obtained: fm, dab-sicak, dab-park, dab-soguk.
    pub(super) path: &'static str,
    marks: [Option<Instant>; STAGES],
}

#[derive(Clone, Copy)]
pub(super) enum Stage {
    /// The RF worker picked the request up.
    Started,
    /// Input, gain and frequency are set.
    Tuned,
    /// The decoder accepts IQ.
    Decoder,
    /// First PCM of the new service.
    Pcm,
    /// The request was answered.
    Replied,
}

const STAGES: usize = Stage::Replied as usize + 1;

impl TuneTrace {
    pub(super) fn new(requested: Instant, target: String) -> Self {
        Self {
            requested,
            target,
            path: "fm",
            marks: Default::default(),
        }
    }

    pub(super) fn mark(&mut self, stage: Stage) {
        self.marks[stage as usize].get_or_insert_with(Instant::now);
    }

    /// Milliseconds between `stage` and the last recorded stage before it.
    fn stage_ms(&self, stage: Stage) -> Option<u64> {
        let index = stage as usize;
        let end = self.marks[index]?;
        let begin = self.marks[..index]
            .iter()
            .flatten()
            .max()
            .copied()
            .unwrap_or(self.requested);
        Some(millis(end.saturating_duration_since(begin)))
    }

    /// A change that produced no new sound.
    pub(super) fn log_silent(&self, result: &str) {
        self.log(result, None);
    }

    fn log(&self, result: &str, audible: Option<Instant>) {
        let last = self.marks.iter().flatten().max().copied();
        // Buffering overlaps the reply, so count it from the last RF stage.
        let ready = self.marks[..Stage::Replied as usize]
            .iter()
            .flatten()
            .max()
            .copied();
        tracing::info!(
            hedef = %self.target,
            yol = self.path,
            sonuc = result,
            kuyruk_ms = self.stage_ms(Stage::Started),
            sdr_ms = self.stage_ms(Stage::Tuned),
            cozucu_ms = self.stage_ms(Stage::Decoder),
            ilk_pcm_ms = self.stage_ms(Stage::Pcm),
            tampon_ms = audible
                .zip(ready)
                .map(|(end, begin)| millis(end.saturating_duration_since(begin))),
            yanit_ms = self.marks[Stage::Replied as usize]
                .map(|end| millis(end.saturating_duration_since(self.requested))),
            toplam_ms = audible
                .or(last)
                .map(|end| millis(end.saturating_duration_since(self.requested))),
            "İstasyon geçişi"
        );
    }
}

fn millis(duration: Duration) -> u64 {
    duration.as_millis() as u64
}

/// Joins the RF worker's half of a trace with the mixer's first audible frame.
/// Either side may finish first. `generation` ties them to the same station change.
#[derive(Default)]
pub(super) struct TraceSlot(Mutex<Slot>);

#[derive(Default)]
struct Slot {
    trace: Option<(u32, TuneTrace)>,
    audible: Option<(u32, Instant)>,
}

impl TraceSlot {
    pub(super) fn answered(&self, generation: u32, trace: TuneTrace) {
        let mut slot = self.0.lock().expect("tune trace lock");
        slot.trace = Some((generation, trace));
        slot.finish();
    }

    pub(super) fn audible(&self, generation: u32) {
        let mut slot = self.0.lock().expect("tune trace lock");
        slot.audible = Some((generation, Instant::now()));
        slot.finish();
    }
}

impl Slot {
    fn finish(&mut self) -> Option<u64> {
        let (generation, at) = self.audible?;
        let (_, trace) = self.trace.take_if(|(wanted, _)| *wanted == generation)?;
        self.audible = None;
        trace.log("tamam", Some(at));
        Some(millis(at.saturating_duration_since(trace.requested)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_are_measured_from_the_previous_recorded_stage() {
        let begin = Instant::now();
        let at = |ms| Some(begin + Duration::from_millis(ms));
        let mut trace = TuneTrace::new(begin, "DAB+ 220352/3209".into());
        trace.marks = [at(4), at(30), None, at(90), at(95)];
        assert_eq!(trace.stage_ms(Stage::Started), Some(4));
        assert_eq!(trace.stage_ms(Stage::Tuned), Some(26));
        assert_eq!(trace.stage_ms(Stage::Decoder), None);
        assert_eq!(trace.stage_ms(Stage::Pcm), Some(60));
        assert_eq!(trace.stage_ms(Stage::Replied), Some(5));
    }

    #[test]
    fn trace_and_first_sound_pair_up_in_either_order_and_only_for_one_generation() {
        let trace = || (7, TuneTrace::new(Instant::now(), "FM 92800".into()));
        let sound = |generation| Some((generation, Instant::now()));
        let mut slot = Slot {
            trace: Some(trace()),
            audible: None,
        };
        assert_eq!(slot.finish(), None);
        // Sound that belongs to the previous station does not finish this one.
        slot.audible = sound(6);
        assert_eq!(slot.finish(), None);
        slot.audible = sound(7);
        assert!(slot.finish().is_some());
        assert_eq!(slot.finish(), None);

        slot.audible = sound(7);
        assert_eq!(slot.finish(), None);
        slot.trace = Some(trace());
        assert!(slot.finish().is_some());
    }
}
