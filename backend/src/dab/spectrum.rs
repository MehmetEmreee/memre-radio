use super::CHANNELS;
use crate::sdr::{self, WIDE_FM_RATE};
use anyhow::{ensure, Context, Result};
use rustfft::{num_complex::Complex32, Fft, FftPlanner};
use std::{
    collections::BTreeMap,
    f32::consts::TAU,
    io::{self, Write},
    sync::Arc,
    time::{Duration, Instant},
};

const N: usize = 4096;
const WIDE_N: usize = 16_384;
/// Four 25.6 MS/s wideband hops covering all 41 Band III channels (174.928–239.200 MHz).
/// Every channel sits within ±7.87 MHz (< 62% of Nyquist) and every hop center lands cleanly
/// in a guard gap between DAB+ channels (zero LO DC spur overlap).
pub const WIDE_BAND_III_HOPS: [u32; 4] = [182_800, 198_500, 214_200, 231_640];
const WIDE_MAX_OFFSET_HZ: f32 = 8_500_000.0;
const WIDE_SHOULDER_THRESHOLD: f32 = 1.45;

struct Analyzer {
    fft: Arc<dyn Fft<f32>>,
    hann: Vec<f32>,
}

impl Analyzer {
    fn new() -> Self {
        Self {
            fft: FftPlanner::new().plan_fft_forward(N),
            hann: (0..N)
                .map(|i| 0.5 - 0.5 * (TAU * i as f32 / N as f32).cos())
                .collect(),
        }
    }

    fn powers(
        &self,
        source: &mut dyn sdr::SdrSource,
        freq: u32,
        rate: u32,
        discard: usize,
        windows: usize,
    ) -> Result<[f32; N]> {
        source.configure(freq, rate)?;
        let mut powers = [0.0; N];
        let mut buffer = [Complex32::default(); N];
        let mut scratch = vec![Complex32::default(); self.fft.get_inplace_scratch_len()];
        for window in 0..discard + windows {
            let deadline = Instant::now() + Duration::from_millis(350);
            let mut count = 0;
            while count < N {
                count += source.read(&mut buffer[count..])?;
                ensure!(Instant::now() < deadline, "IQ zaman aşımı ({freq} kHz)");
            }
            if window < discard {
                continue;
            }
            for (sample, weight) in buffer.iter_mut().zip(&self.hann) {
                *sample *= weight;
            }
            self.fft.process_with_scratch(&mut buffer, &mut scratch);
            for (power, sample) in powers.iter_mut().zip(&buffer) {
                *power += sample.norm_sqr() / (windows as f32 * N as f32 * N as f32);
            }
        }
        Ok(powers)
    }
}

pub const DAB_INPUTS_DUAL: [(usize, &str); 2] = [(0, "RX2"), (1, "TX/RX")];

pub fn dab_inputs(source: &dyn sdr::SdrSource) -> &'static [(usize, &'static str)] {
    if source.rx_channels() >= 2 {
        &DAB_INPUTS_DUAL
    } else {
        &DAB_INPUTS_DUAL[..1]
    }
}

