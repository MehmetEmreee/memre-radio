pub mod fm_quality;
pub mod gain_search;
pub mod scan;
pub mod survey;
pub mod wideband;

use crate::{
    rds::{Decoder, RdsState},
    sdr::{SdrSource, FM_LO_OFFSET_HZ},
};
use anyhow::Result;
use rustfft::num_complex::Complex32;
use serde::Serialize;
use std::f32::consts::TAU;

pub const AUDIO_RATE: u32 = 48_000;
pub const FRAME_SAMPLES: usize = 960 * 2;
const MPX_RATE: f32 = 240_000.0;
const IQ_PHASE_STEP: u32 = 16_000;
const IQ_TAPS: usize = 201;
const AUDIO_TAPS: usize = 241;
const IQ_CUTOFF_HZ: f32 = 90_000.0;
const AUDIO_CUTOFF_HZ: f32 = 15_000.0;
const KAISER_BETA: f32 = 8.0;

#[derive(Clone, Copy, Serialize)]
pub struct SignalMetrics {
    pub freq_khz: u32,
    pub rssi_dbm: f32,
    pub rssi_calibrated: bool,
    pub snr_db: f32,
    pub stereo: bool,
    pub pilot_locked: bool,
    pub rds_locked: bool,
    pub audio_level: f32,
    pub actual_gain_db: Option<f32>,
    pub adc_peak: f32,
    pub adc_clip_pct: f32,
    pub fm_underruns: u64,
    pub mac_underruns: u64,
    pub diversity_active: bool,
    pub weak_signal: bool,
}

impl SignalMetrics {
    pub fn quantized(self) -> Self {
        Self {
            rssi_dbm: (self.rssi_dbm * 2.0).round() / 2.0,
            snr_db: (self.snr_db * 2.0).round() / 2.0,
            audio_level: (self.audio_level * 100.0).round() / 100.0,
            actual_gain_db: self.actual_gain_db.map(|g| (g * 2.0).round() / 2.0),
            adc_peak: (self.adc_peak * 1000.0).round() / 1000.0,
            adc_clip_pct: (self.adc_clip_pct * 100.0).round() / 100.0,
            ..self
        }
    }
}

fn bessel_i0(x: f64) -> f64 {
    let half_sq = 0.25 * x * x;
    let mut sum = 1.0;
    let mut term = 1.0;
    for k in 1..28 {
        term *= half_sq / (f64::from(k) * f64::from(k));
        sum += term;
        if term < 1e-15 * sum {
            break;
        }
    }
    sum
}

pub(crate) fn kaiser_lowpass_taps(
    len: usize,
    cutoff: f32,
    sample_rate: f32,
    beta: f32,
    delay: f32,
) -> Vec<f32> {
    let ratio = 2.0 * f64::from(cutoff) / f64::from(sample_rate);
    let beta = f64::from(beta);
    let denom = bessel_i0(beta);
    let half = (len - 1) as f64 / 2.0;
    let mut taps = vec![0.0_f64; len];
    for (i, tap) in taps.iter_mut().enumerate() {
        let x = i as f64 - half + f64::from(delay);
        let sinc = if x.abs() < 1e-12 {
            ratio
        } else {
            (std::f64::consts::PI * x * ratio).sin() / (std::f64::consts::PI * x)
        };
        let u = ((i as f64 + f64::from(delay)) / half - 1.0).clamp(-1.0, 1.0);
        let window = bessel_i0(beta * (1.0 - u * u).max(0.0).sqrt()) / denom;
        *tap = sinc * window;
    }
    let sum: f64 = taps.iter().sum();
    taps.into_iter().map(|t| (t / sum) as f32).collect()
}

struct Fir<const N: usize, const CHANNELS: usize> {
    taps: [f32; N],
    buffer: Vec<[f32; CHANNELS]>,
    position: usize,
}

impl<const N: usize, const CHANNELS: usize> Fir<N, CHANNELS> {
    fn lowpass(cutoff: f32, sample_rate: f32) -> Self {
        Self {
            taps: Self::lowpass_taps(cutoff, sample_rate, 0.0),
            buffer: vec![[0.0; CHANNELS]; 2 * N],
            position: 0,
        }
    }

    fn lowpass_taps(cutoff: f32, sample_rate: f32, delay: f32) -> [f32; N] {
        let ratio = 2.0 * f64::from(cutoff) / f64::from(sample_rate);
        let beta = f64::from(KAISER_BETA);
        let denom = bessel_i0(beta);
        let half = (N - 1) as f64 / 2.0;
        let mut taps = [0.0_f64; N];
        for (i, tap) in taps.iter_mut().enumerate() {
            let x = i as f64 - half + f64::from(delay);
            let sinc = if x.abs() < 1e-12 {
                ratio
            } else {
                (std::f64::consts::PI * x * ratio).sin() / (std::f64::consts::PI * x)
            };
            let u = ((i as f64 + f64::from(delay)) / half - 1.0).clamp(-1.0, 1.0);
            let window = bessel_i0(beta * (1.0 - u * u).max(0.0).sqrt()) / denom;
            *tap = sinc * window;
        }
        let sum: f64 = taps.iter().sum();
        std::array::from_fn(|i| (taps[i] / sum) as f32)
    }

