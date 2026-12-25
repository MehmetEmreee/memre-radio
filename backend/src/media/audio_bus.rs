use super::mac_audio;
use crate::dsp::{AUDIO_RATE, FRAME_SAMPLES};
use bytes::{BufMut, Bytes, BytesMut};
use ringbuf::{
    traits::{Observer, Producer, Split},
    HeapProd, HeapRb,
};
use serde::Serialize;
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
    Arc,
};
use tokio::sync::broadcast;

#[derive(Clone, PartialEq, Serialize)]
pub struct AudioState {
    pub output: String,
    pub mac_volume: f32,
    pub mac_available: bool,
    pub mac_device_name: Option<String>,
    pub muted: bool,
    pub sample_rate: u32,
    pub channels: u8,
}

impl AudioState {
    pub fn new(output: String) -> Self {
        Self {
            output,
            mac_volume: 0.75,
            mac_available: false,
            mac_device_name: None,
            muted: false,
            sample_rate: AUDIO_RATE,
            channels: 2,
        }
    }
}

#[derive(Default)]
pub struct Mix {
    pub mac: AtomicBool,
    browser: AtomicBool,
    pub volume: AtomicU32,
    pub clear: AtomicU32,
    pub dab: AtomicBool,
    pub fm_reserve_ms: AtomicU32,
    pub fm_probing: AtomicBool,
    pub fm_buffer_ms: AtomicU32,
    pub fm_probe_underruns: AtomicU64,
    pub available: AtomicBool,
    pub fm_underruns: AtomicU64,
    pub mac_underruns: AtomicU64,
    pub dab_underruns: AtomicU64,
    pub dab_pcm_dropped: AtomicU64,
    pub probe: super::ses_olcum::AudioProbe,
}

impl Mix {
    pub fn update(&self, state: &AudioState) {
        let mac = !state.muted && matches!(state.output.as_str(), "mac" | "both");
        self.mac.store(mac, Relaxed);
        self.browser.store(
            !state.muted && matches!(state.output.as_str(), "browser" | "both"),
            Relaxed,
        );
        self.volume.store(state.mac_volume.to_bits(), Relaxed);
    }

    pub fn reset(&self) {
        self.clear.fetch_add(1, Relaxed);
    }
}

#[derive(Default)]
pub struct DabFade {
    tail: [i16; 2],
    gap: bool,
}

impl DabFade {
    pub fn reset_with_tail(&mut self, tail: [i16; 2]) {
        self.tail = tail;
        self.gap = true;
    }

    pub fn render(&mut self, packet: Option<[i16; FRAME_SAMPLES]>) -> [i16; FRAME_SAMPLES] {
        let mut frame = packet.unwrap_or([0; FRAME_SAMPLES]);
        if packet.is_none() || self.gap {
            let stereo_frames = (FRAME_SAMPLES / 2) as i32;
            for (i, pair) in frame.chunks_exact_mut(2).enumerate() {
                let position = i as i32;
                for (sample, tail) in pair.iter_mut().zip(self.tail) {
                    *sample = ((i32::from(tail) * (stereo_frames - 1 - position)
                        + i32::from(*sample) * position)
                        / (stereo_frames - 1)) as i16;
                }
            }
        }
        self.tail.copy_from_slice(&frame[FRAME_SAMPLES - 2..]);
        self.gap = packet.is_none();
        frame
    }
}

pub struct AudioBus {
    mac: HeapProd<i16>,
    mix: Arc<Mix>,
    network: broadcast::Sender<Bytes>,
    sequence: u32,
}

impl AudioBus {
    pub fn new(
        mix: Arc<Mix>,
        network: broadcast::Sender<Bytes>,
        state: &mut AudioState,
    ) -> (Self, Option<cpal::Stream>) {
        // 240 ms capacity (12 x 20 ms frames) gives CoreAudio a 60 ms jitter prefill
        // plus ample headroom against OS timer and clock-drift jitter.
        let (mac, consumer) = HeapRb::<i16>::new(FRAME_SAMPLES * 12).split();
        let stream = match mac_audio::open(consumer, mix.clone()) {
            Ok((stream, name)) => {
                state.mac_available = true;
                state.mac_device_name = Some(name);
                mix.available.store(true, Relaxed);
                Some(stream)
            }
            Err(error) => {
                tracing::warn!("Mac ses çıkışı kullanılamıyor: {error:#}");
                None
            }
        };
        mix.update(state);
        super::ses_olcum::log_every_second(mix.clone());
        (
            Self {
                mac,
                mix,
                network,
                sequence: 0,
            },
            stream,
        )
    }

