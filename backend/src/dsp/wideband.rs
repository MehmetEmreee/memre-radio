use super::{
    compute_channel_snr, kaiser_lowpass_taps,
    fm_quality::{Quality, QualityMeter, Verdict},
    scan::{Finding, Progress},
    GainOptimization, Pilot, CHANNEL_FFT,
};
use crate::{
    rds::Decoder,
    sdr::{
        SdrSource, WIDE_FM_CENTER_KHZ, WIDE_FM_DECIM, WIDE_FM_LO_OFFSET_HZ, WIDE_FM_RATE,
    },
};
use anyhow::Result;
use rustfft::{num_complex::Complex32, Fft, FftPlanner};
use std::{f32::consts::TAU, sync::Arc};

const DDC_TAPS: usize = 47;
const DDC_CUTOFF_HZ: f32 = 600_000.0;
const DDC_KAISER_BETA: f32 = 8.0;

pub const PFB_CHANNELS: usize = 256;
pub const PFB_HOP: usize = PFB_CHANNELS / 2; // 2x oversampled: 25.6 MS/s / 128 = 200 kSPS
// 10 taps per phase keep the channel filter as sharp as the live narrowband one, so a weak
// station next to a strong one is judged the way it will sound.
const PFB_TAPS_PER_PHASE: usize = 10;
const PFB_LEN: usize = PFB_CHANNELS * PFB_TAPS_PER_PHASE;
pub const PFB_CHANNEL_RATE: f32 = WIDE_FM_RATE as f32 / PFB_HOP as f32;

const SPEC_FFT: usize = 16_384;

/// Dedicated single-station Digital Down-Converter from 25.6 MS/s wideband FM to 1.6 MS/s.
/// Feeds directly into the `Fm` stereo/RDS demodulator without retuning UHD.
pub struct WidebandDdc {
    center_khz: u32,
    rate: u32,
    taps: [f32; DDC_TAPS],
    delay: Vec<Complex32>,
    pos: usize,
    decim_phase: usize,
    osc: Complex32,
    step: Complex32,
    osc_count: u32,
}

impl WidebandDdc {
    pub fn new(center_khz: u32, target_khz: u32, rate: u32) -> Self {
        let taps_vec = kaiser_lowpass_taps(
            DDC_TAPS,
            DDC_CUTOFF_HZ,
            rate as f32,
            DDC_KAISER_BETA,
            0.0,
        );
        let mut ddc = Self {
            center_khz,
            rate,
            taps: std::array::from_fn(|i| taps_vec[i]),
            delay: vec![Complex32::default(); 2 * DDC_TAPS],
            pos: 0,
            decim_phase: 0,
            osc: Complex32::new(1.0, 0.0),
            step: Complex32::new(1.0, 0.0),
            osc_count: 0,
        };
        ddc.retarget(target_khz);
        ddc
    }

    pub fn retarget(&mut self, target_khz: u32) {
        let offset_hz = (f64::from(target_khz) - f64::from(self.center_khz)) * 1000.0;
        let angle = -std::f64::consts::TAU * offset_hz / f64::from(self.rate);
        self.step = Complex32::from_polar(1.0, angle as f32);
        self.osc = Complex32::new(1.0, 0.0);
        self.osc_count = 0;
        self.delay.fill(Complex32::default());
        self.pos = 0;
        self.decim_phase = 0;
    }

    /// Frequency-shifts, low-pass filters, and decimates by `WIDE_FM_DECIM` (16x -> 1.6 MS/s).
    /// Returns `(raw_adc_peak, raw_adc_clip_pct)` measured on the wideband ADC samples.
    pub fn process(&mut self, iq: &[Complex32], out: &mut Vec<Complex32>) -> (f32, f32) {
        out.clear();
        if iq.is_empty() {
            return (0.0, 0.0);
        }
        out.reserve(iq.len() / WIDE_FM_DECIM + 1);
        let mut peak = 0.0_f32;
        let mut clipped = 0_usize;
        let center = DDC_TAPS / 2;

        for &sample in iq {
            let mag = sample.re.abs().max(sample.im.abs());
            if mag > peak {
                peak = mag;
            }
            if mag >= 0.95 {
                clipped += 1;
            }

            let mixed = sample * self.osc;
            self.osc *= self.step;
            self.osc_count += 1;
            if self.osc_count & 255 == 0 {
                let norm = self.osc.norm();
                if norm > 0.0 {
                    self.osc /= norm;
                }
            }

            self.delay[self.pos] = mixed;
            self.delay[self.pos + DDC_TAPS] = mixed;
            self.pos += 1;
            if self.pos == DDC_TAPS {
                self.pos = 0;
            }

            self.decim_phase += 1;
            if self.decim_phase < WIDE_FM_DECIM {
                continue;
            }
            self.decim_phase = 0;

            let window = &self.delay[self.pos..self.pos + DDC_TAPS];
            let mut re = window[center].re * self.taps[center];
            let mut im = window[center].im * self.taps[center];
            for i in 0..center {
                let tap = self.taps[i];
                let left = window[i];
                let right = window[DDC_TAPS - 1 - i];
                re += (left.re + right.re) * tap;
                im += (left.im + right.im) * tap;
            }
            out.push(Complex32::new(re, im));
        }

        let clip_pct = 100.0 * clipped as f32 / iq.len() as f32;
        (peak, clip_pct)
    }
}

/// 2x oversampled M=256 polyphase filterbank channelizer (Fred Harris M/2-hop architecture).
/// Splits a 25.6 MS/s wideband FM capture into 256 simultaneous 100 kHz-spaced channels,
/// each running at 200 kSPS complex IQ (flat passband for +/-75 kHz FM + 57 kHz RDS).
pub struct PolyphaseChannelizer {
    ifft: Arc<dyn Fft<f32>>,
    scratch: Vec<Complex32>,
    /// Phase-major reversed taps: `taps_fwd[r_p][u] = h[(P - 1 - r_p)*M + (M - 1 - u)]`
    /// so inner MAC loops traverse both `window` and `taps_fwd` contiguously forward.
    taps_fwd: [[f32; PFB_CHANNELS]; PFB_TAPS_PER_PHASE],
    delay: Vec<Complex32>,
    write_pos: usize,
    hop_count: usize,
    parity: bool,
    accum: Vec<Complex32>,
    bins: Vec<Complex32>,
}