    fn fractional_output(&self, taps: &[f32; N]) -> [f32; CHANNELS] {
        let mut result = [0.0; CHANNELS];
        for (input, &tap) in self.buffer[self.position..][..N].iter().zip(taps) {
            for channel in 0..CHANNELS {
                result[channel] = input[channel].mul_add(tap, result[channel]);
            }
        }
        result
    }

    fn push(&mut self, value: [f32; CHANNELS]) {
        self.buffer[self.position] = value;
        self.buffer[self.position + N] = value;
        self.position += 1;
        if self.position == N {
            self.position = 0;
        }
    }

    fn output(&self) -> [f32; CHANNELS] {
        let window = &self.buffer[self.position..][..N];
        let center = N / 2;
        let mut result = [0.0; CHANNELS];
        if !N.is_multiple_of(2) {
            for (value, &input) in result.iter_mut().zip(&window[center]) {
                *value = input * self.taps[center];
            }
        }
        // Zero-delay Kaiser-windowed low-pass coefficients are symmetric.
        for ((left, right), &tap) in window[..center]
            .iter()
            .zip(window.iter().rev())
            .zip(&self.taps)
        {
            for channel in 0..CHANNELS {
                result[channel] = (left[channel] + right[channel]).mul_add(tap, result[channel]);
            }
        }
        result
    }
}

const CHANNEL_FFT: usize = 2048;

struct ChannelMeter {
    fft: std::sync::Arc<dyn rustfft::Fft<f32>>,
    scratch: Vec<Complex32>,
    bins: Vec<Complex32>,
    window: Vec<f32>,
    powers: Vec<f32>,
    index: usize,
    blocks: usize,
    snr: Option<f32>,
    /// Last measurement without smoothing, and how many there have been.
    raw_snr: f32,
    readings: u64,
    rate: usize,
    skip: usize,
}

impl ChannelMeter {
    fn new(rate: u32) -> Self {
        let fft = rustfft::FftPlanner::new().plan_fft_forward(CHANNEL_FFT);
        Self {
            scratch: vec![Complex32::default(); fft.get_inplace_scratch_len()],
            fft,
            bins: vec![Complex32::default(); CHANNEL_FFT],
            window: (0..CHANNEL_FFT)
                .map(|i| 0.5 - 0.5 * (TAU * i as f32 / CHANNEL_FFT as f32).cos())
                .collect(),
            powers: vec![0.0; CHANNEL_FFT],
            index: 0,
            blocks: 0,
            snr: None,
            raw_snr: 0.0,
            readings: 0,
            rate: rate as usize,
            skip: 0,
        }
    }

    fn push(&mut self, iq: &[Complex32]) {
        let skip = self.skip.min(iq.len());
        self.skip -= skip;
        for (offset, &sample) in iq[skip..].iter().enumerate() {
            self.bins[self.index] = sample * self.window[self.index];
            self.index += 1;
            if self.index != CHANNEL_FFT {
                continue;
            }
            self.index = 0;
            self.fft
                .process_with_scratch(&mut self.bins, &mut self.scratch);
            for (power, sample) in self.powers.iter_mut().zip(&self.bins) {
                *power += sample.norm_sqr();
            }
            self.blocks += 1;
            if self.blocks < 32 {
                continue;
            }
            self.blocks = 0;
            let snr = compute_channel_snr(&mut self.powers, self.rate);
            self.raw_snr = snr;
            self.readings += 1;
            self.snr = Some(self.snr.map_or(snr, |previous| (previous + snr) * 0.5));
            // Average a burst of FFTs about ten times a second.
            self.skip =
                (self.rate / 10 - 32 * CHANNEL_FFT).saturating_sub(iq.len() - skip - offset - 1);
            break;
        }
    }
}