    pub fn send(&mut self, samples: &[i16; FRAME_SAMPLES]) {
        if self.mix.available.load(Relaxed)
            && self.mix.mac.load(Relaxed)
            && self.mac.vacant_len() >= samples.len()
        {
            self.mac.push_slice(samples);
        }
        let sequence = self.sequence;
        self.sequence = sequence.wrapping_add(1);
        if self.network.receiver_count() > 0 {
            let pcm = if self.mix.browser.load(Relaxed) {
                samples
            } else {
                &[0; FRAME_SAMPLES]
            };
            let _ = self.network.send(packet(sequence, pcm));
        }
    }
}

fn packet(sequence: u32, pcm: &[i16; FRAME_SAMPLES]) -> Bytes {
    let mut bytes = BytesMut::with_capacity(3856);
    bytes.put_slice(b"MRAD");
    bytes.put_slice(&[1, 0, 0, 0]);
    bytes.put_u32_le(sequence);
    bytes.put_u32_le(AUDIO_RATE);
    for &sample in pcm {
        bytes.put_i16_le(sample);
    }
    bytes.freeze()
}

pub fn wav_header() -> Bytes {
    let mut bytes = BytesMut::with_capacity(44);
    bytes.put_slice(b"RIFF");
    bytes.put_u32_le(u32::MAX);
    bytes.put_slice(b"WAVEfmt ");
    bytes.put_u32_le(16);
    bytes.put_u16_le(1);
    bytes.put_u16_le(2);
    bytes.put_u32_le(AUDIO_RATE);
    bytes.put_u32_le(AUDIO_RATE * 4);
    bytes.put_u16_le(4);
    bytes.put_u16_le(16);
    bytes.put_slice(b"data");
    bytes.put_u32_le(u32::MAX);
    bytes.freeze()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dab_starvation_and_resume_have_continuous_boundaries() {
        let mut fade = DabFade::default();
        let tone = [12000; FRAME_SAMPLES];
        assert_eq!(fade.render(Some(tone)), tone);
        let missing = fade.render(None);
        assert_eq!(missing[..2], [12000, 12000]);
        assert_eq!(missing[FRAME_SAMPLES - 2..], [0, 0]);
        let recovered = fade.render(Some(tone));
        assert_eq!(recovered[..2], [0, 0]);
        assert_eq!(recovered[FRAME_SAMPLES - 2..], [12000, 12000]);
    }

    #[test]
    fn reset_with_tail_fades_out_and_crossfades_without_step_pop() {
        let mut fade = DabFade::default();
        let prev_tail = [18_000_i16, -16_000_i16];
        fade.reset_with_tail(prev_tail);
        let fade_out = fade.render(None);
        assert_eq!(fade_out[..2], prev_tail);
        assert_eq!(fade_out[FRAME_SAMPLES - 2..], [0, 0]);
        for pair in fade_out.chunks_exact(2).collect::<Vec<_>>().windows(2) {
            assert!((i32::from(pair[1][0]) - i32::from(pair[0][0])).abs() <= 40);
            assert!((i32::from(pair[1][1]) - i32::from(pair[0][1])).abs() <= 40);
        }
        let next = [-15_000_i16; FRAME_SAMPLES];
        let fade_in = fade.render(Some(next));
        assert_eq!(fade_in[..2], [0, 0]);
        assert_eq!(fade_in[FRAME_SAMPLES - 2..], [-15_000, -15_000]);

        // Immediate crossfade when a new frame is ready on the very next tick.
        fade.reset_with_tail(prev_tail);
        let cross = fade.render(Some(next));
        assert_eq!(cross[..2], prev_tail);
        assert_eq!(cross[FRAME_SAMPLES - 2..], [-15_000, -15_000]);
    }

    #[test]
    fn audio_protocol_is_little_endian_and_exactly_twenty_ms() {
        let mut pcm = [0; FRAME_SAMPLES];
        pcm[..2].copy_from_slice(&[0x1122, -2]);
        let frame = packet(0x12345678, &pcm);
        assert_eq!(frame.len(), 3856);
        assert_eq!(
            &frame[..20],
            b"MRAD\x01\0\0\0\x78\x56\x34\x12\x80\xbb\0\0\x22\x11\xfe\xff"
        );
        let wav = wav_header();
        assert_eq!(wav.len(), 44);
        assert_eq!(
            &wav[20..36],
            b"\x01\0\x02\0\x80\xbb\0\0\0\xee\x02\0\x04\0\x10\0"
        );
    }
}
