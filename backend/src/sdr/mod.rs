mod mock;
#[cfg(feature = "replay")]
mod replay;
mod uhd;

use anyhow::{bail, ensure, Context, Result};
pub(crate) use mock::seed_fm;
pub use mock::MockRfSource;
use rustfft::num_complex::Complex32;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek},
    path::Path,
};

pub const FM_RATE: u32 = 2_400_000;
pub const FM_LO_OFFSET_HZ: f64 = 300_000.0;
// 8.192 MSPS divides 32.768 MHz evenly (4:1, halfband enabled) so legacy narrowband
// FM scans never switch the B210 master clock away from the live 2.048 MSPS clock.
pub const SCAN_RATE: u32 = 8_192_000;
/// Full FM broadcast band (87.5–108.0 MHz = 20.5 MHz) single-capture wideband stream.
/// 25.6 MS/s = 256 × 100 kHz (exact radix-2 polyphase channelizer on the 100 kHz FM grid).
pub const WIDE_FM_RATE: u32 = 25_600_000;
/// Baseband center at 97.8 MHz with -50 kHz LO offset places the AD9361 DC spur
/// at 97.75 MHz (clean guard valley between 97.7 and 97.8 MHz) while every 100 kHz
/// FM channel lands on an exact integer channelizer bin.
pub const WIDE_FM_CENTER_KHZ: u32 = 97_800;
pub const WIDE_FM_LO_OFFSET_HZ: f64 = -50_000.0;
pub const WIDE_FM_DECIM: usize = 16;
pub const DEFAULT_IMAGES: &str = "/opt/homebrew/share/uhd/images";
const HASH: &str = "8e2acce1f987d8452d845705c9c27879171724a99b87c640d0e1473e256fe69a";

#[derive(Clone, Copy, Default)]
pub struct RxStats {
    pub overflows: u64,
    pub lost_samples: u64,
}

pub trait SdrSource: Send {
    fn fm_rate(&self) -> u32 {
        FM_RATE
    }
    fn supports_wideband(&self) -> bool {
        false
    }
    fn rx_channels(&self) -> usize {
        1
    }
    fn set_dual_rx(&mut self, _dual: bool) -> Result<()> {
        Ok(())
    }
    fn set_rx_input(&mut self, _channel: usize, _antenna: &str) -> Result<()> {
        Ok(())
    }
    fn configure(&mut self, freq_khz: u32, rate: u32) -> Result<u32>;
    fn configure_with_offset(
        &mut self,
        freq_khz: u32,
        rate: u32,
        _lo_offset_hz: f64,
    ) -> Result<u32> {
        self.configure(freq_khz, rate)
    }
    fn gain(&mut self, _db: f32, _agc: bool) -> Result<()> {
        Ok(())
    }
    fn actual_gain(&self) -> Option<f32> {
        None
    }
    fn read(&mut self, samples: &mut [Complex32]) -> Result<usize>;
    fn read_dual(
        &mut self,
        primary: &mut [Complex32],
        _secondary: &mut [Complex32],
    ) -> Result<(usize, bool)> {
        Ok((self.read(primary)?, false))
    }
    fn rx_stats(&self) -> RxStats {
        RxStats::default()
    }
    fn realtime(&self) -> bool {
        false
    }
    fn idle(&mut self) -> Result<()> {
        Ok(())
    }
}

#[derive(Clone, Serialize)]
pub struct HardwareStatus {
    pub state: &'static str,
    pub source_mode: String,
    pub device_name: Option<String>,
    pub serial: Option<String>,
    pub fpga_ok: bool,
    pub fpga_message: Option<String>,
    pub warning: Option<String>,
}

fn check_fpga() -> Result<()> {
    let images = std::env::var_os("UHD_IMAGES_DIR")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_IMAGES.into());
    let mut file = File::open(Path::new(&images).join("usrp_b210_fpga.bin"))
        .context("B210 FPGA dosyası açılamadı")?;
    ensure!(
        file.metadata()?.len() == 3_825_788,
        "B210 FPGA dosyasının boyutu yanlış"
    );
    let mut hash = Sha256::new();
    std::io::copy(&mut file, &mut hash)?;
    ensure!(
        hex::encode(hash.finalize()) == HASH,
        "B210 FPGA SHA-256 özeti yanlış"
    );
    Ok(())
}

fn conflicting_process() -> bool {
    std::process::Command::new("pgrep")
        .args(["-ilx", "Gqrx|SDRangel"])
        .output()
        .is_ok_and(|result| result.status.success())
}

