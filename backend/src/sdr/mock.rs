use super::SdrSource;
use crate::rds::Encoder;
use anyhow::Result;
use rustfft::num_complex::Complex32;
use std::f32::consts::TAU;

const STATIONS: [(u32, &str, u8, &str); 6] = [
    (
        88400,
        "TRT FM  ",
        10,
        "TRT FM - Türkiye'nin Sesi | Şu An: Yıldızların Altında",
    ),
    (
        92000,
        "KRAL FM ",
        10,
        "Kral FM Canlı Yayın - Şarkılarla Yaz Gecesi",
    ),
    (
        95600,
        "TRTRAD1 ",
        1,
        "TRT Radyo 1 - Güncel Haberler ve Kültür Çağı",
    ),
    (
        98800,
        "SLOWTURK",
        12,
        "Slow Türk - Aşkın Frekansı | Öğle Güneşi",
    ),
    (
        101200,
        "SEMERKND",
        20,
        "Gönül Sohbetleri ve Klasik Nağmeler",
    ),
    (
        106000,
        "PAL FM  ",
        10,
        "Pal FM - Çarpıcı Ritimler & Şehir Trafiği",
    ),
];

pub struct MockRfSource {
    carriers: Vec<Carrier>,
    noise: u32,
}

struct Carrier {
    amplitude: f32,
    sample: u64,
    rate: f32,
    offset: f32,
    mpx_stride: u32,
    stride_pos: u32,
    rf_osc: Complex32,
    rf_step: Complex32,
    encoder: Encoder,
    /// Audio and pilot/RDS level: (1, 1) stereo, (1, 0) mono, (0, 0) bare carrier.
    program: (f32, f32),
    tones: [Complex32; 5],
    rotations: [Complex32; 5],
    time: f64,
}

impl Carrier {
    fn update_mpx(&mut self) {
        let [left, right, third, pilot, melody] = self.tones;
        let envelope = 0.8 + 0.2 * melody.re;
        let l = envelope * (0.50 * left.re + 0.16 * third.re);
        let r = envelope * (0.50 * right.re + 0.16 * third.re);
        // ITU-R BS.450 FM stereo multiplex: pilot sin(wt), L-R subcarrier sin(2wt), RDS sin(3wt).
        let stereo = 2.0 * pilot.re * pilot.im;
        let rds = pilot.im * (3.0 - 4.0 * pilot.im * pilot.im);
        let (audio, data) = self.program;
        let mpx = audio * 0.5 * (l + r)
            + data
                * (0.09 * pilot.im
                    + 0.5 * (l - r) * stereo
                    + 0.055 * rds * self.encoder.baseband(self.time));
        let dphi = self.offset + TAU * 75_000.0 / self.rate * mpx;
        self.rf_step = Complex32::from_polar(1.0, dphi);
        for (tone, rotation) in self.tones.iter_mut().zip(self.rotations) {
            *tone *= rotation;
        }
        self.time += 1187.5 * f64::from(self.mpx_stride) / f64::from(self.rate);
    }

    fn add_block(&mut self, out: &mut [Complex32]) {
        let mut osc_re = self.rf_osc.re;
        let mut osc_im = self.rf_osc.im;
        let mut step_re = self.rf_step.re;
        let mut step_im = self.rf_step.im;
        let amp = self.amplitude;
        let mut idx = 0;
        while idx < out.len() {
            if self.stride_pos == 0 {
                self.update_mpx();
                step_re = self.rf_step.re;
                step_im = self.rf_step.im;
                self.stride_pos = self.mpx_stride;
            }
            let run = (self.stride_pos as usize).min(out.len() - idx);
            for dst in &mut out[idx..idx + run] {
                let next_re = osc_re * step_re - osc_im * step_im;
                let next_im = osc_re * step_im + osc_im * step_re;
                osc_re = next_re;
                osc_im = next_im;
                dst.re += osc_re * amp;
                dst.im += osc_im * amp;
            }
            idx += run;
            self.stride_pos -= run as u32;
            self.sample += run as u64;
            if self.sample & 255 < run as u64 {
                let norm = (osc_re * osc_re + osc_im * osc_im).sqrt();
                if norm > 0.0 {
                    osc_re /= norm;
                    osc_im /= norm;
                }
                for tone in &mut self.tones {
                    *tone /= tone.norm();
                }
            }
        }
        self.rf_osc = Complex32::new(osc_re, osc_im);
    }
}

