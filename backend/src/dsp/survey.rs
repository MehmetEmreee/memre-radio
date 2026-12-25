//! Device checks for the FM scan, run by `tools/olcum/fm_tarama_olc.sh`.
//!
//! `--fm-olc <klasör> [iq_saniye]` tunes every 100 kHz step in the live narrowband mode and writes
//! `gercek.json`, a list of what is really listenable that does not use the scanner.
//! `--fm-tara-dosya <genis.cs16>` runs the scanner on a recorded wideband capture.

use super::{
    fm_quality::{QualityMeter, Verdict},
    kaiser_lowpass_taps,
    scan::{run, Finding},
    Fm,
};
use crate::sdr::{
    self, SdrSource, FM_LO_OFFSET_HZ, WIDE_FM_CENTER_KHZ, WIDE_FM_LO_OFFSET_HZ, WIDE_FM_RATE,
};
use anyhow::{ensure, Context, Result};
use rustfft::num_complex::Complex32;
use serde_json::json;
use std::{
    fs::File,
    io::{BufReader, BufWriter, Read, Write},
    path::Path,
};

const GAIN_DB: f32 = 40.0;
const MEASURE_SECONDS: f32 = 0.12;
/// 5 s of 25.6 MS/s sc16 is 512 MB.
const MAX_IQ_SECONDS: f32 = 5.0;

pub fn measure() -> Result<()> {
    let mut args = std::env::args().skip(2);
    let dir = args.next().context("Çıktı klasörü gerekli")?;
    let seconds: f32 = args.next().map_or(Ok(0.0), |s| s.parse())?;
    ensure!((0.0..=MAX_IQ_SECONDS).contains(&seconds), "IQ kaydı en çok 5 sn olabilir");
    let dir = Path::new(&dir);
    std::fs::create_dir_all(dir)?;
    let mode = std::env::var("MEMRE_SOURCE").unwrap_or_else(|_| "uhd".into());
    let (hardware, source) = sdr::open(&mode, None);
    let mut source = source.with_context(|| hardware.warning.unwrap_or_default())?;
    let source = source.as_mut();
    source.set_rx_input(0, "RX2")?;
    let mut rows = Vec::new();
    for freq in (87_500..=108_000).step_by(100) {
        rows.push(measure_channel(source, freq)?);
    }
    serde_json::to_writer(File::create(dir.join("gercek.json"))?, &rows)?;
    if seconds > 0.0 {
        record(source, &dir.join("genis.cs16"), seconds)?;
    }
    source.idle()
}

fn measure_channel(source: &mut dyn SdrSource, freq: u32) -> Result<serde_json::Value> {
    let mut gain = GAIN_DB;
    source.gain(gain, false)?;
    let rate = source.configure_with_offset(freq, source.fm_rate(), FM_LO_OFFSET_HZ)?;
    let mut iq = vec![Complex32::default(); 16_384];
    // The same overload rule as listening: step down until the ADC is clean.
    loop {
        let count = source.read(&mut iq)?;
        let clipped = iq[..count]
            .iter()
            .any(|s| s.re.abs().max(s.im.abs()) >= 0.95);
        if !clipped || gain < 16.0 {
            break;
        }
        gain -= 6.0;
        source.gain(gain, false)?;
        source.read(&mut iq)?;
    }
    let decimation = (rate / 256_000).max(1) as usize;
    let mut fm = Fm::new(freq, 50, rate);
    let mut meter = QualityMeter::new(rate as f32 / decimation as f32);
    // Same width and sharpness as the live channel filter.
    let taps = kaiser_lowpass_taps(201, 90_000.0, rate as f32, 8.0, 0.0);
    let mut history: Vec<Complex32> = Vec::new();
    let mut samples = 0;
    while samples < (rate as f32 * MEASURE_SECONDS) as usize {
        let count = source.read(&mut iq)?;
        samples += count;
        fm.process(&iq[..count], |_| {});
        history.extend_from_slice(&iq[..count]);
        let mut start = 0;
        while start + taps.len() <= history.len() {
            meter.push(history[start..].iter().zip(&taps).map(|(z, t)| z * t).sum());
            start += decimation;
        }
        history.drain(..start);
    }
    let quality = meter.quality();
    let metrics = fm.metrics(gain, None, 0, 0);
    let state = match quality.verdict() {
        Verdict::Clean if metrics.snr_db >= 10.0 => "net",
        Verdict::Clean | Verdict::Marginal => "sinirda",
        _ => "yok",
    };
    Ok(json!({
        "freq_khz": freq,
        "durum": state,
        "snr_db": metrics.snr_db,
        "pilot": metrics.pilot_locked,
        "pilot_db": quality.pilot_db,
        "gurultu_db": quality.noise_db,
        "kayma_khz": quality.offset_khz,
        "kazanc_db": gain,
        "adc_tepe": metrics.adc_peak,
    }))
}