impl PolyphaseChannelizer {
    pub fn new() -> Self {
        let ifft = FftPlanner::new().plan_fft_inverse(PFB_CHANNELS);
        let scratch = vec![Complex32::default(); ifft.get_inplace_scratch_len()];
        let h = kaiser_lowpass_taps(PFB_LEN, 90_000.0, WIDE_FM_RATE as f32, 8.0, 0.0);
        let mut taps_fwd = [[0.0_f32; PFB_CHANNELS]; PFB_TAPS_PER_PHASE];
        for (r_p, row) in taps_fwd.iter_mut().enumerate() {
            let p = PFB_TAPS_PER_PHASE - 1 - r_p;
            for (u, dst) in row.iter_mut().enumerate() {
                let q = PFB_CHANNELS - 1 - u;
                *dst = h[p * PFB_CHANNELS + q];
            }
        }
        Self {
            ifft,
            scratch,
            taps_fwd,
            delay: vec![Complex32::default(); 2 * PFB_LEN],
            write_pos: 0,
            hop_count: 0,
            parity: false,
            accum: vec![Complex32::default(); PFB_CHANNELS],
            bins: vec![Complex32::default(); PFB_CHANNELS],
        }
    }

    pub fn bin_for_freq(freq_khz: u32) -> usize {
        let delta = (freq_khz as i32 - WIDE_FM_CENTER_KHZ as i32) / 100;
        delta.rem_euclid(PFB_CHANNELS as i32) as usize
    }

    /// Feeds wideband 25.6 MS/s samples and invokes `on_frame` with all 256 channelized
    /// complex samples at 200 kSPS (once every 128 input samples).
    pub fn push(&mut self, iq: &[Complex32], mut on_frame: impl FnMut(&[Complex32])) {
        let mut cursor = 0;
        while cursor < iq.len() {
            let need = PFB_HOP - self.hop_count;
            let take = need.min(iq.len() - cursor);
            let chunk = &iq[cursor..cursor + take];
            cursor += take;

            // Bulk copy into the double-mapped delay line.
            let first = take.min(PFB_LEN - self.write_pos);
            self.delay[self.write_pos..self.write_pos + first].copy_from_slice(&chunk[..first]);
            self.delay[self.write_pos + PFB_LEN..self.write_pos + PFB_LEN + first]
                .copy_from_slice(&chunk[..first]);
            if first < take {
                let rem = take - first;
                self.delay[..rem].copy_from_slice(&chunk[first..]);
                self.delay[PFB_LEN..PFB_LEN + rem].copy_from_slice(&chunk[first..]);
            }
            self.write_pos = (self.write_pos + take) % PFB_LEN;
            self.hop_count += take;
            if self.hop_count < PFB_HOP {
                continue;
            }
            self.hop_count = 0;

            let window = &self.delay[self.write_pos..self.write_pos + PFB_LEN];
            self.accum.fill(Complex32::default());
            for (r_p, tap_row) in self.taps_fwd.iter().enumerate() {
                let x_row = &window[r_p * PFB_CHANNELS..(r_p + 1) * PFB_CHANNELS];
                for ((acc, &x), &t) in self.accum.iter_mut().zip(x_row).zip(tap_row) {
                    acc.re += x.re * t;
                    acc.im += x.im * t;
                }
            }
            // Reverse u -> q = M - 1 - u (and rotate by M/2 on odd frames for (-1)^k parity).
            let rot = if self.parity { PFB_HOP } else { 0 };
            self.parity = !self.parity;
            for (u, &val) in self.accum.iter().enumerate() {
                let q = (PFB_CHANNELS - 1 - u + rot) & (PFB_CHANNELS - 1);
                self.bins[q] = val;
            }
            self.ifft
                .process_with_scratch(&mut self.bins, &mut self.scratch);
            on_frame(&self.bins);
        }
    }
}

impl Default for PolyphaseChannelizer {
    fn default() -> Self {
        Self::new()
    }
}

/// Full-band (87.5–108.0 MHz) Welch FFT spectrum detector on a single 25.6 MS/s capture.
pub struct WidebandSpectrum {
    fft: Arc<dyn Fft<f32>>,
    hann: Vec<f32>,
    scratch: Vec<Complex32>,
    buf: Vec<Complex32>,
    powers: Vec<f32>,
    pos: usize,
    discard_left: usize,
    windows_done: usize,
    target_windows: usize,
}

impl WidebandSpectrum {
    pub fn new(discard_windows: usize, target_windows: usize) -> Self {
        let fft = FftPlanner::new().plan_fft_forward(SPEC_FFT);
        let scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
        let hann = (0..SPEC_FFT)
            .map(|i| 0.5 - 0.5 * (TAU * i as f32 / (SPEC_FFT - 1) as f32).cos())
            .collect();
        Self {
            fft,
            hann,
            scratch,
            buf: vec![Complex32::default(); SPEC_FFT],
            powers: vec![0.0; SPEC_FFT],
            pos: 0,
            discard_left: discard_windows,
            windows_done: 0,
            target_windows: target_windows.max(1),
        }
    }

    pub fn is_ready(&self) -> bool {
        self.windows_done >= self.target_windows
    }

    pub fn push(&mut self, iq: &[Complex32]) -> bool {
        if self.is_ready() {
            return true;
        }
        for &sample in iq {
            self.buf[self.pos] = sample;
            self.pos += 1;
            if self.pos < SPEC_FFT {
                continue;
            }
            self.pos = 0;
            if self.discard_left > 0 {
                self.discard_left -= 1;
                continue;
            }
            for (s, &w) in self.buf.iter_mut().zip(&self.hann) {
                *s *= w;
            }
            self.fft
                .process_with_scratch(&mut self.buf, &mut self.scratch);
            for (p, s) in self.powers.iter_mut().zip(&self.buf) {
                *p += s.norm_sqr();
            }
            self.windows_done += 1;
            if self.windows_done >= self.target_windows {
                return true;
            }
        }
        false
    }

