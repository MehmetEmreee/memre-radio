mod fig;
pub mod mock;
pub mod spectrum;
use crate::{
    dsp::AUDIO_RATE,
    media::logo::MAX_UPLOAD,
    sdr::{RxStats, SdrSource},
};
use anyhow::{anyhow, ensure, Context, Result};
use rustfft::num_complex::Complex32;
use serde::{Deserialize, Serialize};
use std::{
    io::{BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const IQ_QUEUE_CHUNKS: usize = 64;

pub const RATE: u32 = 2_048_000;
pub const WEAK_SNR_DB: f32 = 9.0;
pub const NO_SIGNAL: &str = "Band III taramasında DAB+ ses servisi bulunamadı";
pub const WEAK_SIGNAL_HINT: &str = "DAB+ sinyali zayıf — anten konumunu kontrol edin";
pub const NO_DECODER: &str =
    "DAB+ için welle-cli kullanılamıyor. scripts/install-dab-deps.sh ile kurun.";
pub const NO_HARDWARE: &str = "DAB+ için bağlı bir B210 gerekli";

// Band III centres in kHz, with 12B first.
pub const CHANNELS: [u32; 41] = [
    225648, 174928, 176640, 178352, 180064, 181936, 183648, 185360, 187072, 188928, 190640, 192352,
    194064, 195936, 197648, 199360, 201072, 202928, 204640, 206352, 208064, 209936, 210096, 211648,
    213360, 215072, 216928, 217088, 218640, 220352, 222064, 223936, 224096, 227360, 229072, 230784,
    232496, 234208, 235776, 237488, 239200,
];

#[derive(Clone, Default, Serialize)]
pub struct DabState {
    pub available: bool,
    pub weak_signal: bool,
    pub message: Option<String>,
    pub ensemble: Option<String>,
    pub service_id: Option<String>,
    pub label: Option<String>,
    pub dls: Option<String>,
    pub slideshow_url: Option<String>,
    pub dominant_color: Option<String>,
    pub accent_color: Option<String>,
}

pub struct Decoder {
    path: PathBuf,
    framed: bool,
    /// The sidecar can wait without IQ and continue later (`PipeSession::resume`).
    resume: bool,
}

#[cfg(test)]
impl Decoder {
    pub fn can_resume(&self) -> bool {
        self.resume
    }
}

pub fn decoder() -> Option<Decoder> {
    let path = std::env::var_os("MEMRE_WELLE_CLI").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../tools/bin/welle-cli"),
        PathBuf::from,
    );
    Command::new(&path)
        .arg("--memre-probe")
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| match output.stdout.as_slice() {
            b"memre-dab-v1\n" => Some(Decoder {
                path,
                framed: false,
                resume: false,
            }),
            b"memre-dab-v2\n" | b"memre-dab-v3\n" => Some(Decoder {
                path,
                framed: true,
                resume: false,
            }),
            b"memre-dab-v4\n" => Some(Decoder {
                path,
                framed: true,
                resume: true,
            }),
            _ => None,
        })
}

#[derive(Clone, Default, Deserialize)]
pub struct Multiplex {
    pub ensemble: String,
    pub snr: Option<f32>,
    pub valid_fibs: u32,
    pub services: Vec<Service>,
    pub selected: bool,
    #[serde(default)]
    pub selected_service_id: u32,
    pub iq_samples: u64,
    #[serde(default)]
    pub locked: Option<bool>,
    #[serde(flatten)]
    pub stats: DecodeStats,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(default)]
pub struct DecodeStats {
    pub bad_fibs: Option<u32>,
    pub sync_losses: u32,
    pub afc_hz: Option<i32>,
    pub rs_attempts: u32,
    pub rs_failed: u32,
    pub au_crc_errors: u32,
    pub aac_attempts: u32,
    pub aac_failed: u32,
    pub pcm_us: u64,
    pub bg_services: u32,
}