pub(crate) fn compute_channel_snr(powers: &mut [f32], rate: usize) -> f32 {
    // Compare equal per-bin bandwidths. Nearby carriers and the shifted LO DC spur occupy
    // only part of the reference region and do not inflate the lower quartile floor.
    let ref_max = if rate >= 2_000_000 {
        840_000
    } else {
        (rate * 35 / 100).min(840_000)
    };
    let mut reference = Vec::with_capacity(1100);
    let mut channel = 0.0;
    let mut width = 0;
    let n = powers.len();
    for (i, power) in powers.iter_mut().enumerate() {
        let hz = i.min(n - i) * rate / n;
        if (2_000..=85_000).contains(&hz) {
            channel += *power;
            width += 1;
        } else if (220_000..=ref_max).contains(&hz) {
            reference.push(*power);
        }
        *power = 0.0;
    }
    if width == 0 || reference.is_empty() {
        return 0.0;
    }
    let quartile = reference.len() / 4;
    let floor = reference.select_nth_unstable_by(quartile, f32::total_cmp).1;
    let noise = (*floor * 1.15 * width as f32).max(1e-12);
    (10.0 * ((channel - noise).max(1e-12) / noise).log10()).clamp(-40.0, 60.0)
}

pub(crate) struct Pilot {
    mpx_rate: f32,
    phase: f32,
    rate_offset: f32,
    filtered: Complex32,
    reference: Complex32,
    reference_phase: f32,
    noise: f32,
    confidence: f32,
    locked: bool,
}

impl Pilot {
    pub(crate) fn new() -> Self {
        Self::with_rate(MPX_RATE)
    }

    pub(crate) fn with_rate(mpx_rate: f32) -> Self {
        Self {
            mpx_rate,
            phase: 0.0,
            rate_offset: 0.0,
            filtered: Complex32::default(),
            reference: Complex32::default(),
            reference_phase: 0.0,
            noise: 0.0,
            confidence: 0.0,
            locked: false,
        }
    }

    pub(crate) fn locked(&self) -> bool {
        self.locked
    }

    pub(crate) fn push(&mut self, mpx: f32) -> (f32, f32) {
        let scale = MPX_RATE / self.mpx_rate;
        let phase = self.phase;
        // A narrow complex low-pass around the NCO is the 19 kHz band-pass.
        // For an ITU-R BS.450 pilot A*sin(wt) = A*cos(wt - pi/2), driving im -> 0
        // with re > 0 locks `phase` to `wt - pi/2`, so `-sin(2*phase) = sin(2*wt)`.
        let mixed = Complex32::from_polar(mpx, -phase);
        self.filtered += (mixed - self.filtered) * (0.0025 * scale);
        let reference = mixed * Complex32::from_polar(1.0, -self.reference_phase);
        self.reference_phase =
            (self.reference_phase + TAU * 850.0 / self.mpx_rate).rem_euclid(TAU);
        self.reference += (reference - self.reference) * (0.0025 * scale);
        self.noise += 0.0004 * scale * (self.reference.norm_sqr() - self.noise);
        let amplitude = self.filtered.norm();
        let error = self.filtered.im / amplitude.max(0.01);
        let max_offset = 0.00052 * scale;
        self.rate_offset =
            (self.rate_offset + 0.00000065 * scale * scale * error).clamp(-max_offset, max_offset);
        let rate = TAU * 19_000.0 / self.mpx_rate + self.rate_offset;
        self.phase = (phase + rate + 0.0017 * scale * error).rem_euclid(TAU);
        let coherent = self.filtered.re > amplitude * 0.88
            && amplitude > 0.006
            && amplitude * amplitude > 6.0 * self.noise;
        self.confidence += 0.00022 * scale * (f32::from(coherent) - self.confidence);
        self.locked = self.confidence > if self.locked { 0.33 } else { 0.76 };
        (phase, rate)
    }
}

#[derive(Clone, Copy)]
struct Deemphasis {
    b0: f32,
    a1: f32,
}

impl Deemphasis {
    fn new(micros: u32) -> Self {
        // Bilinear-transformed 1-pole de-emphasis (matches GNU Radio fm_deemph):
        // exact -3.01 dB at 1/(2*pi*tau) and additional ultrasonic attenuation.
        let w_pp = (1.0 / (2.0 * f64::from(AUDIO_RATE) * f64::from(micros) * 1e-6)).tan();
        Self {
            b0: (w_pp / (1.0 + w_pp)) as f32,
            a1: ((w_pp - 1.0) / (1.0 + w_pp)) as f32,
        }
    }
}

#[derive(Default)]
struct AudioFilter {
    prev_in: f32,
    deemphasized: f32,
    dc_input: f32,
    dc_output: f32,
}

impl AudioFilter {
    fn push(&mut self, sample: f32, deemphasis: Deemphasis) -> f32 {
        let y = deemphasis.b0 * (sample + self.prev_in) - deemphasis.a1 * self.deemphasized;
        self.prev_in = sample;
        self.deemphasized = y;
        self.dc_output = y - self.dc_input + 0.9974 * self.dc_output;
        self.dc_input = y;
        soft_limit(0.85 * self.dc_output)
    }
}