pub fn candidates(
    source: &mut dyn sdr::SdrSource,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<u32>> {
    if source.supports_wideband() {
        return candidates_wideband(source, cancelled);
    }
    let analyzer = Analyzer::new();
    let inputs = dab_inputs(source);
    let mut best_by_freq: std::collections::BTreeMap<u32, f32> = std::collections::BTreeMap::new();
    for &(channel, antenna) in inputs {
        if cancelled() {
            break;
        }
        source.set_rx_input(channel, antenna)?;
        for freq in CHANNELS {
            if cancelled() {
                break;
            }
            let ratio = shoulder_ratio(
                &analyzer.powers(source, freq, super::RATE, 6, 10)?,
                super::RATE,
            );
            if ratio >= 1.6 {
                best_by_freq
                    .entry(freq)
                    .and_modify(|prev| *prev = prev.max(ratio))
                    .or_insert(ratio);
            }
        }
    }
    let mut candidates: Vec<_> = best_by_freq.into_iter().collect();
    candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
    Ok(candidates.into_iter().map(|(freq, _)| freq).collect())
}

/// Fast 4-hop wideband Band III OFDM spectrum sweep across all B210 RX ports
/// (~150 ms per port for all 41 channels).
pub fn candidates_wideband(
    source: &mut dyn sdr::SdrSource,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<u32>> {
    let fft = FftPlanner::new().plan_fft_forward(WIDE_N);
    let hann: Vec<f32> = (0..WIDE_N)
        .map(|i| 0.5 - 0.5 * (TAU * i as f32 / WIDE_N as f32).cos())
        .collect();
    let mut buffer = vec![Complex32::default(); WIDE_N];
    let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
    let mut powers = vec![0.0_f32; WIDE_N];
    let discard = if source.realtime() { 4 } else { 1 };
    let windows = if source.realtime() { 24 } else { 4 };
    let mut best: BTreeMap<u32, f32> = BTreeMap::new();
    let inputs = dab_inputs(source);

    for &(channel, antenna) in inputs {
        if cancelled() {
            break;
        }
        source.set_rx_input(channel, antenna)?;
        for center in WIDE_BAND_III_HOPS {
            if cancelled() {
                break;
            }
            let rate = source.configure(center, WIDE_FM_RATE)?;
            powers.fill(0.0);
            for window in 0..discard + windows {
                let deadline = Instant::now() + Duration::from_millis(400);
                let mut count = 0;
                while count < WIDE_N {
                    if cancelled() {
                        return Ok(Vec::new());
                    }
                    count += source.read(&mut buffer[count..])?;
                    ensure!(
                        Instant::now() < deadline,
                        "Geniş bant Band III IQ zaman aşımı ({center} kHz)"
                    );
                }
                if window < discard {
                    continue;
                }
                for (sample, &weight) in buffer.iter_mut().zip(&hann) {
                    *sample *= weight;
                }
                fft.process_with_scratch(&mut buffer, &mut scratch);
                for (power, sample) in powers.iter_mut().zip(&buffer) {
                    *power += sample.norm_sqr();
                }
            }
            for freq in CHANNELS {
                let offset_hz = (freq as f32 - center as f32) * 1000.0;
                if offset_hz.abs() > WIDE_MAX_OFFSET_HZ {
                    continue;
                }
                let ratio = shoulder_ratio_at(&powers, rate, offset_hz);
                best.entry(freq)
                    .and_modify(|prev| *prev = prev.max(ratio))
                    .or_insert(ratio);
            }
        }
    }

    let mut found: Vec<(u32, f32)> = best
        .into_iter()
        .filter(|&(_, ratio)| ratio >= WIDE_SHOULDER_THRESHOLD)
        .collect();
    found.sort_by(|a, b| b.1.total_cmp(&a.1));
    tracing::info!(candidates = ?found, "Geniş bant Band III DAB+ adayları");
    Ok(found.into_iter().map(|(freq, _)| freq).collect())
}

pub(crate) fn probe_db(source: &mut dyn sdr::SdrSource, freq: u32) -> Result<f32> {
    let rate = super::RATE;
    let powers = Analyzer::new().powers(source, freq, rate, 8, 12)?;
    Ok(10.0 * shoulder_ratio(&powers, rate).log10())
}

#[derive(Clone, Debug)]
pub struct DabGainOptimization {
    pub rx_channel: usize,
    pub antenna: &'static str,
    pub gain_db: f32,
    pub margin_db: f32,
    pub adc_peak: f32,
    pub adc_clip_pct: f32,
}

/// Software per-ensemble DAB+ input & gain sweep: compares available B210 RX
/// antennas (RX1·RX2 and RX2·TX/RX) and selects the clean gain that maximizes
/// OFDM shoulder margin without LNA overload or high-PAPR COFDM clipping.
pub fn optimize_dab_gain(
    source: &mut dyn sdr::SdrSource,
    freq_khz: u32,
) -> Result<DabGainOptimization> {
    // Live B210 Band III measurements show optimal SNR in 34..48 dB and out-of-band
    // LNA overload above ~54 dB; keep dense sampling across the linear sweet spot.
    const CANDIDATES: [f32; 8] = [28.0, 34.0, 38.0, 42.0, 46.0, 50.0, 56.0, 62.0];
    const MAX_CLEAN_PEAK: f32 = 0.82;
    const SATURATION_STOP_PEAK: f32 = 0.88;
    const DEFAULT_FALLBACK_MAX_GAIN: f32 = 46.0;
    const DISCARD_WINDOWS: usize = 5;
    const MEASURE_WINDOWS: usize = 10;

    let analyzer = Analyzer::new();
    let mut buffer = [Complex32::default(); N];
    let mut scratch = vec![Complex32::default(); analyzer.fft.get_inplace_scratch_len()];
    let mut powers = [0.0_f32; N];
    let inputs = dab_inputs(source);

    // Quick port pre-check at nominal 42 dB so dual-antenna B210 picks the right port fast;
    // if margins are close (within 2.5 dB) or weak (< 4 dB), sweep both ports thoroughly.
    let mut ports_to_sweep: Vec<(usize, &'static str)> = Vec::with_capacity(inputs.len());
    if inputs.len() == 1 {
        ports_to_sweep.push(inputs[0]);
    } else {
        let mut probed = Vec::with_capacity(inputs.len());
        for &(ch, ant) in inputs {
            source.set_rx_input(ch, ant)?;
            source.gain(42.0, false)?;
            let p = analyzer.powers(source, freq_khz, super::RATE, 5, 8)?;
            let margin = 10.0 * shoulder_ratio(&p, super::RATE).max(1e-6).log10();
            probed.push((ch, ant, margin));
        }
        probed.sort_by(|a, b| b.2.total_cmp(&a.2));
        ports_to_sweep.push((probed[0].0, probed[0].1));
        if probed[0].2 < 4.0 || (probed[0].2 - probed[1].2).abs() < 2.5 {
            ports_to_sweep.push((probed[1].0, probed[1].1));
        }
    }

    let mut best_signal: Option<DabGainOptimization> = None;
    let mut best_headroom: Option<DabGainOptimization> = None;
    let mut least_clipped: Option<DabGainOptimization> = None;

    for (rx_channel, antenna) in ports_to_sweep {
        source.set_rx_input(rx_channel, antenna)?;
        source.configure(freq_khz, super::RATE)?;

        for gain in CANDIDATES {
            source.gain(gain, false)?;
            powers.fill(0.0);
            let mut peak = 0.0_f32;
            let mut clipped = 0_usize;
            let mut measured_samples = 0_usize;

            for window in 0..DISCARD_WINDOWS + MEASURE_WINDOWS {
                let deadline = Instant::now() + Duration::from_millis(350);
                let mut count = 0;
                while count < N {
                    count += source.read(&mut buffer[count..])?;
                    ensure!(Instant::now() < deadline, "IQ zaman aşımı ({freq_khz} kHz)");
                }
                if window < DISCARD_WINDOWS {
                    continue;
                }
                for (sample, weight) in buffer.iter_mut().zip(&analyzer.hann) {
                    let mag = sample.re.abs().max(sample.im.abs());
                    if mag > peak {
                        peak = mag;
                    }
                    if mag >= 0.95 {
                        clipped += 1;
                    }
                    *sample *= weight;
                }
                measured_samples += N;
                analyzer.fft.process_with_scratch(&mut buffer, &mut scratch);
                for (power, sample) in powers.iter_mut().zip(&buffer) {
                    *power += sample.norm_sqr() / (MEASURE_WINDOWS as f32 * N as f32 * N as f32);
                }
            }

            let clip_pct = if measured_samples > 0 {
                100.0 * clipped as f32 / measured_samples as f32
            } else {
                0.0
            };
            let margin_db = 10.0 * shoulder_ratio(&powers, super::RATE).max(1e-6).log10();
            let candidate = DabGainOptimization {
                rx_channel,
                antenna,
                gain_db: gain,
                margin_db,
                adc_peak: peak,
                adc_clip_pct: clip_pct,
            };

            if clipped == 0 && peak < MAX_CLEAN_PEAK {
                // Prefer higher OFDM shoulder margin; if within 0.4 dB of best, keep lower gain for LNA/PAPR headroom.
                if margin_db >= 1.5
                    && best_signal
                        .as_ref()
                        .is_none_or(|prev| candidate.margin_db > prev.margin_db + 0.4)
                {
                    best_signal = Some(candidate.clone());
                }
                if gain <= DEFAULT_FALLBACK_MAX_GAIN && peak < 0.60 {
                    best_headroom = Some(candidate);
                }
            } else {
                if least_clipped
                    .as_ref()
                    .is_none_or(|prev| candidate.adc_peak < prev.adc_peak)
                {
                    least_clipped = Some(candidate);
                }
                if clipped > 0 || peak >= SATURATION_STOP_PEAK {
                    break;
                }
            }
        }
    }

    let chosen = best_signal
        .or(best_headroom)
        .or(least_clipped)
        .unwrap_or(DabGainOptimization {
            rx_channel: 0,
            antenna: "RX2",
            gain_db: 44.0,
            margin_db: 0.0,
            adc_peak: 0.0,
            adc_clip_pct: 0.0,
        });
    source.set_rx_input(chosen.rx_channel, chosen.antenna)?;
    source.gain(chosen.gain_db, false)?;
    source.configure(freq_khz, super::RATE)?;
    Ok(chosen)
}

fn shoulder_ratio(powers: &[f32; N], rate: u32) -> f32 {
    shoulder_ratio_at(powers, rate, 0.0)
}

fn shoulder_ratio_at(powers: &[f32], rate: u32, offset_hz: f32) -> f32 {
    let n = powers.len();
    let bin = |khz: f32| ((offset_hz + khz * 1000.0) * n as f32 / rate as f32).ceil() as i32;
    let median = |min: f32, max: f32| {
        let mut band: Vec<_> = (bin(min)..bin(max))
            .map(|b| powers[b.rem_euclid(n as i32) as usize])
            .collect();
        if band.is_empty() {
            return 1e-20;
        }
        let mid = band.len() / 2;
        *band.select_nth_unstable_by(mid, f32::total_cmp).1
    };
    // Compare both shoulders with independent nearby noise estimates so
    // a narrow carrier or a one-sided interferer cannot pass.
    let left = median(-735.0, -620.0) / median(-930.0, -810.0).max(1e-20);
    let right = median(620.0, 735.0) / median(810.0, 930.0).max(1e-20);
    left.min(right)
}

pub fn measure() -> Result<()> {
    let (hardware, source) = sdr::open("uhd", None);
    let mut source = source.with_context(|| hardware.warning.unwrap_or_default())?;
    eprintln!("B210: {:?}", hardware.serial);
    let mut output = io::BufWriter::new(io::stdout().lock());
    let analyzer = Analyzer::new();
    writeln!(output, "channel_khz,gain_db,offset_khz,mean_power_dbfs")?;
    for gain in [28.0, 50.0] {
        source.gain(gain, false)?;
        for freq in CHANNELS {
            let powers = analyzer.powers(source.as_mut(), freq, super::RATE, 32, 128)?;
            for index in (0..N).step_by(8) {
                let center = index as f32 + 3.5 - N as f32 / 2.0;
                let offset = center * super::RATE as f32 / (N as f32 * 1000.0);
                let start = (index + N / 2) % N;
                let power = powers[start..start + 8].iter().sum::<f32>() / 8.0;
                writeln!(
                    output,
                    "{freq},{gain},{offset:.3},{:.2}",
                    10.0 * power.max(1e-20).log10()
                )?;
            }
        }
    }
    output.flush()?;
    Ok(())
}

pub fn diagnose() -> Result<()> {
    use super::{decoder, Event, Multiplex, PipeSession, NO_DECODER};
    let (hardware, source) = sdr::open("uhd", None);
    let mut source = source.with_context(|| hardware.warning.unwrap_or_default())?;
    let path = decoder().context(NO_DECODER)?;
    let mut iq = vec![Complex32::default(); 12_000];
    println!(
        "center_khz,offset_khz,gain_db,agc,iq_rate,iq_samples,locked,valid_fibs,snr_db,services"
    );
    let centers = match std::env::args().nth(2) {
        Some(value) => {
            let center = value
                .parse::<u32>()
                .context("Geçersiz DAB+ kanal frekansı")?;
            ensure!(
                CHANNELS.contains(&center),
                "Geçersiz DAB+ Band III kanal frekansı"
            );
            vec![center]
        }
        None => vec![225648, 220352, 227360],
    };
    let mut args = std::env::args().skip(3);
    let selected = args
        .next()
        .map(|id| u32::from_str_radix(&id, 16))
        .transpose()?;
    let seconds = args
        .next()
        .map(|seconds| seconds.parse::<u64>())
        .transpose()?
        .unwrap_or(4);
    let requested_gain = args.next();
    ensure!(seconds > 0, "DAB+ ölçüm süresi sıfır olamaz");
    let defaults = [
        (28.0, true, 0),
        (40.0, false, 0),
        (50.0, false, 0),
        (60.0, false, 0),
        (50.0, false, -12),
        (50.0, false, 12),
    ];
    let single = if let Some(gain) = requested_gain.as_deref() {
        Some(if gain == "agc" {
            (28.0, true, 0)
        } else {
            (gain.parse()?, false, 0)
        })
    } else {
        None
    };
    let settings = single
        .as_ref()
        .map(std::slice::from_ref)
        .unwrap_or(&defaults);
    for center in centers {
        for &(gain, agc, offset) in settings {
            source.gain(gain, agc)?;
            let frequency = center.saturating_add_signed(offset);
            let mut session = PipeSession::open(&path, source.as_mut(), frequency, selected)?;
            let mut mux = Multiplex::default();
            let deadline = Instant::now() + Duration::from_secs(seconds);
            while Instant::now() < deadline {
                session.feed(source.as_mut(), &mut iq)?;
                while let Some(event) = session.event()? {
                    if let Event::Multiplex(current) = event {
                        mux = current;
                    }
                }
            }
            println!(
                "{center},{offset},{gain},{agc},{},{},{},{},{:.2},{}",
                super::RATE,
                mux.iq_samples,
                mux.locked.unwrap_or(false),
                mux.valid_fibs,
                mux.snr.unwrap_or(0.0),
                mux.services.len()
            );
        }
    }
    Ok(())
}

/// Measures DAB+ MOT SlideShow acquisition latency (tune -> lock -> audio ->
/// first MOT fragment -> first complete slide -> carousel period -> service switch)
/// and inspects FIG 0/13 (MOT SlideShow & SPI/EPG) without opening audio output.
pub fn mot_bench() -> Result<()> {
    use super::{decoder, Event, Multiplex, PipeSession, NO_DECODER};
    use crate::media::logo;
    use std::collections::BTreeMap;

    let freq = std::env::args()
        .nth(2)
        .map(|v| v.parse::<u32>())
        .transpose()?
        .unwrap_or(220_352);
    ensure!(
        CHANNELS.contains(&freq),
        "Geçersiz DAB+ Band III kanal frekansı"
    );
    let sid1 = std::env::args()
        .nth(3)
        .map(|id| u32::from_str_radix(&id, 16))
        .transpose()?
        .unwrap_or(0x3209);
    let sid2 = std::env::args()
        .nth(4)
        .map(|id| u32::from_str_radix(&id, 16))
        .transpose()?;
    let seconds = std::env::args()
        .nth(5)
        .map(|v| v.parse::<u64>())
        .transpose()?
        .unwrap_or(45);
    let gain: f32 = std::env::args()
        .nth(6)
        .map(|v| v.parse())
        .transpose()?
        .unwrap_or(50.0);

    let (hardware, source) = sdr::open("uhd", None);
    let mut source = source.with_context(|| hardware.warning.unwrap_or_default())?;
    source.gain(gain, false)?;
    let path = decoder().context(NO_DECODER)?;

    #[derive(Default)]
    struct SvcTiming {
        label: String,
        first_dls_ms: Option<u128>,
        first_mot_frag_ms: Option<u128>,
        first_mot_tid: Option<i32>,
        first_mot_total: Option<usize>,
        slide_times_ms: Vec<u128>,
        slide_sizes: Vec<usize>,
        old_decode_ms: Option<u128>,
        new_decode_ms: Option<u128>,
        old_png_bytes: Option<usize>,
        new_png_bytes: Option<usize>,
    }

    let t0 = Instant::now();
    let mut session = PipeSession::open(&path, source.as_mut(), freq, Some(sid1))?;
    let mut iq = vec![Complex32::default(); 16_384];
    let mut mux = Multiplex::default();
    let mut fic_lock_ms: Option<u128> = None;
    let mut first_audio_ms: Option<u128> = None;
    let mut switched_at: Option<Instant> = None;
    let mut switch_audio_ms: Option<u128> = None;
    let mut switch_first_frag_ms: Option<u128> = None;
    let mut switch_first_slide_ms: Option<u128> = None;
    let mut sid2_cached_before_switch = false;
    let mut timings: BTreeMap<u32, SvcTiming> = BTreeMap::new();
    let switch_after = Duration::from_secs((seconds * 2 / 3).max(15).min(seconds));
    let deadline = t0 + Duration::from_secs(seconds);

    while Instant::now() < deadline {
        if let Some(target2) = sid2 {
            if switched_at.is_none() && t0.elapsed() >= switch_after {
                sid2_cached_before_switch = timings
                    .get(&target2)
                    .is_some_and(|t| !t.slide_times_ms.is_empty());
                if session.select(target2) {
                    switched_at = Some(Instant::now());
                }
            }
        }
        session.feed(source.as_mut(), &mut iq)?;
        while let Some(event) = session.event()? {
            let now_ms = t0.elapsed().as_millis();
            match event {
                Event::Multiplex(current) => {
                    if fic_lock_ms.is_none()
                        && current.valid_fibs > 0
                        && !current.services.is_empty()
                    {
                        fic_lock_ms = Some(now_ms);
                    }
                    for svc in &current.services {
                        let entry = timings.entry(svc.id).or_default();
                        if entry.label.is_empty() {
                            entry.label.clone_from(&svc.label);
                        }
                    }
                    mux = current;
                }
                Event::Audio { pcm, .. } => {
                    if !pcm.is_empty() {
                        if switched_at.is_some() {
                            if switch_audio_ms.is_none() {
                                switch_audio_ms = switched_at.map(|s| s.elapsed().as_millis());
                            }
                        } else if first_audio_ms.is_none() {
                            first_audio_ms = Some(now_ms);
                        }
                    }
                }
                Event::Text { service_id, text } => {
                    if !text.is_empty() {
                        let sid = service_id.unwrap_or(sid1);
                        let entry = timings.entry(sid).or_default();
                        entry.first_dls_ms.get_or_insert(now_ms);
                    }
                }
                Event::MotProgress {
                    service_id,
                    progress,
                } => {
                    let sid = service_id.unwrap_or(sid1);
                    let entry = timings.entry(sid).or_default();
                    if entry.first_mot_frag_ms.is_none() {
                        entry.first_mot_frag_ms = Some(now_ms);
                        entry.first_mot_tid = Some(progress.tid);
                        entry.first_mot_total = Some(progress.total);
                    }
                    if sid2 == Some(sid) && switched_at.is_some() && switch_first_frag_ms.is_none()
                    {
                        switch_first_frag_ms = switched_at.map(|s| s.elapsed().as_millis());
                    }
                }
                Event::Slide { service_id, data } => {
                    let sid = service_id.unwrap_or(sid1);
                    let entry = timings.entry(sid).or_default();
                    entry.slide_times_ms.push(now_ms);
                    entry.slide_sizes.push(data.len());
                    if entry.old_decode_ms.is_none() {
                        let s0 = Instant::now();
                        if let Ok(old) = logo::process(&data) {
                            entry.old_decode_ms = Some(s0.elapsed().as_millis());
                            entry.old_png_bytes = Some(old.full.len());
                        }
                        let s1 = Instant::now();
                        if let Ok(new) = logo::process_dab_slide(&data) {
                            entry.new_decode_ms = Some(s1.elapsed().as_millis());
                            entry.new_png_bytes = Some(new.full.len());
                        }
                    }
                    if sid2 == Some(sid) && switched_at.is_some() && switch_first_slide_ms.is_none()
                    {
                        switch_first_slide_ms = switched_at.map(|s| s.elapsed().as_millis());
                    }
                }
                Event::Fib(_) | Event::Resumed => {}
            }
        }
    }

    let bg_env = std::env::var("MEMRE_DAB_BG_MOT").unwrap_or_else(|_| "1".into());
    let mut service_reports = Vec::new();
    for (sid, t) in &timings {
        let app = session.user_app(*sid);
        let intervals: Vec<u128> = t
            .slide_times_ms
            .windows(2)
            .map(|w| w[1].saturating_sub(w[0]))
            .collect();
        service_reports.push(serde_json::json!({
            "sid": format!("{sid:04X}"),
            "label": t.label,
            "fig0_13_mot": app.has_mot_slideshow,
            "fig0_13_xpad_app_ty": app.xpad_app_ty,
            "first_dls_ms": t.first_dls_ms,
            "first_mot_frag_ms": t.first_mot_frag_ms,
            "first_mot_tid": t.first_mot_tid,
            "first_mot_total_bytes": t.first_mot_total,
            "first_slide_ms": t.slide_times_ms.first().copied(),
            "slide_times_ms": t.slide_times_ms,
            "carousel_intervals_ms": intervals,
            "slide_sizes_bytes": t.slide_sizes,
            "old_decode_ms": t.old_decode_ms,
            "new_decode_ms": t.new_decode_ms,
            "old_png_bytes": t.old_png_bytes,
            "new_png_bytes": t.new_png_bytes,
        }));
    }
    let spi_services: Vec<String> = session
        .spi_services()
        .into_iter()
        .map(|s| format!("{s:08X}"))
        .collect();
    let report = serde_json::json!({
        "freq_khz": freq,
        "ensemble": mux.ensemble,
        "snr_db": mux.snr,
        "gain_db": gain,
        "duration_s": seconds,
        "bg_mot_env": bg_env,
        "bg_services_active": mux.stats.bg_services,
        "sid1": format!("{sid1:04X}"),
        "sid2": sid2.map(|s| format!("{s:04X}")),
        "fic_lock_ms": fic_lock_ms,
        "first_audio_ms": first_audio_ms,
        "switch_audio_ms": switch_audio_ms,
        "sid2_cached_before_switch": sid2_cached_before_switch,
        "switch_first_frag_ms": switch_first_frag_ms,
        "switch_first_slide_ms": switch_first_slide_ms,
        "spi_services_fig0_13": spi_services,
        "services": service_reports,
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_both_ofdm_shoulders_at_fm_and_dab_sample_rates() {
        for rate in [super::super::RATE, sdr::FM_RATE] {
            let mut powers = [1.0; N];
            let width = (768_000.0 * N as f32 / rate as f32) as usize;
            powers[..width].fill(5.0);
            assert!(shoulder_ratio(&powers, rate) < 2.0);
            powers[N - width..].fill(5.0);
            assert!(shoulder_ratio(&powers, rate) >= 2.0);
        }
    }

    #[test]
    fn wideband_dab_spectrum_detects_shifted_ofdm_blocks_across_band_iii() {
        let mut powers = vec![1.0_f32; WIDE_N];
        let hop_center = 231_640_u32;
        let active = 227_360_u32; // 12C (-4.28 MHz from hop center)
        let offset_hz = (active as f32 - hop_center as f32) * 1000.0;
        let lo = ((offset_hz - 768_000.0) * WIDE_N as f32 / WIDE_FM_RATE as f32) as i32;
        let hi = ((offset_hz + 768_000.0) * WIDE_N as f32 / WIDE_FM_RATE as f32) as i32;
        for b in lo..=hi {
            powers[b.rem_euclid(WIDE_N as i32) as usize] = 4.5;
        }
        assert!(shoulder_ratio_at(&powers, WIDE_FM_RATE, offset_hz) >= 4.0);
        // Empty 12B neighbor must not trigger.
        let empty_offset = (225_648_f32 - hop_center as f32) * 1000.0;
        assert!(shoulder_ratio_at(&powers, WIDE_FM_RATE, empty_offset) < 1.2);
    }

    struct DabGainCurveSource {
        gain_db: f32,
        seed: u32,
        ofdm_present: bool,
        phase: usize,
        ofdm_block: Vec<Complex32>,
    }

    impl DabGainCurveSource {
        fn new(ofdm_present: bool) -> Self {
            // Synthesize a broadband OFDM-like signal occupying +/-750 kHz via IFFT.
            let mut freq = vec![Complex32::default(); N];
            let half = (750_000.0 * N as f32 / super::super::RATE as f32) as usize;
            let mut seed = 0x1357_9bdf_u32;
            for k in 1..half {
                for idx in [k, N - k] {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    let ang = (seed as f32 / u32::MAX as f32) * TAU;
                    freq[idx] = Complex32::from_polar(1.0, ang);
                }
            }
            let ifft = FftPlanner::new().plan_fft_inverse(N);
            ifft.process(&mut freq);
            let peak = freq
                .iter()
                .map(|c| c.re.abs().max(c.im.abs()))
                .fold(0.0_f32, f32::max)
                .max(1e-6);
            for s in &mut freq {
                *s /= peak;
            }
            Self {
                gain_db: 40.0,
                seed: 0x2468_ace1,
                ofdm_present,
                phase: 0,
                ofdm_block: freq,
            }
        }
    }

    impl sdr::SdrSource for DabGainCurveSource {
        fn configure(&mut self, _freq_khz: u32, rate: u32) -> Result<u32> {
            Ok(rate)
        }
        fn gain(&mut self, db: f32, _agc: bool) -> Result<()> {
            self.gain_db = db;
            Ok(())
        }
        fn read(&mut self, samples: &mut [Complex32]) -> Result<usize> {
            // Clips cleanly above ~56 dB; ADC quantization floor dominates at low gain.
            let scale = 10.0_f32.powf((self.gain_db - 56.0) / 20.0);
            for sample in samples.iter_mut() {
                self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let n_re = (self.seed as i32 as f32) / (i32::MAX as f32);
                self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let n_im = (self.seed as i32 as f32) / (i32::MAX as f32);
                let rf_noise = Complex32::new(n_re, n_im) * 0.08 * scale;
                let adc_noise = Complex32::new(n_im, -n_re) * 0.015;
                let ofdm = if self.ofdm_present {
                    self.ofdm_block[self.phase % N] * 0.90 * scale
                } else {
                    Complex32::default()
                };
                self.phase = self.phase.wrapping_add(1);
                let sum = ofdm + rf_noise + adc_noise;
                *sample = Complex32::new(sum.re.clamp(-1.0, 1.0), sum.im.clamp(-1.0, 1.0));
            }
            Ok(samples.len())
        }
    }

    #[test]
    fn dab_gain_optimizer_maximizes_ofdm_shoulder_without_clipping() {
        let mut source = DabGainCurveSource::new(true);
        let opt = optimize_dab_gain(&mut source, 220352).unwrap();
        assert!(
            opt.gain_db >= 38.0 && opt.gain_db <= 50.0,
            "expected clean high-margin gain in 38..=50 dB, got {:?}",
            opt
        );
        assert!(opt.margin_db > 5.0, "expected strong OFDM margin, got {:?}", opt);
        assert!(opt.adc_peak < 0.85 && opt.adc_clip_pct == 0.0);
        assert_eq!(source.gain_db, opt.gain_db);
    }

    #[test]
    fn dab_gain_optimizer_falls_back_cleanly_on_absent_signal() {
        let mut source = DabGainCurveSource::new(false);
        let opt = optimize_dab_gain(&mut source, 225648).unwrap();
        assert!(opt.gain_db >= 38.0 && opt.gain_db <= 46.0, "got {:?}", opt);
        assert_eq!(opt.adc_clip_pct, 0.0);
    }

    struct DualPortSource {
        active_ch: usize,
        active_ant: String,
        inner_ch1: DabGainCurveSource,
        inner_ch0: DabGainCurveSource,
    }

    impl sdr::SdrSource for DualPortSource {
        fn rx_channels(&self) -> usize {
            2
        }
        fn set_rx_input(&mut self, channel: usize, antenna: &str) -> Result<()> {
            self.active_ch = channel;
            self.active_ant = antenna.into();
            Ok(())
        }
        fn configure(&mut self, freq_khz: u32, rate: u32) -> Result<u32> {
            if self.active_ch == 1 {
                self.inner_ch1.configure(freq_khz, rate)
            } else {
                self.inner_ch0.configure(freq_khz, rate)
            }
        }
        fn gain(&mut self, db: f32, agc: bool) -> Result<()> {
            self.inner_ch0.gain(db, agc)?;
            self.inner_ch1.gain(db, agc)
        }
        fn read(&mut self, samples: &mut [Complex32]) -> Result<usize> {
            if self.active_ch == 1 && self.active_ant == "TX/RX" {
                self.inner_ch1.read(samples)
            } else {
                self.inner_ch0.read(samples)
            }
        }
    }

    #[test]
    fn dab_gain_optimizer_selects_stronger_rx_port_on_dual_channel_b210() {
        let mut source = DualPortSource {
            active_ch: 0,
            active_ant: "RX2".into(),
            inner_ch0: DabGainCurveSource::new(false),
            inner_ch1: DabGainCurveSource::new(true),
        };
        let opt = optimize_dab_gain(&mut source, 227360).unwrap();
        assert_eq!(opt.rx_channel, 1);
        assert_eq!(opt.antenna, "TX/RX");
        assert!(opt.margin_db > 5.0);
        assert_eq!(source.active_ch, 1);
        assert_eq!(source.active_ant, "TX/RX");
    }
}