    /// SNR of every 100 kHz slot between 87.5 and 108.0 MHz.
    ///
    /// The floor is a low percentile of the smoothed in-band spectrum. In a crowded band most
    /// slots carry a station, so a median (or quartile) of the slots is itself a station level
    /// and hides everything that is not well above the average station.
    pub fn slots(&self) -> Vec<(u32, f32)> {
        const FLOOR_PERCENT: usize = 3;
        let hz_per_bin = WIDE_FM_RATE as f32 / SPEC_FFT as f32;
        let radius = (47_000.0 / hz_per_bin) as i32;
        let lo_spur_bin = (WIDE_FM_LO_OFFSET_HZ as f32 / hz_per_bin).round() as i32;
        let bin_of = |khz: u32| {
            ((khz as f32 - WIDE_FM_CENTER_KHZ as f32) * 1000.0 / hz_per_bin).round() as i32
        };
        let mean = |center: i32, radius: i32| {
            let (mut sum, mut count) = (0.0_f32, 0_u32);
            for bin in center - radius..=center + radius {
                if (bin - lo_spur_bin).abs() <= 3 {
                    continue; // AD9361 LO DC spur at -50 kHz and Hann skirts.
                }
                sum += self.powers[bin.rem_euclid(SPEC_FFT as i32) as usize];
                count += 1;
            }
            sum / count.max(1) as f32
        };
        let mut valleys: Vec<f32> = (bin_of(87_500)..=bin_of(108_000))
            .step_by(8)
            .map(|bin| mean(bin, 8))
            .collect();
        let index = valleys.len() * FLOOR_PERCENT / 100;
        let floor = valleys
            .select_nth_unstable_by(index, f32::total_cmp)
            .1
            .max(1e-16);
        (87_500..=108_000)
            .step_by(100)
            .map(|freq| {
                let power = mean(bin_of(freq), radius);
                (freq, 10.0 * (power.max(1e-16) / floor).log10())
            })
            .collect()
    }
}

/// Removes the LO leakage tone at -50 kHz, which sits inside the 97.7 and 97.8 MHz channels.
struct SpurNotch {
    tone: [Complex32; SPUR_PERIOD],
    level: Complex32,
    pos: usize,
    sum: Complex32,
}

const SPUR_PERIOD: usize = 512; // 25.6 MS/s / 50 kHz

impl SpurNotch {
    fn new() -> Self {
        let step = TAU * WIDE_FM_LO_OFFSET_HZ as f32 / WIDE_FM_RATE as f32;
        Self {
            tone: std::array::from_fn(|i| Complex32::from_polar(1.0, step * i as f32)),
            level: Complex32::default(),
            pos: 0,
            sum: Complex32::default(),
        }
    }

    fn process(&mut self, iq: &[Complex32], out: &mut Vec<Complex32>) {
        out.clear();
        for &sample in iq {
            let tone = self.tone[self.pos];
            self.sum += sample * tone.conj();
            out.push(sample - self.level * tone);
            self.pos += 1;
            if self.pos == SPUR_PERIOD {
                self.pos = 0;
                self.level += (self.sum / SPUR_PERIOD as f32 - self.level) * 0.01;
                self.sum = Complex32::default();
            }
        }
    }
}

/// One slot while its content is measured.
struct SlotCheck {
    freq_khz: u32,
    signal_db: f32,
    bin: usize,
    /// The mirror of this channel around the LO; an IQ image is its conjugate.
    mirror_bin: usize,
    meter: QualityMeter,
    mirror_product: Complex32,
    mirror_power: f32,
}

impl SlotCheck {
    fn new(freq_khz: u32, signal_db: f32) -> Self {
        let bin = PolyphaseChannelizer::bin_for_freq(freq_khz);
        Self {
            freq_khz,
            signal_db,
            bin,
            // f -> 2 * LO - f, with the LO 50 kHz below channel 0.
            mirror_bin: PFB_CHANNELS - 1 - bin,
            meter: QualityMeter::new(PFB_CHANNEL_RATE),
            mirror_product: Complex32::default(),
            mirror_power: 0.0,
        }
    }

    fn push(&mut self, frames: &[Complex32]) {
        for frame in frames.chunks_exact(PFB_CHANNELS) {
            let (z, mirror) = (frame[self.bin], frame[self.mirror_bin]);
            self.meter.push(z);
            self.mirror_product += z * mirror;
            self.mirror_power += mirror.norm_sqr();
        }
    }

    fn is_image(&self) -> bool {
        let samples = self.meter.samples() as f32;
        let power = self.meter.power() * samples;
        power < self.mirror_power
            && self.mirror_product.norm_sqr() > 0.25 * power * self.mirror_power
    }
}

/// Runs `work` for every item on a few threads: a full band is too much for one at 25.6 MS/s.
fn for_each_parallel<T: Send>(items: &mut [T], work: impl Fn(&mut T) + Sync) {
    const THREADS: usize = 4;
    if items.len() < 2 * THREADS {
        items.iter_mut().for_each(work);
        return;
    }
    let size = items.len().div_ceil(THREADS);
    let work = &work;
    std::thread::scope(|scope| {
        for part in items.chunks_mut(size) {
            scope.spawn(move || part.iter_mut().for_each(work));
        }
    });
}

/// How many slots each step dropped; logged as one line per scan.
#[derive(Default, Debug)]
struct Tally {
    weak: usize,
    noise: usize,
    offset: usize,
    carrier: usize,
    image: usize,
    adjacent: usize,
    unconfirmed: usize,
    listed: usize,
}

struct ChannelProbe {
    freq_khz: u32,
    bin: usize,
    signal_db: f32,
    prev_z: Complex32,
    pilot: Pilot,
    rds: Decoder,
    published: bool,
    /// Needs a pilot lock or RDS before it is listed.
    marginal: bool,
}