impl MockRfSource {
    pub fn new() -> Self {
        Self {
            carriers: Vec::new(),
            noise: 0x12345678,
        }
    }

    /// A wideband FM capture with the given `(kHz, amplitude, program)` transmitters.
    #[cfg(test)]
    pub fn wide_band(seed: u32, stations: &[(u32, f32, (f32, f32))]) -> Self {
        let rate = super::WIDE_FM_RATE as f32;
        let mut source = Self::new();
        source.noise ^= seed.wrapping_mul(0x9E37_79B9);
        for (index, &(freq, amplitude, program)) in stations.iter().enumerate() {
            let note = 180.0 + 37.0 * (index % 23) as f32 + seed as f32;
            let rotations = [note, note * 2.7, note * 5.1, 19_000.0, 2.0]
                .map(|hz| Complex32::from_polar(1.0, TAU * hz * 32.0 / rate));
            let turn = Complex32::from_polar(1.0, index as f32 + seed as f32);
            source.carriers.push(Carrier {
                amplitude,
                sample: 0,
                rate,
                offset: TAU * (freq as f32 - super::WIDE_FM_CENTER_KHZ as f32) * 1000.0 / rate,
                mpx_stride: 32,
                stride_pos: 0,
                rf_osc: turn,
                rf_step: Complex32::new(1.0, 0.0),
                encoder: Encoder::new(0x3201 + index as u16, 10, &format!("RADYO{index:03}"), "Test"),
                program,
                tones: [turn; 5],
                rotations,
                time: 0.0,
            });
        }
        source
    }

    fn noise(&mut self) -> f32 {
        self.noise ^= self.noise << 13;
        self.noise ^= self.noise >> 17;
        self.noise ^= self.noise << 5;
        (self.noise as i32 as f32) * (0.018 / i32::MAX as f32)
    }
}

impl SdrSource for MockRfSource {
    fn supports_wideband(&self) -> bool {
        true
    }

    fn configure(&mut self, freq_khz: u32, rate: u32) -> Result<u32> {
        self.carriers.clear();
        let mpx_stride = if rate >= 10_000_000 { 32 } else { 1 };
        for (index, (freq, ps, pty, rt)) in STATIONS.into_iter().enumerate() {
            let offset = (freq as f32 - freq_khz as f32) * 1000.0;
            let rate = rate as f32;
            if offset.abs() >= rate * 0.49 {
                continue;
            }
            let note = [330.0, 392.0, 290.0, 440.0, 261.63, 520.0][index];
            let rotations = [
                note,
                note * 1.25,
                note * 1.5,
                19_000.0,
                1.5 + index as f32 / 3.0,
            ]
            .map(|hz| Complex32::from_polar(1.0, TAU * hz * mpx_stride as f32 / rate));
            self.carriers.push(Carrier {
                amplitude: 0.19 - index as f32 * 0.012,
                sample: 0,
                rate,
                offset: TAU * offset / rate,
                mpx_stride,
                stride_pos: 0,
                rf_osc: Complex32::new(1.0, 0.0),
                rf_step: Complex32::new(1.0, 0.0),
                encoder: Encoder::new(0x3201 + index as u16, pty, ps, rt),
                program: (1.0, 1.0),
                tones: [Complex32::new(1.0, 0.0); 5],
                rotations,
                time: 0.0,
            });
        }
        Ok(rate)
    }

    fn read(&mut self, samples: &mut [Complex32]) -> Result<usize> {
        for sample in samples.iter_mut() {
            *sample = Complex32::new(self.noise(), self.noise());
        }
        for carrier in &mut self.carriers {
            carrier.add_block(samples);
        }
        Ok(samples.len())
    }
}

pub(crate) fn seed_fm() -> impl Iterator<Item = crate::db::Station> {
    STATIONS
        .into_iter()
        .enumerate()
        .map(|(index, (freq, ps, _, _))| {
            let mut station = crate::db::Station::fm(freq);
            station.name = ps.trim().into();
            station.rds_ps = Some(ps.into());
            station.rds_pi = Some(format!("{:04X}", 0x3201 + index));
            station.signal_db = 25.0 - index as f32;
            station
        })
}
