//! Recorded IQ played back in real time as if it came from a B210 (`--features replay`).
//!
//! `MEMRE_IQ_DIR` holds 2.048 MS/s recordings named `<kHz>.cf32`. Used to measure and test
//! station changes without the device. Retuning is instantaneous, so B210 time is not included.

use super::{RxStats, SdrSource};
use anyhow::{ensure, Context, Result};
use rustfft::num_complex::Complex32;
use std::{
    fs::File,
    os::unix::fs::FileExt,
    path::PathBuf,
    time::{Duration, Instant},
};

const RATE: u32 = crate::dab::RATE;
/// DAB mode I transmission frame (96 ms). Looping on a multiple keeps the frame lock.
const FRAME: u64 = 196_608;

pub struct ReplaySource {
    dir: PathBuf,
    recording: Option<(u32, File, u64)>,
    position: u64,
    started: Instant,
    delivered: u64,
    bytes: Vec<u8>,
}

impl ReplaySource {
    pub fn open(dir: PathBuf) -> Result<Self> {
        ensure!(dir.is_dir(), "MEMRE_IQ_DIR klasörü bulunamadı");
        Ok(Self {
            dir,
            recording: None,
            position: 0,
            started: Instant::now(),
            delivered: 0,
            bytes: Vec::new(),
        })
    }
}

impl SdrSource for ReplaySource {
    fn fm_rate(&self) -> u32 {
        RATE
    }

    fn configure(&mut self, freq_khz: u32, rate: u32) -> Result<u32> {
        ensure!(rate == RATE, "Kayıtlar 2,048 MS/s");
        if self.recording.as_ref().is_none_or(|r| r.0 != freq_khz) {
            let file = File::open(self.dir.join(format!("{freq_khz}.cf32")))
                .with_context(|| format!("{freq_khz} kHz için kayıt yok"))?;
            let samples = file.metadata()?.len() / 8 / FRAME * FRAME;
            ensure!(samples > 0, "Kayıt 96 ms'den kısa");
            self.recording = Some((freq_khz, file, samples));
            // Enter at an arbitrary point, like a live transmission, but far from the loop
            // point, which garbles about 400 ms of DAB+.
            self.position = rand::random::<u64>() % (samples / 8).max(FRAME);
            self.started = Instant::now();
            self.delivered = 0;
        }
        Ok(rate)
    }

    fn read(&mut self, samples: &mut [Complex32]) -> Result<usize> {
        let (_, file, length) = self.recording.as_ref().context("Frekans seçilmedi")?;
        let count = samples.len().min((length - self.position) as usize);
        self.bytes.resize(count * 8, 0);
        file.read_exact_at(&mut self.bytes, self.position * 8)?;
        for (sample, pair) in samples.iter_mut().zip(self.bytes.chunks_exact(8)) {
            let part = |i: usize| f32::from_le_bytes(pair[i..i + 4].try_into().expect("f32"));
            *sample = Complex32::new(part(0), part(4));
        }
        self.position = (self.position + count as u64) % length;
        self.delivered += count as u64;
        let due = Duration::from_secs_f64(self.delivered as f64 / f64::from(RATE));
        if let Some(wait) = due.checked_sub(self.started.elapsed()) {
            std::thread::sleep(wait);
        }
        Ok(count)
    }

    fn rx_stats(&self) -> RxStats {
        RxStats::default()
    }

    fn realtime(&self) -> bool {
        true
    }
}
