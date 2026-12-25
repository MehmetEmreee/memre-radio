use super::{wideband::{protect_scan_gain, ParallelFmScanner}, Fm};
use crate::{
    rds::RdsState,
    sdr::{SdrSource, SCAN_RATE, WIDE_FM_CENTER_KHZ, WIDE_FM_LO_OFFSET_HZ, WIDE_FM_RATE},
};
use anyhow::{ensure, Result};
use rustfft::{num_complex::Complex32, FftPlanner};
use std::{
    collections::BTreeMap,
    f32::consts::TAU,
    time::{Duration, Instant},
};

pub struct Finding {
    pub freq_khz: u32,
    pub signal_db: f32,
    pub stereo: bool,
    pub rds: Option<RdsState>,
}

pub struct Progress {
    pub phase: &'static str,
    pub percent: f32,
    pub frequency: u32,
    pub finding: Option<Finding>,
}

/// `auto_gain` is the gain in use when it may be lowered against ADC overload.
pub fn run(
    source: &mut dyn SdrSource,
    auto_gain: Option<f32>,
    threshold: f32,
    peek: bool,
    deemphasis: u32,
    cancelled: impl Fn() -> bool,
    mut progress: impl FnMut(Progress) -> Result<()>,
) -> Result<()> {
    if source.supports_wideband() {
        return run_wideband(source, auto_gain, threshold, peek, cancelled, progress);
    }
    const N: usize = 4096;
    let fft = FftPlanner::new().plan_fft_forward(N);
    let hann: Vec<_> = (0..N)
        .map(|i| 0.5 - 0.5 * (TAU * i as f32 / (N - 1) as f32).cos())
        .collect();
    let mut channels: BTreeMap<u32, f32> = BTreeMap::new();
    for (step, center) in [90000, 95100, 100300, 105500].into_iter().enumerate() {
        if cancelled() {
            return Ok(());
        }
        progress(Progress {
            phase: "spectrum",
            percent: step as f32 * 15.0,
            frequency: center,
            finding: None,
        })?;
        let rate = source.configure(center, SCAN_RATE)?;
        ensure!(rate >= 6_000_000, "FM taraması için en az 6 MSPS gerekli");
        let mut powers = vec![0.0; N];
        let mut buffer = vec![Complex32::default(); N];
        let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
        let discard = if source.realtime() { 32 } else { 1 };
        for window in 0..discard + 96 {
            let deadline = Instant::now() + Duration::from_millis(350);
            let mut offset = 0;
            while offset < N {
                if cancelled() {
                    return Ok(());
                }
                offset += source.read(&mut buffer[offset..])?;
                ensure!(
                    Instant::now() < deadline,
                    "Tarama sırasında IQ örneği alınamadı"
                );
            }
            if window < discard {
                continue;
            }
            for (sample, weight) in buffer.iter_mut().zip(&hann) {
                *sample *= weight;
            }
            fft.process_with_scratch(&mut buffer, &mut scratch);
            for (power, sample) in powers.iter_mut().zip(&buffer) {
                *power += sample.norm_sqr();
            }
        }
        let mut local = Vec::new();
        let hz_per_bin = rate as f32 / N as f32;
        for freq in (87500..=108000).step_by(100) {
            let offset_hz = (freq as f32 - center as f32) * 1000.0;
            if offset_hz.abs() > rate as f32 * 0.46 - 47_000.0 {
                continue;
            }
            let center_bin = (offset_hz / hz_per_bin).round() as i32;
            let radius = (47_000.0 / hz_per_bin) as i32;
            let mut sum = 0.0;
            let mut count = 0;
            for bin in (center_bin - radius)..=(center_bin + radius) {
                if bin.abs() <= 1 {
                    continue; // UHD DC spur and its Hann window skirts.
                }
                sum += powers[bin.rem_euclid(N as i32) as usize];
                count += 1;
            }
            let power = sum / count as f32;
            local.push((freq as u32, power));
        }
        let mut noise: Vec<_> = local.iter().map(|&(_, power)| power).collect();
        noise.sort_by(f32::total_cmp);
        let floor = noise[noise.len() / 2].max(1e-16);
        for (freq, power) in local {
            let snr = 10.0 * (power.max(1e-16) / floor).log10();
            channels
                .entry(freq)
                .and_modify(|p| *p = p.max(snr))
                .or_insert(snr);
        }
    }
    // Compare immediate grid neighbours. A 100 kHz valley can separate two
    // real carriers 200 kHz apart; comparing those carriers suppresses one.
    let peaks: Vec<_> = channels
        .iter()
        .filter(|&(&frequency, &db)| {
            channels
                .get(&(frequency - 100))
                .is_none_or(|&left| left < db)
                && channels
                    .get(&(frequency + 100))
                    .is_none_or(|&right| right <= db)
        })
        .map(|(&frequency, &db)| (frequency, db))
        .collect();
    let best_odd = peaks
        .iter()
        .filter(|(freq, _)| freq % 200 != 0)
        .max_by(|left, right| left.1.total_cmp(&right.1));
    tracing::info!(threshold_db = threshold, strongest_odd_peak = ?best_odd, "FM tarama ızgarası");
    let peaks: Vec<_> = peaks
        .into_iter()
        .filter(|&(_, db)| db >= threshold)
        .collect();
    let mut iq = vec![Complex32::default(); 12_000];
    for (index, &(frequency, db)) in peaks.iter().enumerate() {
        if cancelled() {
            return Ok(());
        }
        let percent = 60.0 + 40.0 * index as f32 / peaks.len() as f32;
        let mut finding = Finding {
            freq_khz: frequency,
            signal_db: db,
            stereo: false,
            rds: None,
        };
        let phase = if peek { "rds_peek" } else { "spectrum" };
        if peek {
            progress(Progress {
                phase,
                percent,
                frequency,
                finding: None,
            })?;
            let rate = source.configure(frequency, source.fm_rate())?;
            let deadline = Instant::now() + Duration::from_millis(2150);
            let mut fm = Fm::new(frequency, deemphasis, rate);
            let mut samples = 0;
            while samples < rate as usize * 22 / 10
                && (!source.realtime() || Instant::now() < deadline)
            {
                if cancelled() {
                    return Ok(());
                }
                let count = source.read(&mut iq)?;
                ensure!(
                    count > 0 || source.realtime(),
                    "RDS taraması sırasında IQ örneği alınamadı"
                );
                samples += count;
                fm.process(&iq[..count], |_| {});
                if fm.rds().pi.is_some() && fm.rds().ps.is_some() {
                    break;
                }
            }
            finding.stereo = fm.metrics(0.0, None, 0, 0).stereo;
            finding.rds = Some(fm.rds().clone());
        }
        if cancelled() {
            return Ok(());
        }
        progress(Progress {
            phase,
            percent,
            frequency,
            finding: Some(finding),
        })?;
    }
    Ok(())
}