/// Transparent linear transfer up to ±0.85 FS, C1-continuous soft knee up to ±0.99 FS.
fn soft_limit(x: f32) -> f32 {
    const KNEE: f32 = 0.85;
    const HEADROOM: f32 = 0.14;
    let abs = x.abs();
    if abs <= KNEE {
        x
    } else {
        x.signum() * (KNEE + HEADROOM * ((abs - KNEE) / HEADROOM).tanh())
    }
}

struct DualRxCombiner {
    iq_filter_b: Fir<IQ_TAPS, 2>,
    meter_b: ChannelMeter,
    cross: Complex32,
    power_a: f32,
    power_b: f32,
    active: bool,
}

impl DualRxCombiner {
    fn new(rate: u32) -> Self {
        Self {
            iq_filter_b: Fir::lowpass(IQ_CUTOFF_HZ, rate as f32),
            meter_b: ChannelMeter::new(rate),
            cross: Complex32::new(1e-6, 0.0),
            power_a: 1e-6,
            power_b: 1e-6,
            active: false,
        }
    }

    fn combine(
        &mut self,
        za: Complex32,
        zb: Complex32,
        snr_a: Option<f32>,
        snr_b: Option<f32>,
    ) -> Complex32 {
        const ALPHA: f32 = 0.002;
        self.cross += (za * zb.conj() - self.cross) * ALPHA;
        self.power_a += (za.norm_sqr() - self.power_a) * ALPHA;
        self.power_b += (zb.norm_sqr() - self.power_b) * ALPHA;

        let cross_norm = self.cross.norm();
        let denom = (self.power_a * self.power_b).sqrt().max(1e-12);
        let coherence = (cross_norm / denom).clamp(0.0, 1.0);
        let rot = if cross_norm > 1e-12 {
            self.cross / cross_norm
        } else {
            Complex32::new(1.0, 0.0)
        };

        let sa = snr_a.unwrap_or(0.0);
        let sb = snr_b.unwrap_or(0.0);
        let snr_gap = (sa - sb).abs();

        // When one antenna is clearly stronger (>4 dB) or coherence is too low to align
        // phases reliably, fall back to selection diversity so a noisy branch never degrades SNR.
        if coherence < 0.35 || snr_gap > 4.0 {
            if sb > sa + 1.0 {
                return zb * rot;
            }
            return za;
        }

        // SNR-weighted Maximum Ratio Combining normalized to primary branch amplitude.
        let amp_a = self.power_a.sqrt().max(1e-6);
        let amp_b = self.power_b.sqrt().max(1e-6);
        let lin_a = 10.0_f32.powf(sa.clamp(-10.0, 45.0) / 10.0);
        let lin_b = 10.0_f32.powf(sb.clamp(-10.0, 45.0) / 10.0);
        let sum_w = (lin_a + lin_b).max(1e-6);
        let unit = ((za / amp_a) * lin_a + ((zb * rot) / amp_b) * lin_b) / sum_w;
        unit * amp_a
    }
}

pub struct Fm {
    iq_filter: Fir<IQ_TAPS, 2>,
    audio_filter: Fir<AUDIO_TAPS, 2>,
    iq_phase: u32,
    iq_rate: u32,
    iq_phases: Vec<[f32; IQ_TAPS]>,
    audio_phase: u8,
    previous_iq: Complex32,
    pilot: Pilot,
    decoder: Decoder,
    deemphasis: [AudioFilter; 2],
    deemphasis_cfg: Deemphasis,
    stereo_blend: f32,
    high_blend_state: f32,
    meter: ChannelMeter,
    dual: DualRxCombiner,
    channel_power: f32,
    audio_power: f32,
    adc_peak: f32,
    adc_clip_pct: f32,
}

impl Fm {
    pub fn new(freq_khz: u32, deemphasis_us: u32, rate: u32) -> Self {
        // B210 shares the DAB+ sample clock for live FM. Convert the
        // 128:15 input/MPX ratio in the channel FIR via fractional delay.
        let iq_phases = if rate.is_multiple_of(MPX_RATE as u32) {
            Vec::new()
        } else {
            (0..MPX_RATE as u32 / IQ_PHASE_STEP)
                .map(|phase| {
                    Fir::<IQ_TAPS, 2>::lowpass_taps(
                        IQ_CUTOFF_HZ,
                        rate as f32,
                        (phase * IQ_PHASE_STEP) as f32 / MPX_RATE,
                    )
                })
                .collect()
        };
        Self {
            iq_filter: Fir::lowpass(IQ_CUTOFF_HZ, rate as f32),
            audio_filter: Fir::lowpass(AUDIO_CUTOFF_HZ, MPX_RATE),
            iq_phase: 0,
            iq_rate: rate,
            iq_phases,
            audio_phase: 0,
            previous_iq: Complex32::default(),
            pilot: Pilot::new(),
            decoder: Decoder::new(freq_khz),
            deemphasis: Default::default(),
            deemphasis_cfg: Deemphasis::new(deemphasis_us),
            stereo_blend: 0.0,
            high_blend_state: 0.0,
            meter: ChannelMeter::new(rate),
            dual: DualRxCombiner::new(rate),
            channel_power: 0.0,
            audio_power: 0.0,
            adc_peak: 0.0,
            adc_clip_pct: 0.0,
        }
    }

