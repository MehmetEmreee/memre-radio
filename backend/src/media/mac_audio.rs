use super::audio_bus::Mix;
use crate::dsp::FRAME_SAMPLES;
use anyhow::{anyhow, Context, Result};
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig,
};
use ringbuf::{
    traits::{Consumer, Observer},
    HeapCons,
};
use std::sync::{atomic::Ordering::Relaxed, Arc};

const PRIME_SAMPLES: usize = FRAME_SAMPLES * 3; // 60 ms prefill before starting CoreAudio read
const HIGH_WATER_SAMPLES: usize = FRAME_SAMPLES * 9; // 180 ms clock-drift ceiling
const TARGET_SAMPLES: usize = FRAME_SAMPLES * 5; // 100 ms trim target
const FADE_IN_FRAMES: usize = 192; // 4 ms smooth recovery fade

pub fn open(consumer: HeapCons<i16>, mix: Arc<Mix>) -> Result<(Stream, String)> {
    let device = cpal::default_host()
        .default_output_device()
        .context("Varsayılan ses çıkışı yok")?;
    let name = device.description()?.name().to_owned();
    let supported = device
        .supported_output_configs()?
        .find(|config| {
            config.channels() == 2
                && config.min_sample_rate() <= 48000
                && config.max_sample_rate() >= 48000
                && matches!(
                    config.sample_format(),
                    SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
                )
        })
        .ok_or_else(|| anyhow!("48 kHz stereo ses biçimi bulunamadı"))?
        .with_sample_rate(48000);
    let config = supported.config();
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, &config, consumer, mix)?,
        SampleFormat::I16 => build::<i16>(&device, &config, consumer, mix)?,
        SampleFormat::U16 => build::<u16>(&device, &config, consumer, mix)?,
        _ => unreachable!(),
    };
    stream.play()?;
    Ok((stream, name))
}

struct MacMixer {
    generation: u32,
    primed: bool,
    last_pair: [f32; 2],
    fade_in: usize,
}

impl MacMixer {
    fn new(generation: u32) -> Self {
        Self {
            generation,
            primed: false,
            last_pair: [0.0; 2],
            fade_in: 0,
        }
    }

    fn render<T: Sample + SizedSample + FromSample<f32>>(
        &mut self,
        dest: &mut [T],
        consumer: &mut HeapCons<i16>,
        mix: &Mix,
    ) {
        let requested = mix.clear.load(Relaxed);
        let enabled = mix.mac.load(Relaxed);
        if self.generation != requested || !enabled {
            consumer.skip(consumer.occupied_len());
            self.generation = requested;
            self.primed = false;
            self.fade_in = FADE_IN_FRAMES;
        }
        if enabled {
            let occupied = consumer.occupied_len();
            if !self.primed && occupied >= PRIME_SAMPLES {
                self.primed = true;
                self.fade_in = FADE_IN_FRAMES;
            } else if self.primed && occupied > HIGH_WATER_SAMPLES {
                // Keep stereo pair alignment when trimming clock-drift backlog.
                let drop = (occupied - TARGET_SAMPLES) & !1;
                consumer.skip(drop);
            }
        }
        let volume = f32::from_bits(mix.volume.load(Relaxed)) / 32768.0;
        let mut underrun_hit = false;
        let mut missing = 0;
        if enabled && self.primed {
            let low = consumer.occupied_len() as u64 / 96 + 1;
            let seen = mix.probe.mac_low_ms.load(Relaxed);
            if seen == 0 || low < seen {
                mix.probe.mac_low_ms.store(low, Relaxed);
            }
        }
        for pair in dest.chunks_exact_mut(2) {
            let samples = if enabled && self.primed {
                if let (Some(l), Some(r)) = (consumer.try_pop(), consumer.try_pop()) {
                    let gain = if self.fade_in > 0 {
                        let w = 1.0 - (self.fade_in as f32 / FADE_IN_FRAMES as f32);
                        self.fade_in -= 1;
                        w
                    } else {
                        1.0
                    };
                    self.last_pair = [
                        self.last_pair[0] * (1.0 - gain) + f32::from(l) * gain,
                        self.last_pair[1] * (1.0 - gain) + f32::from(r) * gain,
                    ];
                    self.last_pair
                } else {
                    self.primed = false;
                    underrun_hit = true;
                    missing += 1;
                    self.last_pair[0] *= 0.96;
                    self.last_pair[1] *= 0.96;
                    self.last_pair
                }
            } else {
                missing += u64::from(enabled);
                self.last_pair[0] *= 0.96;
                self.last_pair[1] *= 0.96;
                self.last_pair
            };
            pair[0] = T::from_sample(samples[0] * volume);
            pair[1] = T::from_sample(samples[1] * volume);
        }
        mix.probe.mac_silent.fetch_add(missing, Relaxed);
        if underrun_hit {
            mix.mac_underruns.fetch_add(1, Relaxed);
        }
    }
}

fn build<T: Sample + SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: &StreamConfig,
    mut consumer: HeapCons<i16>,
    mix: Arc<Mix>,
) -> Result<Stream> {
    let mut mixer = MacMixer::new(mix.clear.load(Relaxed));
    let on_error = mix.clone();
    Ok(device.build_output_stream(
        config,
        move |dest: &mut [T], _| {
            mixer.render(dest, &mut consumer, &mix);
        },
        move |error| {
            on_error.available.store(false, Relaxed);
            tracing::warn!("Mac ses çıkışı: {error}");
        },
        None,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ringbuf::{
        traits::{Producer, Split},
        HeapRb,
    };

    #[test]
    fn generation_reset_decays_smoothly_without_step_click() {
        let mix = Mix::default();
        mix.mac.store(true, Relaxed);
        mix.volume.store(1.0_f32.to_bits(), Relaxed);
        let (mut prod, mut cons) = HeapRb::<i16>::new(FRAME_SAMPLES * 8).split();
        let tone = [20_000_i16; FRAME_SAMPLES];
        for _ in 0..4 {
            prod.push_slice(&tone);
        }
        let mut mixer = MacMixer::new(mix.clear.load(Relaxed));
        let mut out = vec![0.0_f32; 512];
        mixer.render(&mut out, &mut cons, &mix);
        let before_l = out[out.len() - 2];
        assert!(before_l > 0.55);

        // Station switch triggers mix.reset(): output must decay exponentially from before_l,
        // not jump straight to 0.0 on the very next sample.
        mix.reset();
        let mut after = vec![0.0_f32; 512];
        mixer.render(&mut after, &mut cons, &mix);
        assert!(
            (after[0] - before_l * 0.96).abs() < 1e-4,
            "first post-reset sample should decay from previous tail: before={before_l}, after0={}",
            after[0]
        );
        assert!(after[after.len() - 2].abs() < 0.01);
        for pair in after.chunks_exact(2).collect::<Vec<_>>().windows(2) {
            assert!((pair[1][0] - pair[0][0]).abs() < 0.05);
        }
    }
}