impl ChannelProbe {
    fn new(freq_khz: u32, signal_db: f32, marginal: bool) -> Self {
        Self {
            marginal,
            freq_khz,
            bin: PolyphaseChannelizer::bin_for_freq(freq_khz),
            signal_db,
            prev_z: Complex32::default(),
            pilot: Pilot::with_rate(PFB_CHANNEL_RATE),
            rds: Decoder::with_sample_rate(freq_khz, PFB_CHANNEL_RATE),
            published: false,
        }
    }

    #[inline]
    fn push(&mut self, z: Complex32) -> bool {
        let diff = z * self.prev_z.conj();
        self.prev_z = z;
        let mpx = diff.arg() * (PFB_CHANNEL_RATE / (TAU * 75_000.0));
        let (phase, rate) = self.pilot.push(mpx);
        self.rds
            .push(mpx, self.pilot.locked().then_some((phase, rate)));
        self.rds.state().pi.is_some() && self.rds.state().ps.is_some()
    }

    fn confirmed(&self) -> bool {
        self.pilot.locked() || self.rds.state().pi.is_some()
    }

    fn to_finding(&self) -> Finding {
        Finding {
            freq_khz: self.freq_khz,
            signal_db: self.signal_db,
            stereo: self.pilot.locked(),
            rds: Some(self.rds.state().clone()),
        }
    }
}

enum ScanPhase {
    Spectrum(WidebandSpectrum),
    Verify {
        pfb: Box<PolyphaseChannelizer>,
        slots: Vec<SlotCheck>,
        frames_seen: usize,
    },
    RdsPeek {
        pfb: Box<PolyphaseChannelizer>,
        probes: Vec<ChannelProbe>,
        samples_fed: usize,
        max_samples: usize,
        last_progress_samples: usize,
    },
    Done,
}

/// Incremental wideband FM scanner: runs Welch spectrum detection + simultaneous parallel
/// polyphase RDS decoding across the entire 87.5–108.0 MHz band on a single 25.6 MS/s stream.
pub struct ParallelFmScanner {
    threshold_db: f32,
    peek: bool,
    realtime: bool,
    phase: ScanPhase,
    notch: SpurNotch,
    clean: Vec<Complex32>,
    frames: Vec<Complex32>,
    tally: Tally,
    adc_peak: f32,
    clipped: usize,
    samples: usize,
}

/// Frames at 200 kS/s used to judge the content of a slot (0.25 s).
const VERIFY_FRAMES: usize = 50_000;
/// Slots this far below the user's threshold are still tried, but must prove themselves.
const THRESHOLD_MARGIN_DB: f32 = 4.0;

impl ParallelFmScanner {
    pub fn new(threshold_db: f32, peek: bool, realtime: bool, discard_windows: usize) -> Self {
        let target_windows = if realtime { 256 } else { 32 };
        Self {
            threshold_db,
            peek,
            realtime,
            phase: ScanPhase::Spectrum(WidebandSpectrum::new(discard_windows, target_windows)),
            notch: SpurNotch::new(),
            clean: Vec::new(),
            frames: Vec::new(),
            tally: Tally::default(),
            adc_peak: 0.0,
            clipped: 0,
            samples: 0,
        }
    }

    fn finish(&mut self) {
        self.phase = ScanPhase::Done;
        let clip_pct = 100.0 * self.clipped as f32 / self.samples.max(1) as f32;
        tracing::info!(
            threshold_db = self.threshold_db,
            adc_peak = self.adc_peak,
            clip_pct,
            tally = ?self.tally,
            "Geniş bant FM taraması"
        );
    }

    pub fn is_done(&self) -> bool {
        matches!(self.phase, ScanPhase::Done)
    }

