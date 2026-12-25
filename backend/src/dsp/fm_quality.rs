//! Decides from the demodulated content whether a 100 kHz slot carries an FM programme.
//!
//! Level alone cannot tell a station from its neighbour's leakage. A real station is centred on
//! its slot and leaves the multiplex empty on both sides of the 19 kHz pilot (ITU-R BS.450);
//! noise, a neighbour 100/200 kHz away and intermodulation all fill that gap.
//! Thresholds come from real B210 recordings: see docs/MIMARI.md.

use rustfft::{num_complex::Complex32, Fft, FftPlanner};
use std::{f32::consts::TAU, sync::Arc};

const FFT: usize = 512;
/// Noise next to the pilot (dB per kHz, relative to 75 kHz deviation) of a clean station.
pub const CLEAN_NOISE_DB: f32 = -33.0;
/// Above this the slot is only noise or leakage. In between, pilot lock or RDS must confirm.
pub const MAX_NOISE_DB: f32 = -27.5;
/// Mean frequency error of a station that really sits on this slot.
const MAX_OFFSET_KHZ: f32 = 20.0;
/// Deviation below this without a pilot is a bare carrier or a spur.
const MIN_MODULATION: f32 = 0.015;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Clean,
    Marginal,
    Offset,
    Noise,
    Carrier,
}

#[derive(Clone, Copy, Debug)]
pub struct Quality {
    pub noise_db: f32,
    pub offset_khz: f32,
    pub modulation: f32,
    /// Pilot power over the noise expected in the same bandwidth.
    pub pilot_db: f32,
    /// `E|z|^4 / E|z|^2^2`: 1 for a constant envelope, 2 for noise, more for bursts. Logged only.
    pub envelope: f32,
}

impl Quality {
    pub fn pilot(&self) -> bool {
        self.pilot_db > 12.0
    }

    pub fn verdict(&self) -> Verdict {
        if self.offset_khz.abs() > MAX_OFFSET_KHZ {
            Verdict::Offset
        } else if self.noise_db > MAX_NOISE_DB {
            Verdict::Noise
        } else if self.modulation < MIN_MODULATION && !self.pilot() {
            Verdict::Carrier
        } else if self.noise_db > CLEAN_NOISE_DB {
            Verdict::Marginal
        } else {
            Verdict::Clean
        }
    }
}

pub struct QualityMeter {
    rate: f32,
    fft: Arc<dyn Fft<f32>>,
    scratch: Vec<Complex32>,
    window: Vec<f32>,
    block: Vec<Complex32>,
    powers: Vec<f32>,
    blocks: usize,
    previous: Complex32,
    samples: usize,
    sum: f64,
    square: f64,
    power: f64,
    power_square: f64,
}

impl QualityMeter {
    pub fn new(rate: f32) -> Self {
        let fft = FftPlanner::new().plan_fft_forward(FFT);
        Self {
            rate,
            scratch: vec![Complex32::default(); fft.get_inplace_scratch_len()],
            fft,
            window: (0..FFT)
                .map(|i| 0.5 - 0.5 * (TAU * i as f32 / FFT as f32).cos())
                .collect(),
            block: Vec::with_capacity(FFT),
            powers: vec![0.0; FFT / 2],
            blocks: 0,
            previous: Complex32::default(),
            samples: 0,
            sum: 0.0,
            square: 0.0,
            power: 0.0,
            power_square: 0.0,
        }
    }

    pub fn push(&mut self, z: Complex32) {
        let mpx = (z * self.previous.conj()).arg() * (self.rate / (TAU * 75_000.0));
        self.previous = z;
        self.samples += 1;
        self.sum += f64::from(mpx);
        self.square += f64::from(mpx * mpx);
        let power = f64::from(z.norm_sqr());
        self.power += power;
        self.power_square += power * power;
        self.block
            .push(Complex32::new(mpx * self.window[self.block.len()], 0.0));
        if self.block.len() == FFT {
            self.fft
                .process_with_scratch(&mut self.block, &mut self.scratch);
            for (sum, bin) in self.powers.iter_mut().zip(&self.block) {
                *sum += bin.norm_sqr();
            }
            self.block.clear();
            self.blocks += 1;
        }
    }

    pub fn samples(&self) -> usize {
        self.samples
    }

    pub fn power(&self) -> f32 {
        (self.power / self.samples.max(1) as f64) as f32
    }

    pub fn quality(&self) -> Quality {
        let hz = self.rate / FFT as f32;
        // One-sided density per Hz; a Hann window has a mean square of 3/8.
        let scale = 2.0 / (self.blocks.max(1) as f32 * FFT as f32 * 0.375 * self.rate);
        let band = |low: f32, high: f32| {
            let bins = &self.powers[(low / hz).ceil() as usize..=(high / hz) as usize];
            (scale * bins.iter().sum::<f32>(), bins.len() as f32)
        };
        let ((low, a), (high, b)) = (band(16_200.0, 17_800.0), band(20_200.0, 21_800.0));
        let noise = ((low + high) / (a + b)).max(1e-15);
        let (pilot, bins) = band(18_200.0, 19_800.0);
        let samples = self.samples.max(1) as f64;
        let mean = self.sum / samples;
        Quality {
            noise_db: 10.0 * (noise * 1000.0).log10(),
            offset_khz: mean as f32 * 75.0,
            modulation: (self.square / samples - mean * mean).max(0.0).sqrt() as f32,
            pilot_db: 10.0 * ((pilot / bins).max(1e-15) / noise).log10(),
            envelope: (self.power_square * samples / (self.power * self.power).max(1e-30)) as f32,
        }
    }
}