fn record(source: &mut dyn SdrSource, path: &Path, seconds: f32) -> Result<()> {
    source.gain(GAIN_DB, false)?;
    source.configure_with_offset(WIDE_FM_CENTER_KHZ, WIDE_FM_RATE, WIDE_FM_LO_OFFSET_HZ)?;
    let mut buf = vec![Complex32::default(); 65_536];
    for _ in 0..16 {
        source.read(&mut buf)?;
    }
    // Kept in memory while recording so the disk cannot cause gaps.
    let total = (WIDE_FM_RATE as f32 * seconds) as usize;
    let mut raw: Vec<[i16; 2]> = Vec::with_capacity(total + buf.len());
    while raw.len() < total {
        let count = source.read(&mut buf)?;
        raw.extend(buf[..count].iter().map(|s| [s.re, s.im].map(|v| (v * 32_767.0) as i16)));
    }
    let mut file = BufWriter::new(File::create(path)?);
    for [re, im] in raw {
        file.write_all(&re.to_le_bytes())?;
        file.write_all(&im.to_le_bytes())?;
    }
    file.flush()?;
    println!("Ham IQ: {} · {:?}", path.display(), source.rx_stats().overflows);
    Ok(())
}

struct WideFile(BufReader<File>, String);

impl SdrSource for WideFile {
    fn supports_wideband(&self) -> bool {
        true
    }

    fn configure(&mut self, _freq_khz: u32, rate: u32) -> Result<u32> {
        self.0 = BufReader::new(File::open(&self.1)?);
        Ok(rate)
    }

    fn read(&mut self, samples: &mut [Complex32]) -> Result<usize> {
        let mut bytes = vec![0; samples.len() * 4];
        if self.0.read_exact(&mut bytes).is_err() {
            self.configure(0, 0)?; // loop
            self.0.read_exact(&mut bytes).context("Kayıt çok kısa")?;
        }
        for (sample, b) in samples.iter_mut().zip(bytes.chunks_exact(4)) {
            let part = |i| f32::from(i16::from_le_bytes([b[i], b[i + 1]])) / 32_768.0;
            *sample = Complex32::new(part(0), part(2));
        }
        Ok(samples.len())
    }
}

pub fn scan_file() -> Result<()> {
    let path = std::env::args().nth(2).context("Kayıt dosyası gerekli")?;
    let mut source = WideFile(BufReader::new(File::open(&path)?), path);
    run(&mut source, None, 10.0, true, 50, || false, |progress| {
        if let Some(Finding { freq_khz, signal_db, stereo, rds }) = progress.finding {
            let ps = rds.as_ref().and_then(|r| r.ps.clone());
            let pi = rds.and_then(|r| r.pi);
            println!("{freq_khz} {signal_db:.1} dB stereo={stereo} pi={pi:?} ps={ps:?}");
        }
        Ok(())
    })
}