    /// Processes a chunk of 25.6 MS/s IQ samples and emits progress/findings as stations lock.
    /// Returns `true` when the scan is complete.
    pub fn push(
        &mut self,
        iq: &[Complex32],
        mut emit: impl FnMut(Progress) -> Result<()>,
    ) -> Result<bool> {
        if self.is_done() {
            return Ok(true);
        }
        for sample in iq {
            let level = sample.re.abs().max(sample.im.abs());
            self.adc_peak = self.adc_peak.max(level);
            self.clipped += usize::from(level >= ADC_CLIP);
        }
        self.samples += iq.len();
        if !matches!(self.phase, ScanPhase::Spectrum(_)) {
            self.notch.process(iq, &mut self.clean);
        }
        match &mut self.phase {
            ScanPhase::Spectrum(spec) => {
                if !spec.push(iq) {
                    return Ok(false);
                }
                let minimum = self.threshold_db - THRESHOLD_MARGIN_DB;
                let mut slots = Vec::new();
                for (freq, db) in spec.slots() {
                    if db >= minimum {
                        slots.push(SlotCheck::new(freq, db));
                    } else {
                        self.tally.weak += 1;
                        tracing::debug!(freq_khz = freq, snr_db = db, reason = "zayıf", "FM adayı elendi");
                    }
                }
                emit(Progress {
                    phase: "spectrum",
                    percent: if self.peek { 8.0 } else { 40.0 },
                    frequency: WIDE_FM_CENTER_KHZ,
                    finding: None,
                })?;
                self.phase = ScanPhase::Verify {
                    pfb: Box::new(PolyphaseChannelizer::new()),
                    slots,
                    frames_seen: 0,
                };
                Ok(false)
            }
            ScanPhase::Verify {
                pfb,
                slots,
                frames_seen,
            } => {
                let frames = &mut self.frames;
                frames.clear();
                pfb.push(&self.clean, |frame| frames.extend_from_slice(frame));
                // The filter and the spur estimate settle during the first 5 ms.
                let settled = 1_000_usize.saturating_sub(*frames_seen) * PFB_CHANNELS;
                *frames_seen += frames.len() / PFB_CHANNELS;
                let usable = &frames[settled.min(frames.len())..];
                for_each_parallel(slots, |slot| slot.push(usable));
                if *frames_seen < VERIFY_FRAMES {
                    return Ok(false);
                }
                let accepted = judge(slots, self.threshold_db, &mut self.tally);
                emit(Progress {
                    phase: "spectrum",
                    percent: if self.peek { 15.0 } else { 60.0 },
                    frequency: WIDE_FM_CENTER_KHZ,
                    finding: None,
                })?;
                if !self.peek || accepted.is_empty() {
                    let total = accepted.len().max(1);
                    for (idx, (freq, db, marginal, quality)) in accepted.into_iter().enumerate() {
                        if marginal && !quality.pilot() {
                            self.tally.unconfirmed += 1;
                            continue;
                        }
                        self.tally.listed += 1;
                        emit(Progress {
                            phase: "spectrum",
                            percent: 60.0 + 40.0 * (idx + 1) as f32 / total as f32,
                            frequency: freq,
                            finding: Some(Finding {
                                freq_khz: freq,
                                signal_db: db,
                                stereo: quality.pilot(),
                                rds: None,
                            }),
                        })?;
                    }
                    self.finish();
                    return Ok(true);
                }
                let probes: Vec<ChannelProbe> = accepted
                    .into_iter()
                    .map(|(freq, db, marginal, _)| ChannelProbe::new(freq, db, marginal))
                    .collect();
                let max_secs = if self.realtime { 2.3 } else { 1.8 };
                self.phase = ScanPhase::RdsPeek {
                    pfb: Box::new(PolyphaseChannelizer::new()),
                    probes,
                    samples_fed: 0,
                    max_samples: (WIDE_FM_RATE as f64 * max_secs) as usize,
                    last_progress_samples: 0,
                };
                Ok(false)
            }
            ScanPhase::RdsPeek {
                pfb,
                probes,
                samples_fed,
                max_samples,
                last_progress_samples,
            } => {
                *samples_fed += iq.len();
                let frames = &mut self.frames;
                frames.clear();
                pfb.push(&self.clean, |frame| frames.extend_from_slice(frame));
                let frames = &*frames;
                let waiting: Vec<bool> = probes.iter().map(|p| !p.published).collect();
                for_each_parallel(probes, |probe| {
                    for frame in frames.chunks_exact(PFB_CHANNELS) {
                        if probe.published {
                            break;
                        }
                        probe.published = probe.push(frame[probe.bin]);
                    }
                });
                let newly_locked: Vec<usize> = (0..probes.len())
                    .filter(|&idx| waiting[idx] && probes[idx].published)
                    .collect();
                let total = probes.len().max(1);
                let done_count = probes.iter().filter(|p| p.published).count();
                let time_frac = (*samples_fed as f32 / *max_samples as f32).clamp(0.0, 1.0);
                let lock_frac = done_count as f32 / total as f32;
                let percent = 15.0 + 83.0 * time_frac.max(lock_frac);

                for idx in newly_locked {
                    let finding = probes[idx].to_finding();
                    self.tally.listed += 1;
                    emit(Progress {
                        phase: "rds_peek",
                        percent,
                        frequency: finding.freq_khz,
                        finding: Some(finding),
                    })?;
                }

                if done_count == probes.len() || *samples_fed >= *max_samples {
                    for probe in probes.iter_mut() {
                        if !probe.published {
                            probe.published = true;
                            if probe.marginal && !probe.confirmed() {
                                self.tally.unconfirmed += 1;
                                tracing::debug!(
                                    freq_khz = probe.freq_khz,
                                    snr_db = probe.signal_db,
                                    reason = "pilot veya RDS doğrulamadı",
                                    "FM adayı elendi"
                                );
                                continue;
                            }
                            self.tally.listed += 1;
                            let finding = probe.to_finding();
                            emit(Progress {
                                phase: "rds_peek",
                                percent: 99.0,
                                frequency: finding.freq_khz,
                                finding: Some(finding),
                            })?;
                        }
                    }
                    self.finish();
                    return Ok(true);
                }

                // Periodic progress heartbeat (~every 150 ms of RF) while waiting for remaining RDS locks.
                if *samples_fed - *last_progress_samples >= WIDE_FM_RATE as usize / 7 {
                    *last_progress_samples = *samples_fed;
                    let freq = probes
                        .iter()
                        .find(|p| !p.published)
                        .map_or(WIDE_FM_CENTER_KHZ, |p| p.freq_khz);
                    emit(Progress {
                        phase: "rds_peek",
                        percent,
                        frequency: freq,
                        finding: None,
                    })?;
                }
                Ok(false)
            }
            ScanPhase::Done => Ok(true),
        }
    }
}

/// Slots that carry a programme, as `(frequency, SNR, marginal, quality)`.
fn judge(
    slots: &[SlotCheck],
    threshold_db: f32,
    tally: &mut Tally,
) -> Vec<(u32, f32, bool, Quality)> {
    let mut accepted: Vec<(u32, f32, bool, Quality)> = Vec::new();
    for slot in slots {
        let quality = slot.meter.quality();
        let verdict = quality.verdict();
        let reason = match verdict {
            Verdict::Offset => {
                tally.offset += 1;
                "komşu kanal: frekans kayık"
            }
            Verdict::Noise => {
                tally.noise += 1;
                "gürültü veya sızıntı"
            }
            Verdict::Carrier => {
                tally.carrier += 1;
                "modülasyonsuz taşıyıcı"
            }
            _ if slot.is_image() => {
                tally.image += 1;
                "ayna görüntüsü"
            }
            _ => {
                let marginal = verdict == Verdict::Marginal || slot.signal_db < threshold_db;
                accepted.push((slot.freq_khz, slot.signal_db, marginal, quality));
                if marginal {
                    "sınırda, doğrulanacak"
                } else {
                    "temiz"
                }
            }
        };
        tracing::debug!(
            freq_khz = slot.freq_khz,
            snr_db = slot.signal_db,
            noise_db = quality.noise_db,
            offset_khz = quality.offset_khz,
            pilot_db = quality.pilot_db,
            envelope = quality.envelope,
            reason,
            "FM adayı"
        );
    }
    // Two programmes cannot share neighbouring 100 kHz slots at one site: keep the stronger.
    let levels: Vec<(u32, f32)> = accepted.iter().map(|a| (a.0, a.1)).collect();
    accepted.retain(|&(freq, db, ..)| {
        let covered = levels
            .iter()
            .any(|&(other, level)| other.abs_diff(freq) == 100 && level > db);
        if covered {
            tally.adjacent += 1;
            tracing::debug!(freq_khz = freq, snr_db = db, reason = "100 kHz komşusu daha güçlü", "FM adayı elendi");
        }
        !covered
    });
    accepted
}