fn run_wideband(
    source: &mut dyn SdrSource,
    auto_gain: Option<f32>,
    threshold: f32,
    peek: bool,
    cancelled: impl Fn() -> bool,
    mut progress: impl FnMut(Progress) -> Result<()>,
) -> Result<()> {
    progress(Progress {
        phase: "spectrum",
        percent: 0.0,
        frequency: WIDE_FM_CENTER_KHZ,
        finding: None,
    })?;
    let rate = source.configure_with_offset(
        WIDE_FM_CENTER_KHZ,
        WIDE_FM_RATE,
        WIDE_FM_LO_OFFSET_HZ,
    )?;
    ensure!(
        rate == WIDE_FM_RATE,
        "Geniş bant FM taraması için 25,6 MSPS gerekli"
    );
    if let Some(gain) = auto_gain {
        protect_scan_gain(source, gain)?;
    }
    let realtime = source.realtime();
    let discard = if realtime { 8 } else { 1 };
    let mut scanner = ParallelFmScanner::new(threshold, peek, realtime, discard);
    let mut buf = vec![Complex32::default(); 65_536];
    let mut empty_since: Option<Instant> = None;
    while !scanner.is_done() {
        if cancelled() {
            return Ok(());
        }
        let count = source.read(&mut buf)?;
        if count == 0 {
            let since = *empty_since.get_or_insert_with(Instant::now);
            ensure!(
                since.elapsed() < Duration::from_millis(500),
                "Geniş bant tarama sırasında IQ örneği alınamadı"
            );
            continue;
        }
        empty_since = None;
        scanner.push(&buf[..count], &mut progress)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdr::MockRfSource;

    struct AdjacentCarriers {
        center: f64,
        sample: usize,
        noise: u32,
    }

    impl SdrSource for AdjacentCarriers {
        fn configure(&mut self, freq_khz: u32, rate: u32) -> Result<u32> {
            self.center = f64::from(freq_khz) * 1000.0;
            self.sample = 0;
            Ok(rate)
        }

        fn read(&mut self, buffer: &mut [Complex32]) -> Result<usize> {
            for value in &mut *buffer {
                self.noise = self
                    .noise
                    .wrapping_mul(1_664_525)
                    .wrapping_add(1_013_904_223);
                let noise = (self.noise as f32 / u32::MAX as f32 - 0.5) * 0.04;
                *value = Complex32::new(noise, 0.0);
                for (hz, amplitude) in [(89_100_000.0, 0.1), (89_300_000.0, 0.17)] {
                    let offset = hz - self.center;
                    if offset.abs() < f64::from(SCAN_RATE) / 2.0 {
                        let phase = std::f64::consts::TAU * offset * self.sample as f64
                            / f64::from(SCAN_RATE);
                        *value += Complex32::from_polar(amplitude, phase as f32);
                    }
                }
                self.sample += 1;
            }
            Ok(buffer.len())
        }
    }

    #[test]
    fn scan_keeps_both_adjacent_odd_grid_carriers() {
        let mut source = AdjacentCarriers {
            center: 0.0,
            sample: 0,
            noise: 1,
        };
        let mut peaks = Vec::new();
        run(
            &mut source,
            None,
            10.0,
            false,
            50,
            || false,
            |progress| {
                if let Some(finding) = progress.finding {
                    peaks.push(finding.freq_khz);
                }
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(peaks, [89100, 89300]);
    }

    #[test]
    fn mock_spectrum_finds_six_stations_and_peeks_rds() {
        let mut stations = Vec::new();
        run(
            &mut MockRfSource::new(),
            None,
            10.0,
            true,
            50,
            || false,
            |progress| {
                if let Some(finding) = progress.finding {
                    let rds = finding.rds.unwrap();
                    if finding.freq_khz == 98800 {
                        assert_eq!(rds.pty, Some(12));
                        assert_eq!(rds.pty_label, Some("Hafif Müzik"));
                    }
                    stations.push((finding.freq_khz, rds.ps));
                }
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            stations,
            [
                (88400, "TRT FM  "),
                (92000, "KRAL FM "),
                (95600, "TRTRAD1 "),
                (98800, "SLOWTURK"),
                (101200, "SEMERKND"),
                (106000, "PAL FM  ")
            ]
            .map(|(freq, name)| (freq, Some(name.into())))
        );
    }
}