#[derive(Clone, Copy, Serialize)]
pub struct Quality {
    pub snr_db: Option<f32>,
    pub fic_crc_pct: Option<f32>,
    pub aac_success_pct: Option<f32>,
    pub locked: Option<bool>,
}

impl Quality {
    pub fn is_weak(&self) -> bool {
        self.locked == Some(false)
            || self.snr_db.is_some_and(|snr| snr < WEAK_SNR_DB)
            || self.fic_crc_pct.is_some_and(|pct| pct < 90.0)
            || self.aac_success_pct.is_some_and(|pct| pct < 95.0)
    }
}

impl Multiplex {
    pub fn quality(&self, previous: Option<&Self>) -> Quality {
        let percent =
            |ok: u32, total: u32| (total != 0).then(|| (100.0 * ok as f32 / total as f32).round());
        let fic_crc_pct = self.stats.bad_fibs.and_then(|bad| {
            let ok = self
                .valid_fibs
                .saturating_sub(previous.map_or(0, |p| p.valid_fibs));
            let bad = bad.saturating_sub(previous.and_then(|p| p.stats.bad_fibs).unwrap_or(0));
            percent(ok, ok + bad)
        });
        let previous = previous.map(|p| p.stats).unwrap_or_default();
        let aac_attempts = self
            .stats
            .aac_attempts
            .saturating_sub(previous.aac_attempts);
        let aac_failed = self.stats.aac_failed.saturating_sub(previous.aac_failed);
        let au_crc_errors = self
            .stats
            .au_crc_errors
            .saturating_sub(previous.au_crc_errors);
        Quality {
            snr_db: self
                .snr
                .filter(|_| self.locked != Some(false))
                .map(|snr| (snr * 2.0).round() / 2.0),
            fic_crc_pct,
            aac_success_pct: percent(
                aac_attempts.saturating_sub(aac_failed),
                aac_attempts + au_crc_errors,
            ),
            locked: self.locked,
        }
    }
}