const ADC_CLIP: f32 = 0.95;

/// Lowers the gain while the whole band overloads the ADC: clipping spreads intermodulation
/// over the band and buries weak stations. Returns the gain in use.
pub fn protect_scan_gain(source: &mut dyn SdrSource, mut gain: f32) -> Result<f32> {
    if !source.realtime() {
        return Ok(gain);
    }
    let mut buf = vec![Complex32::default(); 65_536];
    for _ in 0..3 {
        for _ in 0..2 {
            source.read(&mut buf)?;
        }
        let (mut clipped, mut total) = (0_usize, 0_usize);
        for _ in 0..4 {
            let count = source.read(&mut buf)?;
            total += count;
            clipped += buf[..count]
                .iter()
                .filter(|s| s.re.abs().max(s.im.abs()) >= ADC_CLIP)
                .count();
        }
        if clipped * 5_000 <= total || gain < 16.0 {
            break;
        }
        gain -= 6.0;
        source.gain(gain, false)?;
        tracing::info!(gain_db = gain, "Tarama kazancı düşürüldü: ADC doyuyor");
    }
    Ok(gain)
}

/// Software gain optimizer for wideband 25.6 MS/s FM mode: maximizes target-channel SNR
/// while keeping the full-band 12-bit ADC peak cleanly below saturation.
pub fn optimize_wideband_fm_gain(
    source: &mut dyn SdrSource,
    freq_khz: u32,
) -> Result<GainOptimization> {
    const CANDIDATES: [f32; 7] = [24.0, 30.0, 34.0, 38.0, 42.0, 46.0, 50.0];
    const MAX_CLEAN_PEAK: f32 = 0.78;
    const SETTLE_CHUNKS: usize = 4; // ~10 ms at 25.6 MS/s with 65536-sample chunks
    const MEASURE_FFTS: usize = 16;

    let rate = source.configure_with_offset(
        WIDE_FM_CENTER_KHZ,
        WIDE_FM_RATE,
        WIDE_FM_LO_OFFSET_HZ,
    )?;
    let mut ddc = WidebandDdc::new(WIDE_FM_CENTER_KHZ, freq_khz, rate);
    let ddc_rate = rate / WIDE_FM_DECIM as u32;
    let fft = FftPlanner::new().plan_fft_forward(CHANNEL_FFT);
    let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
    let mut bins = vec![Complex32::default(); CHANNEL_FFT];
    let window: Vec<f32> = (0..CHANNEL_FFT)
        .map(|i| 0.5 - 0.5 * (TAU * i as f32 / CHANNEL_FFT as f32).cos())
        .collect();
    let mut powers = vec![0.0_f32; CHANNEL_FFT];
    let mut raw = vec![Complex32::default(); 65_536];
    let mut decimated = Vec::with_capacity(4_096);

    let mut best: Option<GainOptimization> = None;
    let mut fallback = GainOptimization {
        gain_db: 36.0,
        snr_db: -40.0,
        adc_peak: 0.0,
    };

    for gain in CANDIDATES {
        source.gain(gain, false)?;
        for _ in 0..SETTLE_CHUNKS {
            let _ = source.read(&mut raw)?;
        }
        ddc.retarget(freq_khz);
        let mut peak = 0.0_f32;
        let mut clipped = false;
        let mut ffts = 0_usize;
        let mut idx = 0_usize;
        let mut reads = 0_usize;
        powers.fill(0.0);

        while ffts < MEASURE_FFTS && reads < 24 {
            let n = source.read(&mut raw)?;
            reads += 1;
            if n == 0 {
                continue;
            }
            let (chunk_peak, chunk_clip) = ddc.process(&raw[..n], &mut decimated);
            peak = peak.max(chunk_peak);
            if chunk_clip > 0.0 {
                clipped = true;
            }
            for &s in &decimated {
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
        }
        if ffts == 0 {
            continue;
        }
        let snr = compute_channel_snr(&mut powers, ddc_rate as usize);
        let candidate = GainOptimization {
            gain_db: gain,
            snr_db: snr,
            adc_peak: peak,
        };
        if !clipped && peak < MAX_CLEAN_PEAK {
            if best.is_none_or(|prev| candidate.snr_db > prev.snr_db + 0.4) {
                best = Some(candidate);
            }
        } else {
            if best.is_none() && candidate.adc_peak < fallback.adc_peak.max(1.0) {
                fallback = candidate;
            }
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
    use crate::{
        dsp::{Fm, AUDIO_RATE},
        sdr::MockRfSource,
    };

    const WIDE_FM_DDC_RATE: u32 = WIDE_FM_RATE / WIDE_FM_DECIM as u32;

    #[test]
    fn polyphase_channelizer_extracts_exact_baseband_and_rejects_adjacent_blocker() {
        let mut pfb = PolyphaseChannelizer::new();
        let target_freq = 92_000_u32;
        let blocker_freq = 92_200_u32;
        let target_bin = PolyphaseChannelizer::bin_for_freq(target_freq);
        let target_offset = (target_freq as f64 - WIDE_FM_CENTER_KHZ as f64) * 1000.0 + 15_000.0;
        let blocker_offset = (blocker_freq as f64 - WIDE_FM_CENTER_KHZ as f64) * 1000.0;

        // 16384 input samples = 128 output frames at 200 kSPS.
        let iq: Vec<Complex32> = (0..16_384)
            .map(|n| {
                let t = n as f64 / f64::from(WIDE_FM_RATE);
                let desired = Complex32::from_polar(
                    0.25,
                    (std::f64::consts::TAU * target_offset * t) as f32,
                );
                let blocker = Complex32::from_polar(
                    1.0,
                    (std::f64::consts::TAU * blocker_offset * t) as f32,
                );
                desired + blocker
            })
            .collect();

        let mut channel_out = Vec::new();
        pfb.push(&iq, |frame| channel_out.push(frame[target_bin]));
        assert_eq!(channel_out.len(), 128);

        // Skip initial filter transient (20 output samples), take 80 samples = exactly 6.0 cycles
        // of 15 kHz at 200 kSPS so rectangular DFT has zero sidelobe leakage at -15 kHz / DC.
        let steady = &channel_out[20..100];
        let tone_power = |hz: f64| -> f32 {
            let sum: Complex32 = steady
                .iter()
                .enumerate()
                .map(|(i, &s)| {
                    let ang = -std::f64::consts::TAU * hz * i as f64 / f64::from(PFB_CHANNEL_RATE);
                    s * Complex32::from_polar(1.0, ang as f32)
                })
                .sum();
            sum.norm() / steady.len() as f32
        };
        let desired_amp = tone_power(15_000.0);
        let mirrored_amp = tone_power(-15_000.0);
        let dc_blocker_amp = tone_power(0.0);
        // Desired tone survives near full amplitude; image and 200 kHz blocker are >55 dB down.
        assert!(desired_amp > 0.20, "desired_amp={desired_amp}");
        assert!(
            20.0 * (mirrored_amp.max(1e-7) / desired_amp).log10() < -55.0,
            "image rejection failed: {mirrored_amp} vs {desired_amp}"
        );
        assert!(
            20.0 * (dc_blocker_amp.max(1e-7) / desired_amp).log10() < -55.0,
            "blocker rejection failed: {dc_blocker_amp} vs {desired_amp}"
        );
    }

    #[test]
    fn wideband_ddc_preserves_stereo_and_instant_retarget() {
        let mut source = MockRfSource::new();
        source
            .configure_with_offset(WIDE_FM_CENTER_KHZ, WIDE_FM_RATE, WIDE_FM_LO_OFFSET_HZ)
            .unwrap();
        let mut ddc = WidebandDdc::new(WIDE_FM_CENTER_KHZ, 88_400, WIDE_FM_RATE);
        let mut fm = Fm::new(88_400, 50, WIDE_FM_DDC_RATE);
        let mut raw = vec![Complex32::default(); 65_536];
        let mut decimated = Vec::new();
        let mut audio = Vec::new();
        // ~256 ms of wideband IQ -> stereo pilot lock and clean L/R separation.
        for _ in 0..100 {
            source.read(&mut raw).unwrap();
            let (peak, clip) = ddc.process(&raw, &mut decimated);
            fm.process_decimated(&decimated, peak, clip, |s| audio.push(s));
        }
        let metrics = fm.metrics(0.0, None, 0, 0);
        assert!(metrics.pilot_locked && metrics.stereo && metrics.audio_level > 0.08);
        let tone = |channel: usize, hz: f32| {
            audio[4800..]
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    Complex32::from_polar(s[channel], TAU * hz * i as f32 / AUDIO_RATE as f32)
                })
                .sum::<Complex32>()
                .norm()
        };
        assert!(tone(0, 330.0) > 6.0 * tone(1, 330.0));
        assert!(tone(1, 412.5) > 6.0 * tone(0, 412.5));

        // Instant retarget to 98.8 MHz without reconfiguring SDR source!
        ddc.retarget(98_800);
        let mut fm2 = Fm::new(98_800, 50, WIDE_FM_DDC_RATE);
        let mut audio2 = Vec::new();
        for _ in 0..100 {
            source.read(&mut raw).unwrap();
            let (peak, clip) = ddc.process(&raw, &mut decimated);
            fm2.process_decimated(&decimated, peak, clip, |s| audio2.push(s));
        }
        assert!(fm2.metrics(0.0, None, 0, 0).stereo);
        assert!(audio2.len() > 10_000);
    }

    #[test]
    fn parallel_wideband_scanner_decodes_all_six_mock_stations_simultaneously() {
        let mut source = MockRfSource::new();
        source
            .configure_with_offset(WIDE_FM_CENTER_KHZ, WIDE_FM_RATE, WIDE_FM_LO_OFFSET_HZ)
            .unwrap();
        let mut scanner = ParallelFmScanner::new(10.0, true, false, 1);
        let mut raw = vec![Complex32::default(); 65_536];
        let mut found: Vec<(u32, Option<String>, bool)> = Vec::new();
        while !scanner.is_done() {
            source.read(&mut raw).unwrap();
            scanner
                .push(&raw, |progress| {
                    if let Some(f) = progress.finding {
                        found.push((f.freq_khz, f.rds.and_then(|r| r.ps), f.stereo));
                    }
                    Ok(())
                })
                .unwrap();
        }
        found.sort_by_key(|&(freq, _, _)| freq);
        assert_eq!(
            found,
            vec![
                (88_400, Some("TRT FM  ".into()), true),
                (92_000, Some("KRAL FM ".into()), true),
                (95_600, Some("TRTRAD1 ".into()), true),
                (98_800, Some("SLOWTURK".into()), true),
                (101_200, Some("SEMERKND".into()), true),
                (106_000, Some("PAL FM  ".into()), true),
            ]
        );
    }

    #[test]
    fn simultaneous_live_fm_playback_and_parallel_band_scan_has_zero_audio_gaps() {
        let mut source = MockRfSource::new();
        source
            .configure_with_offset(WIDE_FM_CENTER_KHZ, WIDE_FM_RATE, WIDE_FM_LO_OFFSET_HZ)
            .unwrap();
        // Live listener tuned to 92.0 MHz while full-band scan runs on the exact same IQ chunks.
        let mut ddc = WidebandDdc::new(WIDE_FM_CENTER_KHZ, 92_000, WIDE_FM_RATE);
        let mut fm = Fm::new(92_000, 50, WIDE_FM_DDC_RATE);
        let mut scanner = ParallelFmScanner::new(10.0, true, false, 1);

        let mut raw = vec![Complex32::default(); 65_536];
        let mut decimated = Vec::new();
        let mut audio_samples = 0_usize;
        let mut total_iq = 0_usize;
        let mut found: Vec<(u32, Option<String>)> = Vec::new();

        while !scanner.is_done() {
            source.read(&mut raw).unwrap();
            total_iq += raw.len();
            let (peak, clip) = ddc.process(&raw, &mut decimated);
            fm.process_decimated(&decimated, peak, clip, |_| {
                audio_samples += 1;
            });
            scanner
                .push(&raw, |progress| {
                    if let Some(f) = progress.finding {
                        found.push((f.freq_khz, f.rds.and_then(|r| r.ps)));
                    }
                    Ok(())
                })
                .unwrap();
        }

        // Audio sample count must match exact 48 kHz continuous cadence with zero dropped samples.
        let expected_audio = (total_iq as f64 * f64::from(AUDIO_RATE) / f64::from(WIDE_FM_RATE)) as usize;
        assert!(
            audio_samples.abs_diff(expected_audio) <= 64,
            "audio gap detected: got {audio_samples}, expected ~{expected_audio}"
        );
        let metrics = fm.metrics(0.0, None, 0, 0);
        assert!(metrics.pilot_locked && metrics.stereo && metrics.audio_level > 0.08);
        assert_eq!(fm.rds().ps.as_deref(), Some("KRAL FM "));

        found.sort_by_key(|&(freq, _)| freq);
        assert_eq!(found.len(), 6);
        assert_eq!(found[0], (88_400, Some("TRT FM  ".into())));
        assert_eq!(found[1], (92_000, Some("KRAL FM ".into())));
        assert_eq!(found[5], (106_000, Some("PAL FM  ".into())));
    }

    /// Mock noise power inside the ~150 kHz an FM signal occupies.
    const NOISE_150_KHZ: f32 = 2.16e-4 * 150.0 / 25_600.0;
    const STEREO: (f32, f32) = (1.0, 1.0);

    fn amplitude(snr_db: f32) -> f32 {
        (NOISE_150_KHZ * 10.0_f32.powf(snr_db / 10.0)).sqrt()
    }

    /// Scans a synthetic band with receiver faults: an LO spur and an IQ image.
    fn scan_band(
        seed: u32,
        stations: &[(u32, f32, (f32, f32))],
        peek: bool,
        image: f32,
    ) -> Vec<(u32, bool)> {
        let stations: Vec<_> = stations.iter().map(|&(f, db, p)| (f, amplitude(db), p)).collect();
        let mut source = MockRfSource::wide_band(seed, &stations);
        let step = TAU * WIDE_FM_LO_OFFSET_HZ as f32 / WIDE_FM_RATE as f32;
        let lo: Vec<_> = (0..SPUR_PERIOD)
            .map(|i| Complex32::from_polar(1.0, step * i as f32))
            .collect();
        let mut scanner = ParallelFmScanner::new(10.0, peek, false, 1);
        let mut raw = vec![Complex32::default(); 65_536]; // a multiple of SPUR_PERIOD
        let mut found = Vec::new();
        while !scanner.is_done() {
            source.read(&mut raw).unwrap();
            for (i, sample) in raw.iter_mut().enumerate() {
                let lo = lo[i % SPUR_PERIOD];
                *sample += sample.conj() * lo * lo * image + lo * 0.02;
            }
            scanner
                .push(&raw, |progress| {
                    found.extend(progress.finding.map(|f| (f.freq_khz, f.stereo)));
                    Ok(())
                })
                .unwrap();
        }
        found.sort_unstable();
        found
    }

    /// Every 200 kHz slot used, as in a crowded city, except a few empty ones.
    fn crowded_band() -> Vec<(u32, f32, (f32, f32))> {
        const EMPTY: [u32; 4] = [90_200, 97_600, 99_000, 103_200];
        (87_600..=108_000)
            .step_by(200)
            .filter(|freq| !EMPTY.contains(freq))
            .enumerate()
            .map(|(i, freq)| {
                // 14-44 dB in a scrambled order, so weak stations sit next to strong ones.
                let mut snr = 14.0 + (i * 17 % 31) as f32;
                if freq == 97_800 {
                    snr = 20.0; // shares its channel with the LO spur
                }
                (freq, snr, STEREO)
            })
            .collect()
    }

    #[test]
    fn crowded_band_lists_every_station_and_no_empty_slot_in_repeated_scans() {
        let stations = crowded_band();
        let expected: Vec<_> = stations.iter().map(|s| (s.0, true)).collect();
        for seed in 0..3 {
            assert_eq!(scan_band(seed, &stations, false, 0.003), expected, "seed {seed}");
        }
    }

    #[test]
    fn content_check_separates_weak_mono_and_edge_stations_from_ghosts() {
        let stations = [
            (87_500, 25.0, STEREO),
            (92_000, 50.0, STEREO),
            (92_200, 16.0, STEREO), // 34 dB below its neighbour; 91.8 is empty
            (95_000, 25.0, (1.0, 0.0)),
            (101_000, 30.0, (0.0, 0.0)), // bare carrier
            (105_000, 58.0, STEREO),     // image at 195.5 - 105.0 = 90.5
            (108_000, 25.0, STEREO),
        ];
        let expected = [
            (87_500, true),
            (92_000, true),
            (92_200, true),
            (95_000, false),
            (105_000, true),
            (108_000, true),
        ];
        assert_eq!(scan_band(1, &stations, false, 0.02), expected);
        assert_eq!(scan_band(2, &[], false, 0.0), []);
    }

    #[test]
    fn marginal_station_is_listed_only_when_pilot_or_rds_confirms_it() {
        let found = scan_band(3, &[(94_000, 11.0, STEREO), (96_000, 25.0, STEREO)], true, 0.0);
        assert_eq!(found, [(94_000, true), (96_000, true)]);
    }
}