    pub fn set_deemphasis(&mut self, micros: u32) {
        self.deemphasis_cfg = Deemphasis::new(micros);
    }

    /// Number of SNR measurements so far and the latest one, about ten per second.
    pub fn snr_reading(&self) -> (u64, f32) {
        (self.meter.readings, self.meter.raw_snr)
    }

    pub fn adc_peak(&self) -> f32 {
        self.adc_peak
    }

    pub fn process(&mut self, iq: &[Complex32], emit: impl FnMut([f32; 2])) {
        self.dual.active = false;
        self.update_adc_stats(iq);
        self.process_inner(iq, None, emit);
    }

    pub fn process_decimated(
        &mut self,
        iq: &[Complex32],
        raw_peak: f32,
        raw_clip_pct: f32,
        emit: impl FnMut([f32; 2]),
    ) {
        self.dual.active = false;
        self.apply_adc_stats(raw_peak, raw_clip_pct);
        self.process_inner(iq, None, emit);
    }

    pub fn process_dual(
        &mut self,
        iq_a: &[Complex32],
        iq_b: &[Complex32],
        emit: impl FnMut([f32; 2]),
    ) {
        self.dual.active = true;
        self.update_adc_stats(iq_a);
        self.process_inner(iq_a, Some(iq_b), emit);
    }

    fn apply_adc_stats(&mut self, peak: f32, clip_pct: f32) {
        self.adc_peak = if peak > self.adc_peak {
            peak
        } else {
            self.adc_peak * 0.92 + peak * 0.08
        };
        self.adc_clip_pct = self.adc_clip_pct * 0.8 + clip_pct * 0.2;
    }

    fn update_adc_stats(&mut self, iq: &[Complex32]) {
        if iq.is_empty() {
            return;
        }
        let mut peak = 0.0_f32;
        let mut clipped = 0_usize;
        for &s in iq {
            let a = s.re.abs().max(s.im.abs());
            if a > peak {
                peak = a;
            }
            if a >= 0.95 {
                clipped += 1;
            }
        }
        let pct = 100.0 * clipped as f32 / iq.len() as f32;
        self.apply_adc_stats(peak, pct);
    }

    fn process_inner(
        &mut self,
        iq_a: &[Complex32],
        iq_b: Option<&[Complex32]>,
        mut emit: impl FnMut([f32; 2]),
    ) {
        self.meter.push(iq_a);
        if let Some(b) = iq_b {
            self.dual.meter_b.push(b);
        }
        let len = iq_b.map_or(iq_a.len(), |b| iq_a.len().min(b.len()));
        for idx in 0..len {
            let sample_a = iq_a[idx];
            self.iq_filter.push([sample_a.re, sample_a.im]);
            if let Some(b) = iq_b {
                let sample_b = b[idx];
                self.dual.iq_filter_b.push([sample_b.re, sample_b.im]);
            }
            self.iq_phase += MPX_RATE as u32;
            if self.iq_phase < self.iq_rate {
                continue;
            }
            self.iq_phase -= self.iq_rate;
            let [ia, qa] = if self.iq_phase == 0 {
                self.iq_filter.output()
            } else {
                self.iq_filter.fractional_output(
                    &self.iq_phases[self.iq_phase as usize / IQ_PHASE_STEP as usize],
                )
            };
            let za = Complex32::new(ia, qa);
            let z = if iq_b.is_some() {
                let [ib, qb] = if self.iq_phase == 0 {
                    self.dual.iq_filter_b.output()
                } else {
                    self.dual.iq_filter_b.fractional_output(
                        &self.iq_phases[self.iq_phase as usize / IQ_PHASE_STEP as usize],
                    )
                };
                self.dual
                    .combine(za, Complex32::new(ib, qb), self.meter.snr, self.dual.meter_b.snr)
            } else {
                za
            };
            self.channel_power += 0.00025 * (z.norm_sqr() - self.channel_power);
            let diff = z * self.previous_iq.conj();
            self.previous_iq = z;
            let mpx = diff.arg() * (MPX_RATE / (TAU * 75_000.0));
            let (phase, rate) = self.pilot.push(mpx);
            self.decoder
                .push(mpx, self.pilot.locked.then_some((phase, rate)));
            // ITU-R BS.450 FM stereo: pilot is sin(wt), L-R subcarrier is sin(2wt) = -sin(2*phase).
            self.audio_filter
                .push([mpx, -2.0 * mpx * (2.0 * phase).sin()]);
            self.audio_phase += 1;
            if self.audio_phase != 5 {
                continue;
            }
            self.audio_phase = 0;
            let [sum, difference] = self.audio_filter.output();
            let snr = self.best_snr();
            let target = if self.pilot.locked {
                ((snr - 8.0) / 14.0).clamp(0.0, 1.0)
            } else {
                0.0
            };
            self.stereo_blend += 0.002 * (target - self.stereo_blend);

            // SNR-adaptive high-blend: on moderate SNR stations (10..26 dB), gently low-pass
            // high-frequency L-R noise (which rises as f^2 in FM) while preserving stereo image.
            let hb_alpha = (((snr - 10.0) / 16.0).clamp(0.0, 1.0) * 0.7 + 0.3).min(1.0);
            self.high_blend_state += (difference - self.high_blend_state) * hb_alpha;
            let difference = if snr >= 26.0 {
                difference
            } else {
                self.high_blend_state
            } * self.stereo_blend;

            let l = self.deemphasis[0].push(sum + difference, self.deemphasis_cfg);
            let r = self.deemphasis[1].push(sum - difference, self.deemphasis_cfg);
            self.audio_power += 0.001 * (0.5 * (l * l + r * r) - self.audio_power);
            emit([l, r]);
        }
    }