#[derive(Clone, Default, Deserialize)]
pub struct Service {
    pub id: u32,
    pub label: String,
    #[serde(skip)]
    pub links: fig::ServiceLinks,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct MotProgress {
    pub tid: i32,
    pub seg: i32,
    #[serde(default)]
    pub last: bool,
    pub hdr: bool,
    pub rx: usize,
    pub total: usize,
}

pub enum Event {
    Multiplex(Multiplex),
    Audio {
        rate: u32,
        stereo: bool,
        pcm: Vec<u8>,
    },
    Text {
        service_id: Option<u32>,
        text: String,
    },
    Slide {
        service_id: Option<u32>,
        data: Vec<u8>,
    },
    MotProgress {
        service_id: Option<u32>,
        progress: MotProgress,
    },
    Fib(Vec<u8>),
    /// Audio from before `PipeSession::resume` has been discarded.
    Resumed,
}

/// Sent instead of a service ID when IQ continues after a pause.
const RESUME: u32 = u32::MAX;

fn read_event(reader: &mut impl Read, framed: bool) -> Result<(Option<u32>, Event)> {
    let mut header = [0; 5];
    reader.read_exact(&mut header)?;
    let size = u32::from_le_bytes(header[1..].try_into()?) as usize;
    let limit = match header[0] {
        b'S' => 128 * 1024,
        b'A' => 64 * 1024,
        b'D' | b'P' => 4096,
        b'M' => MAX_UPLOAD,
        b'F' => 30,
        b'R' => 0,
        _ => return Err(anyhow!("Bilinmeyen welle-cli çerçevesi")),
    };
    let service = if framed && matches!(header[0], b'A' | b'D' | b'M' | b'P') {
        ensure!(size >= 4, "welle-cli servis kimliği eksik");
        4
    } else {
        0
    };
    ensure!(size - service <= limit, "welle-cli çerçevesi çok büyük");
    let service_id = if service != 0 {
        let mut bytes = [0; 4];
        reader.read_exact(&mut bytes)?;
        Some(u32::from_ne_bytes(bytes))
    } else {
        None
    };
    let size = size - service;
    let mut body = vec![0; size];
    reader.read_exact(&mut body)?;
    Ok((
        service_id,
        match header[0] {
            b'S' => Event::Multiplex(serde_json::from_slice(&body)?),
            b'A' => {
                ensure!(
                    size >= 4 && size.is_multiple_of(4),
                    "Geçersiz DAB+ PCM verisi"
                );
                let rate = u32::from(u16::from_ne_bytes(body[..2].try_into()?)) * 100;
                ensure!(
                    matches!(rate, 16000 | 24000 | 32000 | 44100 | 48000),
                    "DAB+ PCM hızı {rate} Hz"
                );
                Event::Audio {
                    rate,
                    stereo: body[2..4] != [0, 0],
                    pcm: body.split_off(4),
                }
            }
            b'F' => Event::Fib(body),
            b'R' => Event::Resumed,
            b'D' => Event::Text {
                service_id,
                text: String::from_utf8_lossy(&body).trim().into(),
            },
            b'P' => Event::MotProgress {
                service_id,
                progress: serde_json::from_slice(&body)?,
            },
            _ => Event::Slide {
                service_id,
                data: body,
            },
        },
    ))
}

type SidecarEvent = Result<(Option<u32>, Event)>;

pub struct PipeSession {
    signalling: fig::Signalling,
    child: Child,
    iq: Option<SyncSender<Vec<u8>>>,
    events: Option<Receiver<SidecarEvent>>,
    framed: bool,
    can_resume: bool,
    /// Resumed, but events of the previous reception may still be queued.
    awaiting_resume: bool,
    service_id: Option<u32>,
    threads: Vec<JoinHandle<()>>,
    last_iq: Instant,
    rx_start: RxStats,
    rx: RxStats,
    dropped_iq: u64,
    sent_iq: u64,
    max_iq_backlog: u64,
    next_stats: Option<Instant>,
    freq_khz: u32,
    adc_peak: f32,
    adc_clip_pct: f32,
}

impl PipeSession {
    pub fn open(
        decoder: &Decoder,
        source: &mut dyn SdrSource,
        freq: u32,
        service_id: Option<u32>,
    ) -> Result<Self> {
        ensure!(
            source.configure(freq, RATE)? == RATE,
            "DAB+ için 2,048 MSPS gerekli"
        );
        let mut session = Self::open_external(decoder, freq, service_id)?;
        let rx_start = source.rx_stats();
        session.rx_start = rx_start;
        session.rx = rx_start;
        Ok(session)
    }