pub fn open(mode: &str, iq: Option<&Path>) -> (HardwareStatus, Option<Box<dyn SdrSource>>) {
    let fpga = check_fpga();
    let mut status = HardwareStatus {
        state: "disconnected",
        source_mode: mode.into(),
        device_name: None,
        serial: None,
        fpga_ok: fpga.is_ok(),
        fpga_message: Some(match &fpga {
            Ok(()) => "B210 FPGA boyutu ve SHA-256 özeti doğrulandı".into(),
            Err(error) => format!("{error}. scripts/check-uhd.sh ile kontrol edin."),
        }),
        warning: None,
    };
    let source: Option<Box<dyn SdrSource>> = match mode {
        "mock" => {
            status.state = "mock";
            Some(Box::new(MockRfSource::new()))
        }
        "iq_file" => match iq
            .context("MEMRE_IQ_FILE tanımlı değil")
            .and_then(IqFileSource::open)
        {
            Ok(source) => {
                status.state = "connected";
                status.device_name = Some("IQ dosyası".into());
                Some(Box::new(source))
            }
            Err(error) => {
                status.state = "error";
                status.warning = Some(format!("{error:#}"));
                None
            }
        },
        #[cfg(feature = "replay")]
        "replay" => {
            let dir = std::env::var_os("MEMRE_IQ_DIR").unwrap_or_default();
            match replay::ReplaySource::open(dir.into()) {
                Ok(source) => {
                    status.state = "connected";
                    status.device_name = Some("IQ kaydı".into());
                    Some(Box::new(source))
                }
                Err(error) => {
                    status.state = "error";
                    status.warning = Some(format!("{error:#}"));
                    None
                }
            }
        }
        _ if conflicting_process() => {
            status.state = "busy";
            status.warning = Some("Gqrx veya SDRangel açık. B210'u kullanmak için uygulamayı kapatıp yeniden bağlanın.".into());
            None
        }
        _ => match fpga.and_then(|_| crate::rt::with_live_helpers(uhd::UhdB200Source::open)) {
            Ok((source, name, serial)) => {
                status.state = "connected";
                status.device_name = name;
                status.serial = serial;
                Some(Box::new(source))
            }
            Err(error) => {
                let reason = format!("{error:#}");
                let lower = reason.to_lowercase();
                if conflicting_process()
                    || lower.contains("busy")
                    || lower.contains("claim")
                    || lower.contains("in use")
                    || lower.contains("access denied")
                {
                    status.state = "busy";
                    status.warning = Some(format!("B210 USB bağlantısı meşgul: {reason}"));
                    None
                } else if mode == "auto" {
                    status.state = "mock";
                    status.warning = Some(format!("B210 açılamadı, simülasyon etkin: {reason}"));
                    Some(Box::new(MockRfSource::new()))
                } else {
                    status.state = if !status.fpga_ok {
                        "error"
                    } else {
                        "disconnected"
                    };
                    status.warning = Some(format!("B210 açılamadı: {reason}"));
                    None
                }
            }
        },
    };
    (status, source)
}

struct IqFileSource {
    reader: std::io::BufReader<File>,
    cs16: bool,
    buffer: Vec<u8>,
}

impl IqFileSource {
    fn open(path: &Path) -> Result<Self> {
        let cs16 = match path.extension().and_then(|e| e.to_str()) {
            Some("cs16") => true,
            Some("cf32") => false,
            _ => bail!("IQ dosyası .cf32 veya .cs16 olmalı"),
        };
        let file = File::open(path).context("IQ dosyası açılamadı")?;
        let len = file.metadata()?.len();
        ensure!(
            len > 0 && len % if cs16 { 4 } else { 8 } == 0,
            "IQ dosyası boş veya eksik örnek içeriyor"
        );
        Ok(Self {
            reader: std::io::BufReader::new(file),
            cs16,
            buffer: Vec::new(),
        })
    }
}

impl SdrSource for IqFileSource {
    fn configure(&mut self, _freq: u32, rate: u32) -> Result<u32> {
        ensure!(
            rate == FM_RATE,
            "IQ dosyası sabit merkez frekansta 2.4 MSPS olarak oynatılır"
        );
        self.reader.rewind()?;
        Ok(rate)
    }

    fn read(&mut self, samples: &mut [Complex32]) -> Result<usize> {
        let width = if self.cs16 { 4 } else { 8 };
        self.buffer.resize(samples.len() * width, 0);
        let mut used = 0;
        while used < self.buffer.len() {
            let mut n = self.reader.read(&mut self.buffer[used..])?;
            if n == 0 {
                ensure!(used % width == 0, "IQ dosyası eksik örnek içeriyor");
                self.reader.rewind()?;
                n = self.reader.read(&mut self.buffer[used..])?;
                ensure!(n != 0, "IQ dosyası artık boş");
            }
            used += n;
        }
        for (sample, bytes) in samples.iter_mut().zip(self.buffer.chunks_exact(width)) {
            let part = |i| {
                if self.cs16 {
                    i16::from_le_bytes(bytes[i..i + 2].try_into().unwrap()) as f32 / 32768.0
                } else {
                    let value = f32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
                    if value.is_finite() {
                        value.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    }
                }
            };
            *sample = Complex32::new(part(0), part(width / 2));
        }
        Ok(samples.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iq_files_decode_and_wrap_both_formats() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
        let id = hex::encode(rand::random::<[u8; 8]>());
        for (extension, data) in [
            (
                "cs16",
                [16384_i16, -8192, -32768, 0]
                    .iter()
                    .flat_map(|sample| sample.to_le_bytes())
                    .collect::<Vec<_>>(),
            ),
            (
                "cf32",
                [0.5_f32, -0.25, -1.0, 0.0]
                    .iter()
                    .flat_map(|sample| sample.to_le_bytes())
                    .collect(),
            ),
        ] {
            let path = dir.join(format!("iq-test-{id}.{extension}"));
            std::fs::write(&path, data).unwrap();
            let mut source = IqFileSource::open(&path).unwrap();
            std::fs::remove_file(path).unwrap();
            assert_eq!(source.configure(88400, FM_RATE).unwrap(), FM_RATE);
            let mut output = [Complex32::default(); 3];
            assert_eq!(source.read(&mut output).unwrap(), 3);
            assert_eq!(
                output,
                [
                    Complex32::new(0.5, -0.25),
                    Complex32::new(-1.0, 0.0),
                    Complex32::new(0.5, -0.25)
                ]
            );
        }
    }
}
