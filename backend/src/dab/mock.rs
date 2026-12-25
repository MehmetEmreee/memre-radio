use super::{Event, Multiplex, Service};
use std::{
    f32::consts::TAU,
    sync::{
        atomic::{AtomicU8, Ordering::Relaxed},
        Arc,
    },
    time::{Duration, Instant},
};

pub const FREQUENCY: u32 = 225648;
pub const SERVICES: [(u32, &str); 2] = [(0x3201, "TRT Radyo FM"), (0x4830, "Kral-FM")];

pub fn multiplex(ok: bool, id: Option<u32>) -> Multiplex {
    let services: Vec<_> = SERVICES
        .into_iter()
        .filter(|_| ok)
        .map(|(id, label)| Service {
            id,
            label: label.into(),
            ..Default::default()
        })
        .collect();
    Multiplex {
        ensemble: "Memre Test".into(),
        snr: Some(if ok { 18.0 } else { 0.0 }),
        valid_fibs: if ok { 20 } else { 0 },
        selected: services.iter().any(|s| Some(s.id) == id),
        selected_service_id: id.unwrap_or_default(),
        services,
        iq_samples: 2_048_000,
        locked: Some(ok),
        stats: Default::default(),
    }
}

pub struct MockSession {
    signal: Arc<AtomicU8>,
    id: Option<u32>,
    next_metadata: Instant,
    next_audio: Instant,
    index: usize,
}

impl MockSession {
    pub fn new(signal: Arc<AtomicU8>, freq: u32, id: Option<u32>) -> Self {
        let now = Instant::now();
        Self {
            signal,
            id: id.filter(|_| freq == FREQUENCY),
            next_metadata: now,
            next_audio: now,
            index: 0,
        }
    }

    pub fn event(&mut self) -> Option<Event> {
        let now = Instant::now();
        let signal = self.signal.load(Relaxed);
        let ok = signal != 0;
        if now >= self.next_metadata {
            self.next_metadata = now + Duration::from_millis(200);
            return Some(Event::Multiplex(multiplex(ok, self.id)));
        }
        let id = self.id?;
        if signal != 1 || now < self.next_audio || !SERVICES.iter().any(|service| service.0 == id) {
            return None;
        }
        self.next_audio = now + Duration::from_millis(20);
        let mut pcm = Vec::with_capacity(3840);
        for _ in 0..960 {
            for freq in [530.0, 730.0] {
                let sample = ((TAU * self.index as f32 * freq / 48000.0).sin() * 7000.0) as i16;
                pcm.extend(sample.to_ne_bytes());
            }
            self.index = (self.index + 1) % 48000;
        }
        Some(Event::Audio {
            rate: 48_000,
            stereo: true,
            pcm,
        })
    }
}