    /// Opens a `welle-cli` sidecar without reconfiguring the SDR source.
    /// Used when feeding channelized 2.048 MS/s IQ from a wideband Band III capture.
    pub fn open_external(
        decoder: &Decoder,
        freq: u32,
        service_id: Option<u32>,
    ) -> Result<Self> {
        let mut command = Command::new(&decoder.path);
        command.arg("--memre-pipe");
        let framed = decoder.framed;
        if let Some(id) = service_id.or(framed.then_some(0)) {
            command.arg(format!("{id:X}"));
        }
        if framed {
            command.arg("--framed");
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(if std::env::var_os("MEMRE_DAB_TRACE").is_some() {
                Stdio::inherit()
            } else {
                Stdio::null()
            })
            .spawn()
            .context("welle-cli başlatılamadı")?;
        let mut input = child.stdin.take().expect("IQ pipe");
        let output = child.stdout.take().expect("decoder pipe");
        let (iq, samples) = mpsc::sync_channel::<Vec<u8>>(IQ_QUEUE_CHUNKS);
        let (send, events) = mpsc::sync_channel(256);
        let writer = thread::spawn(move || {
            crate::rt::live_audio();
            while let Ok(bytes) = samples.recv() {
                if input.write_all(&bytes).is_err() {
                    break;
                }
            }
        });
        let reader = thread::spawn(move || {
            crate::rt::live_audio();
            let mut output = BufReader::new(output);
            loop {
                let result =
                    read_event(&mut output, framed).context("welle-cli veri akışı kesildi");
                let done = result.is_err();
                if send.send(result).is_err() || done {
                    break;
                }
            }
        });
        Ok(Self {
            signalling: fig::Signalling::default(),
            child,
            iq: Some(iq),
            events: Some(events),
            framed,
            can_resume: decoder.resume,
            awaiting_resume: false,
            service_id,
            threads: vec![writer, reader],
            last_iq: Instant::now(),
            rx_start: RxStats::default(),
            rx: RxStats::default(),
            dropped_iq: 0,
            sent_iq: 0,
            max_iq_backlog: 0,
            next_stats: std::env::var_os("MEMRE_DAB_STATS").map(|_| Instant::now()),
            freq_khz: freq,
            adc_peak: 0.0,
            adc_clip_pct: 0.0,
        })
    }

    pub fn freq_khz(&self) -> u32 {
        self.freq_khz
    }

    pub fn can_resume(&self) -> bool {
        self.can_resume
    }

    #[cfg(test)]
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Continues with a decoder that got no IQ for a while. It keeps the ensemble, all
    /// attached services and the carrier offset, and only has to find the frame start again.
    pub fn resume(&mut self, source: &mut dyn SdrSource, id: u32) -> Result<()> {
        ensure!(self.can_resume, "welle-cli bekletmeyi desteklemiyor");
        ensure!(self.child.try_wait()?.is_none(), "welle-cli işlemi kapandı");
        ensure!(
            source.configure(self.freq_khz, RATE)? == RATE,
            "DAB+ için 2,048 MSPS gerekli"
        );
        self.rx_start = source.rx_stats();
        self.rx = self.rx_start;
        self.last_iq = Instant::now();
        self.adc_peak = 0.0;
        self.adc_clip_pct = 0.0;
        self.awaiting_resume = true;
        ensure!(
            self.control(RESUME) && self.select(id),
            "welle-cli komut kuyruğu dolu"
        );
        Ok(())
    }

    fn control(&self, value: u32) -> bool {
        let command = [0u32.to_ne_bytes(), value.to_ne_bytes()].concat();
        self.iq
            .as_ref()
            .expect("IQ sender")
            .try_send(command)
            .is_ok()
    }

    pub fn adc_stats(&self) -> (f32, f32) {
        (self.adc_peak, self.adc_clip_pct)
    }

    pub fn feed_samples(&mut self, samples: &[Complex32]) -> Result<()> {
        let count = samples.len();
        if count == 0 {
            return Ok(());
        }
        self.last_iq = Instant::now();
        let mut peak = 0.0_f32;
        let mut clipped = 0_usize;
        for &sample in samples {
            let mag = sample.re.abs().max(sample.im.abs());
            if mag > peak {
                peak = mag;
            }
            if mag >= 0.95 {
                clipped += 1;
            }
        }
        let clip_pct = 100.0 * clipped as f32 / count as f32;
        self.adc_peak = if peak > self.adc_peak {
            peak
        } else {
            self.adc_peak * 0.9 + peak * 0.1
        };
        self.adc_clip_pct = self.adc_clip_pct * 0.8 + clip_pct * 0.2;
        let mut bytes = Vec::with_capacity(count * 8 + 4 * usize::from(self.framed));
        if self.framed {
            bytes.extend_from_slice(&(count as u32).to_ne_bytes());
        }
        // Complex32 is repr(C) with two adjacent f32 fields. Stdio uses
        // native byte order and both processes run on this machine.
        let raw = unsafe { std::slice::from_raw_parts(samples.as_ptr().cast(), count * 8) };
        bytes.extend_from_slice(raw);
        match self.iq.as_ref().expect("IQ sender").try_send(bytes) {
            Ok(()) => self.sent_iq += count as u64,
            Err(TrySendError::Full(_)) => {
                if self.dropped_iq == 0 {
                    tracing::warn!(freq_khz = self.freq_khz, "DAB+ IQ kuyruğu doldu");
                }
                // Keep draining UHD. The OFDM decoder can reacquire after
                // a discontinuity without disposing of the selected service.
                self.dropped_iq += count as u64;
            }
            Err(TrySendError::Disconnected(_)) => {
                return Err(anyhow!("welle-cli IQ borusu kapandı"));
            }
        }
        Ok(())
    }

    pub fn feed(&mut self, source: &mut dyn SdrSource, buffer: &mut [Complex32]) -> Result<()> {
        let count = source.read(buffer)?;
        self.rx = source.rx_stats();
        if count > 0 {
            self.feed_samples(&buffer[..count])?;
        }
        ensure!(
            self.last_iq.elapsed() < Duration::from_secs(1),
            "B210 DAB+ IQ örneği göndermiyor"
        );
        Ok(())
    }

    pub fn select(&mut self, id: u32) -> bool {
        if !self.framed {
            return false;
        }
        if self.service_id != Some(id) {
            if !self.control(id) {
                return false;
            }
            self.service_id = Some(id);
        }
        true
    }

    pub fn spi_services(&self) -> Vec<u32> {
        self.signalling.spi_services()
    }

    pub fn user_app(&self, sid: u32) -> fig::UserAppInfo {
        self.signalling.user_app(sid)
    }

    pub fn event(&mut self) -> Result<Option<Event>> {
        loop {
            match self.events.as_ref().expect("event receiver").try_recv() {
                Ok(Ok((_, Event::Resumed))) => self.awaiting_resume = false,
                Ok(Ok((_, Event::Audio { .. } | Event::Multiplex(_)))) if self.awaiting_resume => {}
                Ok(Ok((Some(id), Event::Audio { .. }))) if Some(id) != self.service_id => continue,
                Ok(Ok((_, Event::Fib(fib)))) => self.signalling.read(&fib),
                Ok(Ok((_, Event::Audio { pcm, .. }))) if pcm.is_empty() => continue,
                Ok(Ok((_, Event::Multiplex(mut mux)))) => {
                    if self.framed {
                        mux.selected &= Some(mux.selected_service_id) == self.service_id;
                    }
                    for service in &mut mux.services {
                        service.links = self.signalling.services(service.id);
                    }
                    self.max_iq_backlog = self
                        .max_iq_backlog
                        .max(self.sent_iq.saturating_sub(mux.iq_samples));
                    if self.next_stats.is_some_and(|next| Instant::now() >= next) {
                        self.next_stats = Some(Instant::now() + Duration::from_secs(1));
                        let stats = mux.stats;
                        tracing::info!(
                            freq_khz = self.freq_khz,
                            service = mux.selected_service_id,
                            locked = mux.locked,
                            snr_db = mux.snr,
                            stats.afc_hz,
                            good_fibs = mux.valid_fibs,
                            stats.bad_fibs,
                            stats.sync_losses,
                            stats.rs_attempts,
                            stats.rs_failed,
                            stats.au_crc_errors,
                            stats.aac_attempts,
                            stats.aac_failed,
                            stats.pcm_us,
                            stats.bg_services,
                            samples_in = self.sent_iq,
                            samples_decoded = mux.iq_samples,
                            iq_backlog_peak = self.max_iq_backlog,
                            iq_dropped = self.dropped_iq,
                            overflows = self.rx.overflows - self.rx_start.overflows,
                            uhd_lost = self.rx.lost_samples - self.rx_start.lost_samples,
                            "DAB+ ölçüm"
                        );
                    }
                    return Ok(Some(Event::Multiplex(mux)));
                }
                Ok(Err(error)) => {
                    tracing::debug!(%error, detail = ?error, "welle-cli çerçeve hatası");
                    return Err(error);
                }
                Ok(Ok((_, event))) => return Ok(Some(event)),
                Err(TryRecvError::Empty) => return Ok(None),
                Err(TryRecvError::Disconnected) => return Err(anyhow!("welle-cli işlemi kapandı")),
            }
        }
    }
}

impl Drop for PipeSession {
    fn drop(&mut self) {
        self.iq.take();
        self.events.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

fn mux_signature(mux: &Multiplex) -> (usize, usize) {
    let named = mux
        .services
        .iter()
        .filter(|s| !s.label.trim().is_empty())
        .count();
    (mux.services.len(), named)
}

/// Fast single-channel narrowband (2.048 MS/s, 2.56 MHz tight analog BW) DAB+ decode
/// with early stability exit as soon as the ensemble service list stabilizes.
pub fn scan_channel_narrowband(
    decoder: &Decoder,
    source: &mut dyn SdrSource,
    freq: u32,
    budget: Duration,
    cancelled: impl Fn() -> bool,
) -> Result<Multiplex> {
    let mut buffer = vec![Complex32::default(); 12_000];
    let mut session = PipeSession::open(decoder, source, freq, None)?;
    let start = Instant::now();
    let mut mux = Multiplex::default();
    let mut last_sig = (0, 0);
    let mut stable_since: Option<Instant> = None;

    while start.elapsed() < budget && !cancelled() {
        session.feed(source, &mut buffer)?;
        while let Some(event) = session.event()? {
            if let Event::Multiplex(current) = event {
                let sig = mux_signature(&current);
                if current.valid_fibs >= 48 && sig.0 > 0 {
                    if sig != last_sig {
                        last_sig = sig;
                        stable_since = Some(Instant::now());
                    } else if stable_since
                        .is_some_and(|t| t.elapsed() >= Duration::from_millis(600))
                    {
                        mux = current;
                        tracing::info!(
                            freq_khz = freq,
                            elapsed_ms = start.elapsed().as_millis(),
                            valid_fibs = mux.valid_fibs,
                            services = mux.services.len(),
                            snr_db = mux.snr,
                            "DAB+ kanal erken kilit"
                        );
                        return Ok(mux);
                    }
                }
                mux = current;
            }
        }
    }
    tracing::info!(
        freq_khz = freq,
        elapsed_ms = start.elapsed().as_millis(),
        iq_samples = mux.iq_samples,
        valid_fibs = mux.valid_fibs,
        services = mux.services.len(),
        snr_db = mux.snr,
        "DAB+ kanal taraması"
    );
    Ok(mux)
}

pub fn scan(
    decoder: &Decoder,
    source: &mut dyn SdrSource,
    skip_freq: Option<u32>,
    cancelled: impl Fn() -> bool,
    mut prepare: impl FnMut(&mut dyn SdrSource, u32) -> Result<()>,
    mut progress: impl FnMut(usize, u32, Option<Multiplex>) -> Result<()>,
) -> Result<()> {
    // Stage 1: Fast 4-hop wideband Band III OFDM spectrum sweep (~150 ms for all 41 channels).
    progress(1, spectrum::WIDE_BAND_III_HOPS[0], None)?;
    let mut candidates = spectrum::candidates(source, &cancelled)?;
    if let Some(skip) = skip_freq {
        candidates.retain(|&f| f != skip);
    }
    if cancelled() {
        return Ok(());
    }
    if candidates.is_empty() {
        progress(CHANNELS.len(), CHANNELS[CHANNELS.len() - 1], None)?;
        return Ok(());
    }
    progress(CHANNELS.len() / 4, candidates[0], None)?;

    // Stage 2: Decode only active OFDM candidates directly at narrowband 2.048 MS/s (2.56 MHz
    // tight analog BW) for maximum Band III sensitivity and zero out-of-band blocking.
    let total = candidates.len().max(1);
    for (idx, freq) in candidates.into_iter().enumerate() {
        if cancelled() {
            return Ok(());
        }
        prepare(source, freq)?;
        let budget = Duration::from_millis(if idx == 0 { 4000 } else { 3200 });
        let mux = scan_channel_narrowband(decoder, source, freq, budget, &cancelled)?;
        let step = (CHANNELS.len() / 4
            + (CHANNELS.len() - CHANNELS.len() / 4) * (idx + 1) / total)
            .min(CHANNELS.len());
        progress(step, freq, Some(mux))?;
    }
    Ok(())
}

#[derive(Default)]
pub struct Resampler {
    rate: u32,
    credit: u32,
    previous: [i16; 2],
}

impl Resampler {
    pub fn push(&mut self, rate: u32, pcm: &[u8], mut output: impl FnMut([i16; 2])) {
        if self.rate != rate {
            self.rate = rate;
            self.credit = 0;
            self.previous = [
                i16::from_ne_bytes([pcm[0], pcm[1]]),
                i16::from_ne_bytes([pcm[2], pcm[3]]),
            ];
        }
        for pair in pcm.chunks_exact(4) {
            let current = [
                i16::from_ne_bytes([pair[0], pair[1]]),
                i16::from_ne_bytes([pair[2], pair[3]]),
            ];
            self.credit += AUDIO_RATE;
            while self.credit >= rate {
                self.credit -= rate;
                let fraction = 1.0 - self.credit as f32 / AUDIO_RATE as f32;
                output(std::array::from_fn(|i| {
                    let previous = f32::from(self.previous[i]);
                    (previous + fraction * (f32::from(current[i]) - previous)).round() as i16
                }));
            }
            self.previous = current;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framed_ensemble_metadata_and_pcm() {
        fn frame(kind: u8, body: &[u8]) -> Vec<u8> {
            let mut result = vec![kind];
            result.extend_from_slice(&(body.len() as u32).to_le_bytes());
            result.extend_from_slice(body);
            result
        }
        let wire = frame(b'S', br#"{"ensemble":"Test","snr":17,"valid_fibs":15,"services":[{"id":4660,"label":"Test FM"}],"selected":true,"iq_samples":2048000}"#);
        let Event::Multiplex(mux) = read_event(&mut wire.as_slice(), false).unwrap().1 else {
            panic!("expected ensemble");
        };
        assert_eq!(
            (mux.ensemble.as_str(), mux.services[0].id),
            ("Test", 0x1234)
        );
        assert!(mux.selected);

        let dls = frame(b'D', " Şimdi çalıyor ".as_bytes());
        let Event::Text { text, .. } = read_event(&mut dls.as_slice(), false).unwrap().1 else {
            panic!("expected DLS");
        };
        assert_eq!(text, "Şimdi çalıyor");
        let slide = frame(b'M', b"slide bytes");
        assert!(
            matches!(read_event(&mut slide.as_slice(), false), Ok((None, Event::Slide { service_id: None, data })) if data == b"slide bytes")
        );
        let bg_slide = frame(b'M', &[&0x3474u32.to_ne_bytes()[..], b"bg slide"].concat());
        assert!(
            matches!(read_event(&mut bg_slide.as_slice(), true), Ok((Some(0x3474), Event::Slide { service_id: Some(0x3474), data })) if data == b"bg slide")
        );
        let prog = frame(
            b'P',
            &[
                &0x3209u32.to_ne_bytes()[..],
                br#"{"tid":7,"seg":0,"last":false,"hdr":true,"rx":0,"total":12345}"#,
            ]
            .concat(),
        );
        assert!(matches!(
            read_event(&mut prog.as_slice(), true),
            Ok((Some(0x3209), Event::MotProgress { service_id: Some(0x3209), progress }))
                if progress.tid == 7 && progress.hdr && progress.total == 12345
        ));

        let empty: Vec<u8> = [480_i16, 0]
            .into_iter()
            .flat_map(i16::to_ne_bytes)
            .collect();
        assert!(
            matches!(read_event(&mut frame(b'A', &empty).as_slice(), false),
            Ok((None, Event::Audio { pcm, .. })) if pcm.is_empty())
        );

        let pcm: Vec<u8> = [320_i16, 1, 17, -47]
            .into_iter()
            .flat_map(i16::to_ne_bytes)
            .collect();
        let audio = frame(b'A', &pcm);
        let tagged = frame(b'A', &[&0x1234u32.to_ne_bytes()[..], &pcm].concat());
        assert!(matches!(read_event(&mut tagged.as_slice(), true),
            Ok((Some(0x1234), Event::Audio { pcm: samples, .. })) if samples == pcm[4..]));
        assert!(matches!(read_event(&mut audio.as_slice(), false),
            Ok((None, Event::Audio { rate: 32000, stereo: true, pcm: samples })) if samples == pcm[4..]));
    }

    /// A shell script that speaks the sidecar protocol: answers the resume command with
    /// stale audio, 'R' and fresh audio.
    #[cfg(unix)]
    #[test]
    fn resumed_session_drops_audio_from_before_the_pause() {
        use std::os::unix::fs::PermissionsExt;
        struct Source;
        impl SdrSource for Source {
            fn configure(&mut self, _freq: u32, rate: u32) -> Result<u32> {
                Ok(rate)
            }
            fn read(&mut self, samples: &mut [Complex32]) -> Result<usize> {
                Ok(samples.len())
            }
        }
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "target/resume-test-{:016x}.sh",
            rand::random::<u64>()
        ));
        // 'A', 12 bytes, service 0x3201, 48 kHz stereo, one PCM pair.
        std::fs::write(
            &path,
            "#!/bin/sh\n\
             head -c 16 >/dev/null\n\
             printf 'A\\014\\0\\0\\0\\001\\062\\0\\0\\340\\001\\001\\0\\001\\0\\001\\0'\n\
             printf 'R\\0\\0\\0\\0'\n\
             printf 'A\\014\\0\\0\\0\\001\\062\\0\\0\\340\\001\\001\\0\\002\\0\\002\\0'\n\
             cat >/dev/null\n",
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut decoder = Decoder {
            path: path.clone(),
            framed: true,
            resume: true,
        };
        let mut session = PipeSession::open_external(&decoder, 220352, Some(0x4830)).unwrap();
        session.resume(&mut Source, 0x3201).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let heard = loop {
            assert!(Instant::now() < deadline, "no audio after resume");
            if let Some(Event::Audio { pcm, .. }) = session.event().unwrap() {
                break pcm;
            }
            thread::sleep(Duration::from_millis(2));
        };
        assert_eq!(heard, [2, 0, 2, 0]);
        drop(session);

        decoder.resume = false;
        let mut old = PipeSession::open_external(&decoder, 220352, Some(0x3201)).unwrap();
        assert!(old.resume(&mut Source, 0x3201).is_err());
        drop(old);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn converts_dab_pcm_to_48k_without_fractional_frame_drift() {
        let mut resampler = Resampler::default();
        let samples: Vec<u8> = [200_i16, -180]
            .into_iter()
            .flat_map(i16::to_ne_bytes)
            .collect();
        let input = samples.repeat(320);
        let mut count = 0;
        for _ in 0..100 {
            resampler.push(32000, &input[..107 * 4], |sample| {
                assert_eq!(sample, [200, -180]);
                count += 1;
            });
            resampler.push(32000, &input[107 * 4..], |_| count += 1);
        }
        assert_eq!(count, 48000);
    }

    #[test]
    fn dab_quality_flags_weak_signal_on_low_snr_unlock_or_decode_errors() {
        let strong = Quality {
            snr_db: Some(12.0),
            fic_crc_pct: Some(100.0),
            aac_success_pct: Some(100.0),
            locked: Some(true),
        };
        assert!(!strong.is_weak());
        assert!(Quality { snr_db: Some(6.5), ..strong }.is_weak());
        assert!(Quality { locked: Some(false), ..strong }.is_weak());
        assert!(Quality { fic_crc_pct: Some(82.0), ..strong }.is_weak());
        assert!(Quality { aac_success_pct: Some(90.0), ..strong }.is_weak());
    }
}