    fn best_snr(&self) -> f32 {
        let a = self.meter.snr.unwrap_or(0.0);
        if self.dual.active {
            a.max(self.dual.meter_b.snr.unwrap_or(a))
        } else {
            a
        }
    }

    pub fn rds(&self) -> &RdsState {
        self.decoder.state()
    }

    pub fn metrics(
        &self,
        gain: f32,
        actual_gain_db: Option<f32>,
        fm_underruns: u64,
        mac_underruns: u64,
    ) -> SignalMetrics {
        let effective_gain = actual_gain_db.unwrap_or(gain);
        SignalMetrics {
            freq_khz: self.rds().freq_khz,
            // Approximate calibration relative to a nominal 0 dBm ADC full scale.
            rssi_dbm: 10.0 * self.channel_power.max(1e-12).log10() - effective_gain,
            rssi_calibrated: false,
            snr_db: self.best_snr(),
            stereo: self.pilot.locked,
            pilot_locked: self.pilot.locked,
            rds_locked: self.rds().locked,
            audio_level: self.audio_power.sqrt().clamp(0.0, 1.0),
            actual_gain_db,
            adc_peak: self.adc_peak,
            adc_clip_pct: self.adc_clip_pct,
            fm_underruns,
            mac_underruns,
            diversity_active: self.dual.active,
            weak_signal: self.best_snr() < 10.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct GainOptimization {
    pub gain_db: f32,
    pub snr_db: f32,
    pub adc_peak: f32,
}

/// Software per-channel gain sweep: finds the highest-SNR gain without ADC saturation.
pub fn optimize_fm_gain(source: &mut dyn SdrSource, freq_khz: u32) -> Result<GainOptimization> {
    const CANDIDATES: [f32; 7] = [26.0, 34.0, 40.0, 44.0, 48.0, 52.0, 56.0];
    const MAX_CLEAN_PEAK: f32 = 0.78;
    const SETTLE_BLOCKS: usize = 3; // ~24 ms at 2.048 MSPS with 16384-sample chunks
    const MEASURE_FFTS: usize = 24;

    let rate = source.configure_with_offset(freq_khz, source.fm_rate(), FM_LO_OFFSET_HZ)?;
    let fft = rustfft::FftPlanner::new().plan_fft_forward(CHANNEL_FFT);
    let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
    let mut bins = vec![Complex32::default(); CHANNEL_FFT];
    let window: Vec<f32> = (0..CHANNEL_FFT)
        .map(|i| 0.5 - 0.5 * (TAU * i as f32 / CHANNEL_FFT as f32).cos())
        .collect();
    let mut powers = vec![0.0_f32; CHANNEL_FFT];
    let mut buf = vec![Complex32::default(); 16_384];

    let mut best: Option<GainOptimization> = None;
    let mut fallback = GainOptimization {
        gain_db: 40.0,
        snr_db: -40.0,
        adc_peak: 0.0,
    };

    for gain in CANDIDATES {
        source.gain(gain, false)?;
        for _ in 0..SETTLE_BLOCKS {
            let _ = source.read(&mut buf)?;
        }
        let mut peak = 0.0_f32;
        let mut clipped = 0_usize;
        let mut collected = 0_usize;
        let mut ffts = 0_usize;
        let mut idx = 0_usize;
        powers.fill(0.0);

        while ffts < MEASURE_FFTS {
            let n = source.read(&mut buf)?;
            if n == 0 {
                break;
            }
            for &s in &buf[..n] {
                let a = s.re.abs().max(s.im.abs());
                if a > peak {
                    peak = a;
                }
                if a >= 0.95 {
                    clipped += 1;
                }
                bins[idx] = s * window[idx];
                idx += 1;
                if idx == CHANNEL_FFT {
                    idx = 0;
                    fft.process_with_scratch(&mut bins, &mut scratch);
                    for (p, b) in powers.iter_mut().zip(&bins) {
                        *p += b.norm_sqr();
                    }
                    ffts += 1;
                    if ffts >= MEASURE_FFTS {
                        break;
                    }
                }
            }
            collected += n;
            if collected > rate as usize / 4 {
                break;
            }
        }
        if ffts == 0 {
            continue;
        }
        let snr = compute_channel_snr(&mut powers, rate as usize);
        let candidate = GainOptimization {
            gain_db: gain,
            snr_db: snr,
            adc_peak: peak,
        };
        if clipped == 0 && peak < MAX_CLEAN_PEAK {
            // Prefer higher SNR; if within 0.4 dB of best, keep the lower-gain headroom.
            if best.is_none_or(|prev| candidate.snr_db > prev.snr_db + 0.4) {
                best = Some(candidate);
            }
        } else {
            if best.is_none() && candidate.adc_peak < fallback.adc_peak.max(1.0) {
                fallback = candidate;
            }
            // Increasing gain further will only saturate the ADC more.
            break;
        }
    }

    let chosen = best.unwrap_or(fallback);
    source.gain(chosen.gain_db, false)?;
    Ok(chosen)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdr::{MockRfSource, SdrSource, FM_RATE};

    #[test]
    fn fm_demodulates_stereo_with_pilot_lock() {
        for rate in [FM_RATE, 1_920_000, crate::dab::RATE] {
            check_stereo(rate);
        }
    }

    fn check_stereo(rate: u32) {
        let mut source = MockRfSource::new();
        source.configure(88400, rate).unwrap();
        let mut fm = Fm::new(88400, 50, rate);
        let mut iq = vec![Complex32::default(); rate as usize / 100];
        let mut audio = Vec::new();
        for _ in 0..24 {
            source.read(&mut iq).unwrap();
            fm.process(&iq, |sample| audio.push(sample));
        }
        assert_eq!(audio.len(), 11_520);
        let metrics = fm.metrics(0.0, None, 0, 0);
        assert!(metrics.pilot_locked && metrics.stereo && metrics.audio_level > 0.08);
        let tone = |channel: usize, hz: f32| {
            audio[4800..]
                .iter()
                .enumerate()
                .map(|(i, sample)| {
                    Complex32::from_polar(sample[channel], TAU * hz * i as f32 / AUDIO_RATE as f32)
                })
                .sum::<Complex32>()
                .norm()
        };
        assert!(tone(0, 330.0) > 6.0 * tone(1, 330.0));
        assert!(tone(1, 412.5) > 6.0 * tone(0, 412.5));
    }

    #[test]
    fn audio_filter_rejects_19khz_pilot_and_limiter_is_transparent() {
        let taps = Fir::<AUDIO_TAPS, 1>::lowpass_taps(AUDIO_CUTOFF_HZ, MPX_RATE, 0.0);
        let response = |hz: f32| {
            taps.iter()
                .enumerate()
                .map(|(i, &tap)| Complex32::from_polar(tap, -TAU * hz * i as f32 / MPX_RATE))
                .sum::<Complex32>()
                .norm()
        };
        let pass_1k = response(1_000.0);
        let pilot_19k = response(19_000.0);
        let stereo_38k = response(38_000.0);
        assert!(20.0 * (pilot_19k / pass_1k).log10() < -70.0);
        assert!(20.0 * (stereo_38k / pass_1k).log10() < -80.0);

        // Soft limiter is strictly linear below 0.85 and bounded below 1.0 even on 10x overload.
        assert!((soft_limit(0.5) - 0.5).abs() < 1e-6);
        assert!((soft_limit(-0.84) + 0.84).abs() < 1e-6);
        assert!(soft_limit(10.0) < 0.995 && soft_limit(-10.0) > -0.995);
    }

    #[test]
    fn deemphasis_matches_50us_and_75us_corner_frequencies() {
        for (micros, corner_hz) in [(50_u32, 3183.1_f32), (75_u32, 2122.1_f32)] {
            let de = Deemphasis::new(micros);
            let measure = |hz: f32| {
                let mut f = AudioFilter::default();
                let mut sum_sq = 0.0_f32;
                let total = 4800;
                for n in 0..total {
                    let x = 0.4 * (TAU * hz * n as f32 / AUDIO_RATE as f32).sin();
                    let y = f.push(x, de);
                    if n >= 1200 {
                        sum_sq += y * y;
                    }
                }
                (sum_sq / (total - 1200) as f32).sqrt()
            };
            let db = 20.0 * (measure(corner_hz) / measure(200.0)).log10();
            assert!((db + 3.01).abs() < 0.25, "tau={micros}us corner={db:.2} dB");
        }
    }

    #[test]
    fn dual_rx_mrc_improves_snr_and_rejects_noisy_branch() {
        let mut combiner = DualRxCombiner::new(FM_RATE);
        let mut seed_a = 0x1234_5678_u32;
        let mut seed_b = 0x9abc_def0_u32;
        let next_noise = |seed: &mut u32| -> Complex32 {
            let mut gen = || {
                *seed ^= *seed << 13;
                *seed ^= *seed >> 17;
                *seed ^= *seed << 5;
                (*seed as i32 as f32) / (i32::MAX as f32) * 0.12
            };
            Complex32::new(gen(), gen())
        };
        let phase_shift = Complex32::from_polar(1.0, 1.35);
        let mut err_a = 0.0_f32;
        let mut err_comb = 0.0_f32;
        let mut sig_pow = 0.0_f32;
        for n in 0..8000 {
            let clean = Complex32::from_polar(0.5, TAU * 17_000.0 * n as f32 / MPX_RATE);
            let za = clean + next_noise(&mut seed_a);
            let zb = clean * phase_shift + next_noise(&mut seed_b);
            let zc = combiner.combine(za, zb, Some(18.0), Some(18.0));
            if n >= 3000 {
                sig_pow += clean.norm_sqr();
                err_a += (za - clean).norm_sqr();
                err_comb += (zc - clean).norm_sqr();
            }
        }
        let snr_a = 10.0 * (sig_pow / err_a).log10();
        let snr_c = 10.0 * (sig_pow / err_comb).log10();
        assert!(
            snr_c > snr_a + 2.2,
            "expected ~+3 dB MRC gain, got {:.2} -> {:.2} dB",
            snr_a,
            snr_c
        );

        // When branch B is 10 dB weaker, selection fallback avoids dragging down branch A.
        let mut combiner2 = DualRxCombiner::new(FM_RATE);
        let mut err_sel = 0.0_f32;
        for n in 0..4000 {
            let clean = Complex32::from_polar(0.5, TAU * 17_000.0 * n as f32 / MPX_RATE);
            let za = clean + next_noise(&mut seed_a) * 0.5;
            let zb = next_noise(&mut seed_b) * 3.0;
            let zc = combiner2.combine(za, zb, Some(22.0), Some(8.0));
            if n >= 1000 {
                err_sel += (zc - za).norm_sqr();
            }
        }
        assert!(err_sel < 1e-6);
    }

    struct GainCurveSource {
        gain_db: f32,
        phase: f32,
        seed: u32,
    }

    impl SdrSource for GainCurveSource {
        fn configure(&mut self, _freq_khz: u32, rate: u32) -> Result<u32> {
            Ok(rate)
        }
        fn gain(&mut self, db: f32, _agc: bool) -> Result<()> {
            self.gain_db = db;
            Ok(())
        }
        fn read(&mut self, samples: &mut [Complex32]) -> Result<usize> {
            // Gain scales both signal and thermal floor, plus fixed ADC quantization noise
            // and hard clipping above 1.0 (saturating around 52 dB).
            let scale = 10.0_f32.powf((self.gain_db - 52.0) / 20.0);
            for s in samples.iter_mut() {
                self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let n1 = (self.seed as i32 as f32) / (i32::MAX as f32);
                self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let n2 = (self.seed as i32 as f32) / (i32::MAX as f32);
                let sig = Complex32::from_polar(0.9 * scale, self.phase);
                self.phase = (self.phase + TAU * 20_000.0 / FM_RATE as f32) % TAU;
                // Fixed ADC floor + scaled front-end signal, hard clipped at ±1.0.
                let raw = sig + Complex32::new(n1, n2) * (0.04 + 0.03 * scale);
                *s = Complex32::new(raw.re.clamp(-1.0, 1.0), raw.im.clamp(-1.0, 1.0));
            }
            Ok(samples.len())
        }
    }

    #[test]
    fn gain_optimizer_selects_highest_clean_snr_without_adc_clipping() {
        let mut src = GainCurveSource {
            gain_db: 26.0,
            phase: 0.0,
            seed: 42,
        };
        let opt = optimize_fm_gain(&mut src, 92000).unwrap();
        assert!(
            (40.0..=48.0).contains(&opt.gain_db),
            "expected clean sweet spot 40-48 dB, got {:?}",
            opt
        );
        assert!(opt.adc_peak < 0.78);
    }
}
