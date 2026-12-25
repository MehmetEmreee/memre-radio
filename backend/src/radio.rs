mod following;
#[cfg(test)]
mod tests;
mod tune_trace;
use following::{Follow, FollowingState};
use tune_trace::{Stage, TraceSlot, TuneTrace};

use crate::{
    config::{lan_urls, Config},
    dab::{self, DabState},
    db::{Band, Database, GainMode, Settings, Station},
    dsp::{
        self,
        gain_search::{Action, GainSearch, DEFAULT_GAIN_DB},
        wideband::{
            optimize_wideband_fm_gain, protect_scan_gain, ParallelFmScanner, WidebandDdc,
        },
        Fm, FRAME_SAMPLES,
    },
    media::{
        audio_bus::{AudioBus, AudioState, DabFade, Mix},
        fm_buffer::{DabStart, FmBuffer, FmDabFade},
        logo,
    },
    rds::RdsState,
    sdr::{
        self, HardwareStatus, SdrSource, FM_LO_OFFSET_HZ, WIDE_FM_CENTER_KHZ, WIDE_FM_DECIM,
        WIDE_FM_LO_OFFSET_HZ, WIDE_FM_RATE,
    },
};
use anyhow::{anyhow, ensure, Context, Result};
use axum::extract::ws::Utf8Bytes;
use bytes::Bytes;
use rustfft::num_complex::Complex32;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering, Ordering::Relaxed},
        Arc, Condvar, Mutex, MutexGuard,
    },
    time::{Duration, Instant},
};

/// Ses çıkışının adımı: her tik bir `FRAME_SAMPLES` çerçevesi yazar.
const TICK: Duration = Duration::from_millis(20);
use tokio::sync::{broadcast, mpsc, oneshot};

#[derive(Clone, Deserialize, Serialize)]
pub struct TunedState {
    pub band: Band,
    pub freq_khz: u32,
    pub service_id: Option<String>,
    pub station_id: Option<String>,
    pub playing: bool,
    pub active_source: Option<Band>,
}

#[derive(Deserialize)]
pub struct Tune {
    pub band: Band,
    pub freq_khz: u32,
    pub service_id: Option<String>,
    pub station_id: Option<String>,
}

#[derive(Deserialize)]
pub struct SettingsPatch {
    pub dab_fm_auto: Option<bool>,
    pub rf_gain_db: Option<f32>,
    pub rf_agc: Option<bool>,
    pub rf_gain_mode: Option<GainMode>,
    pub dab_gain_mode: Option<GainMode>,
    pub dab_gain_db: Option<f32>,
    pub fm_diversity: Option<bool>,
    pub optimize_channel_gain: Option<bool>,
    pub optimize_dab_gain: Option<bool>,
    pub deemphasis_us: Option<u32>,
    pub fm_scan_threshold_db: Option<f32>,
    pub source_mode: Option<String>,
}

#[derive(Clone, Serialize)]
pub struct ScanState {
    pub status: &'static str,
    pub band: Option<Band>,
    pub scope: Option<ScanBand>,
    pub phase: Option<&'static str>,
    pub progress_pct: f32,
    pub current_freq_khz: Option<u32>,
    pub found_count: u32,
    pub audio_continuous: bool,
    pub message: Option<String>,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ScanBand {
    Fm,
    Dab,
    All,
}

impl ScanBand {
    fn band(self) -> Band {
        if self == Self::Fm {
            Band::Fm
        } else {
            Band::Dab
        }
    }
}

pub struct State {
    pub db: Database,
    pub tuned: TunedState,
    pub following: FollowingState,
    pub rds: RdsState,
    pub dab: DabState,
    pub audio: AudioState,
    pub scan: ScanState,
    pub hardware: HardwareStatus,
    pub settings: Settings,
    pub temporary_slide: Option<String>,
    pub slide_hashes: HashMap<String, [u8; 32]>,
}

impl State {
    pub fn unified(&self) -> Result<Vec<crate::db::UnifiedStation>> {
        self.db.unified(
            self.tuned
                .station_id
                .as_deref()
                .filter(|_| self.tuned.playing),
        )
    }

    pub fn snapshot(&self) -> Result<Value> {
        Ok(json!({
            "tuned": self.tuned, "rds": self.rds, "dab": self.dab, "audio": self.audio, "scan": self.scan,
            "hardware": self.hardware, "settings": self.settings, "stations": self.db.stations(None)?,
            "unified_stations": self.unified()?, "service_following": self.following
        }))
    }
}

pub enum TuneError {
    Superseded,
    Conflict(anyhow::Error),
}

pub enum TuneCommand {
    Fixed(Tune),
    Unified(String),
}

struct PendingTune {
    seq: u64,
    requested: Instant,
    local: bool,
    target: TuneCommand,
    reply: oneshot::Sender<std::result::Result<TunedState, TuneError>>,
}

type Command = Box<dyn FnOnce(&mut Radio) + Send>;
type AudioFrame = (u32, Band, [i16; FRAME_SAMPLES]);

#[derive(Clone)]
pub enum ControlEvent {
    Update { name: &'static str, text: Utf8Bytes },
    Resync,
}

struct SlideJob {
    freq_khz: u32,
    service_id: Option<u32>,
    hash: [u8; 32],
    data: Vec<u8>,
    received_at: Instant,
}

#[derive(Default)]
struct SlideQueue {
    jobs: Mutex<VecDeque<SlideJob>>,
    ready: Condvar,
}

impl SlideQueue {
    fn push(&self, job: SlideJob) {
        let mut jobs = self.jobs.lock().expect("slide queue lock");
        if let Some(existing) = jobs
            .iter_mut()
            .find(|item| item.freq_khz == job.freq_khz && item.service_id == job.service_id)
        {
            *existing = job;
        } else {
            jobs.push_back(job);
        }
        self.ready.notify_one();
    }

    fn wake(&self) {
        self.ready.notify_all();
    }
}

pub struct App {
    state: Mutex<State>,
    pub events: broadcast::Sender<ControlEvent>,
    pub audio_frames: broadcast::Sender<Bytes>,
    pub mix: Arc<Mix>,
    output_override: Option<String>,
    pub bypass: bool,
    pub lan: Vec<String>,
    pub logos: PathBuf,
    commands: mpsc::Sender<Command>,
    tune_seq: AtomicU64,
    pending_tune: Mutex<Option<PendingTune>>,
    tune_trace: TraceSlot,
    cancel: AtomicBool,
    closing: AtomicBool,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    slide_queue: Arc<SlideQueue>,
    slide_worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    pub decoder: Option<dab::Decoder>,
    mock_dab_signal: Arc<AtomicU8>,
}

impl App {
    pub fn new(config: &Config, port: u16) -> Result<(Arc<Self>, Option<cpal::Stream>)> {
        let logos = config.data.join("logos");
        std::fs::create_dir_all(&logos)?;
        let mut db = Database::open(&config.data.join("radio.sqlite3"), &config.pin)?;
        let mut settings = db.settings()?.unwrap_or(Settings {
            dab_fm_auto: true,
            rf_gain_db: 44.0,
            rf_agc: false,
            rf_gain_mode: GainMode::ChannelAuto,
            dab_gain_mode: GainMode::ChannelAuto,
            dab_gain_db: following::DEFAULT_DAB_GAIN_DB,
            fm_diversity: false,
            deemphasis_us: 50,
            fm_scan_threshold_db: 10.0,
            source_mode: "auto".into(),
        });
        settings.rf_agc = settings.rf_gain_mode == GainMode::HwAgc;
        let source_mode = if config.source == "iq_file" {
            "iq_file"
        } else {
            if config.source != "auto" || std::env::var_os("MEMRE_SOURCE").is_some() {
                settings.source_mode.clone_from(&config.source);
            }
            &settings.source_mode
        };
        let (hardware, source) = sdr::open(source_mode, config.iq_file.as_deref());
        if Self::mock_dab(&hardware) {
            Self::seed_mock(&mut db)?;
        }
        let following = FollowingState {
            enabled: settings.dab_fm_auto,
            status: if settings.dab_fm_auto {
                "idle"
            } else {
                "disabled"
            },
            station_id: None,
        };
        let decoder = dab::decoder();
        let dab = Self::initial_dab(&hardware, decoder.is_some());
        let (commands, receiver) = mpsc::channel(16);
        let (events, _) = broadcast::channel(128);
        let (audio_frames, _) = broadcast::channel(32);
        let (pcm, mut samples) = mpsc::channel::<AudioFrame>(48);
        let mix = Arc::new(Mix::default());
        let mut audio = AudioState::new(config.output.clone());
        let (mut bus, stream) = AudioBus::new(mix.clone(), audio_frames.clone(), &mut audio);
        let slide_queue = Arc::new(SlideQueue::default());
        let app = Arc::new(Self {
            state: Mutex::new(State {
                db,
                following,
                tuned: TunedState {
                    band: Band::Fm,
                    freq_khz: 92000,
                    service_id: None,
                    station_id: None,
                    playing: false,
                    active_source: None,
                },
                rds: RdsState {
                    freq_khz: 92000,
                    ..Default::default()
                },
                audio,
                settings,
                hardware,
                dab,
                scan: ScanState {
                    status: "idle",
                    band: None,
                    scope: None,
                    phase: None,
                    progress_pct: 0.0,
                    current_freq_khz: None,
                    found_count: 0,
                    audio_continuous: true,
                    message: None,
                },
                temporary_slide: None,
                slide_hashes: HashMap::new(),
            }),
            events,
            audio_frames,
            mix: mix.clone(),
            output_override: config.output_override.clone(),
            bypass: config.bypass,
            lan: lan_urls(port),
            logos,
            commands,
            tune_seq: AtomicU64::new(0),
            pending_tune: Mutex::new(None),
            tune_trace: TraceSlot::default(),
            cancel: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            worker: Mutex::new(None),
            slide_queue: slide_queue.clone(),
            slide_worker: Mutex::new(None),
            decoder,
            mock_dab_signal: Arc::new(AtomicU8::new(1)),
        });
        let audio_app = Arc::downgrade(&app);
        // Kendi iş parçacığı: HTTP ve WebSocket işleri ses tikini bekletemesin.
        let audio_clock = move || {
            crate::rt::audio_clock(TICK);
            let mut next = Instant::now();
            let mut buffered = std::collections::VecDeque::with_capacity(32);
            let mut buffered_generation = 0;
            let mut primed = false;
            let mut direct = DabStart::default();
            let mut announced = true;
            let mut fm = FmBuffer::default();
            let mut fm_fade = DabFade::default();
            let mut blend = FmDabFade::default();
            let mut alignment_wait = None;
            let mut heard_fm = false;
            let mut fm_ready = false;
            let mut on_dab = false;
            let mut dab_fade = DabFade::default();
            let mut last_sent_tail = [0_i16; 2];
            let mut mac_available = mix.available.load(Relaxed);
            loop {
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
                let late = next.elapsed();
                mix.probe
                    .tick_late_us
                    .fetch_max(late.as_micros() as u64, Relaxed);
                // Kaçan tikleri hemen telafi et: atlanan her tik Mac tamponundan kalıcı olarak
                // 20 ms eksiltir. Uzun bir duraklamadan (uyku) sonra ise yeniden başla.
                next = if late > Duration::from_millis(100) {
                    mix.probe
                        .ticks_skipped
                        .fetch_add((late.as_millis() / TICK.as_millis()) as u64, Relaxed);
                    Instant::now() + TICK
                } else {
                    next + TICK
                };
                let Some(app) = audio_app.upgrade() else {
                    break;
                };
                let generation = mix.clear.load(Relaxed);
                if generation != buffered_generation {
                    buffered.clear();
                    buffered_generation = generation;
                    primed = false;
                    direct = DabStart::default();
                    announced = false;
                    dab_fade.reset_with_tail(last_sent_tail);
                    fm = FmBuffer::default();
                    fm_fade.reset_with_tail(last_sent_tail);
                    blend = FmDabFade::default();
                    alignment_wait = None;
                    heard_fm = false;
                    fm_ready = false;
                    on_dab = false;
                }
                let dab_audio = mix.dab.load(Relaxed);
                while buffered.len() < 280 && direct.millis() < 5600 {
                    let Ok((version, band, frame)) = samples.try_recv() else {
                        break;
                    };
                    if version == generation {
                        match band {
                            Band::Fm => fm.push(&frame),
                            // Without FM to blend from, playback can start early.
                            Band::Dab if !heard_fm => direct.push(&frame),
                            Band::Dab => buffered.push_back(frame),
                        }
                    }
                }
                // DAB+ AAC superframes can arrive in bursts. Keep playing FM
                // until the new source has the normal 240 ms of ready audio.
                if !primed && buffered.len() >= 12 {
                    primed = true;
                }
                let probing = mix.fm_probing.load(Relaxed);
                let reserve_ms = mix.fm_reserve_ms.load(Relaxed) as usize;
                if heard_fm && primed && alignment_wait.is_none() {
                    let (offset_ms, score) = fm.alignment(&buffered);
                    let offset_frames = (offset_ms.unwrap_or(0) as f32 / 20.0).round() as i32;
                    blend = FmDabFade::new(fm.level_ratio(&buffered, offset_ms), offset_ms.is_some());
                    if offset_frames < 0 {
                        buffered.drain(..(-offset_frames as usize));
                    }
                    fm.shift_ms(offset_ms.unwrap_or(0) - offset_frames * 20);
                    alignment_wait = Some(offset_frames.max(0));
                    tracing::info!(?offset_ms, correlation = score, "FM/DAB+ PCM hizalama");
                }
                let wait_for_fm = alignment_wait.is_some_and(|wait| wait > 0);
                if wait_for_fm {
                    alignment_wait = alignment_wait.map(|wait| wait - 1);
                }
                let mut audible = true;
                if direct.ready() {
                    on_dab = true;
                    let packet = direct.pop();
                    if packet.is_none() {
                        mix.dab_underruns.fetch_add(1, Relaxed);
                        audible = false;
                    }
                    let rendered = dab_fade.render(packet);
                    last_sent_tail.copy_from_slice(&rendered[FRAME_SAMPLES - 2..]);
                    bus.send(&rendered);
                } else if primed && !wait_for_fm {
                    on_dab = true;
                    let packet = buffered.pop_front();
                    if packet.is_none() {
                        primed = false;
                        mix.dab_underruns.fetch_add(1, Relaxed);
                    }
                    let mut rendered = dab_fade.render(packet);
                    if heard_fm && packet.is_some() {
                        let outgoing = blend.mixing().then(|| fm.pop(false)).flatten();
                        blend.render(outgoing.as_ref(), &mut rendered);
                        if !blend.mixing() {
                            fm = FmBuffer::default();
                        }
                    }
                    last_sent_tail.copy_from_slice(&rendered[FRAME_SAMPLES - 2..]);
                    bus.send(&rendered);
                } else if on_dab || (dab_audio && !heard_fm) {
                    audible = false;
                    mix.dab_underruns.fetch_add(1, Relaxed);
                    let rendered = dab_fade.render(None);
                    last_sent_tail.copy_from_slice(&rendered[FRAME_SAMPLES - 2..]);
                    bus.send(&rendered);
                } else {
                    // Prime 60 ms (3 frames) so 8 ms USB cadence never underruns the 20 ms tick.
                    // The same applies after a gap.
                    let limit_ms = if reserve_ms == 0 { 160 } else { reserve_ms + 500 };
                    // While DAB+ waits for its place in the programme, all of FM is still needed.
                    if !probing && !dab_audio && fm.millis() > limit_ms {
                        fm.trim_to_ms(reserve_ms.max(80));
                    }
                    fm_ready |= fm.millis() >= 60;
                    let fm_packet = fm_ready
                        .then(|| fm.pop(!probing && fm.millis() < reserve_ms))
                        .flatten();
                    fm_ready = fm_packet.is_some();
                    if fm_packet.is_none() {
                        if probing {
                            mix.fm_probe_underruns.fetch_add(1, Relaxed);
                        } else if heard_fm {
                            mix.fm_underruns.fetch_add(1, Relaxed);
                        }
                    }
                    heard_fm |= fm_packet.is_some();
                    audible = fm_packet.is_some();
                    let rendered = fm_fade.render(fm_packet);
                    last_sent_tail.copy_from_slice(&rendered[FRAME_SAMPLES - 2..]);
                    bus.send(&rendered);
                }
                if audible && !announced {
                    announced = true;
                    app.tune_trace.audible(generation);
                }
                mix.fm_buffer_ms.store(fm.millis() as u32, Relaxed);
                let available = mix.available.load(Relaxed);
                if mac_available != available {
                    mac_available = available;
                    let mut state = app.lock();
                    state.audio.mac_available = available;
                    app.emit("audio_state", &state.audio);
                }
            }
        };
        std::thread::Builder::new()
            .name("memre-ses".into())
            .spawn(audio_clock)?;
        let slide_app = Arc::downgrade(&app);
        let slide_worker = std::thread::Builder::new()
            .name("memre-slides".into())
            .spawn(move || run_slide_worker(slide_app, slide_queue))?;
        *app.slide_worker.lock().unwrap() = Some(slide_worker);
        let radio = Radio {
            app: app.clone(),
            source,
            iq_file: config.iq_file.clone(),
            fm: None,
            ddc: None,
            decimated_iq: Vec::new(),
            dab_session: None,
            parked: None,
            streaming_dab: None,
            gain_search: None,
            trace: None,
            last_dab_mux: None,
            follow: None,
            dab_unlock_since: None,
            dab_metrics_previous: None,
            dab_tune_started: None,
            dab_first_mot_frag_logged: false,
            dab_first_slide_logged: false,
            resampler: dab::Resampler::default(),
            stereo: false,
            last_dab_audio: Instant::now(),
            pcm,
            frame: [0; FRAME_SAMPLES],
            used: 0,
            next_read: Instant::now(),
            next_metrics: Instant::now(),
            last_samples: Instant::now(),
            fm_resume_from: None,
            dab_quick: Default::default(),
            iq_secondary: vec![Complex32::default(); 16_384],
            active_fm_gain: 44.0,
            active_dab_gain: following::DEFAULT_DAB_GAIN_DB,
            saturation_since: None,
            dab_saturation_since: None,
        };
        let worker = std::thread::Builder::new()
            .name("memre-rf".into())
            .spawn(move || radio.run(receiver))?;
        *app.worker.lock().unwrap() = Some(worker);
        Ok((app, stream))
    }

    fn initial_dab(hardware: &HardwareStatus, decoder: bool) -> DabState {
        let message = if Self::mock_dab(hardware) {
            None
        } else if !decoder {
            Some(dab::NO_DECODER)
        } else if !Self::dab_hardware(hardware) {
            Some(dab::NO_HARDWARE)
        } else {
            None
        };
        DabState {
            available: message.is_none(),
            message: message.map(str::to_owned),
            ..Default::default()
        }
    }

    pub fn mock_dab(hardware: &HardwareStatus) -> bool {
        hardware.state == "mock" && hardware.source_mode == "mock"
    }

    fn seed_mock(db: &mut Database) -> Result<()> {
        for station in sdr::seed_fm() {
            db.upsert(station)?;
        }
        let mux = dab::mock::multiplex(true, None);
        save_multiplex(db, dab::mock::FREQUENCY, &mux)?;
        Ok(())
    }

    pub fn dab_hardware(hardware: &HardwareStatus) -> bool {
        hardware.state == "connected" && hardware.source_mode != "iq_file"
    }

    #[cfg(test)]
    pub fn mock_signal(&self, locked: bool, audio: bool) {
        self.mock_dab_signal.store(
            if !locked {
                0
            } else if audio {
                1
            } else {
                2
            },
            Relaxed,
        );
    }

    pub fn shutdown(&self) {
        self.closing.store(true, Relaxed);
        self.cancel.store(true, Relaxed);
        self.slide_queue.wake();
        if let Some(worker) = self.worker.lock().unwrap().take() {
            let _ = worker.join();
        }
        if let Some(worker) = self.slide_worker.lock().unwrap().take() {
            let _ = worker.join();
        }
    }

    pub fn enqueue_dab_slide(&self, freq_khz: u32, service_id: Option<u32>, data: Vec<u8>) {
        use sha2::{Digest, Sha256};
        if data.is_empty() || data.len() > logo::MAX_UPLOAD {
            return;
        }
        let hash: [u8; 32] = Sha256::digest(&data).into();
        self.slide_queue.push(SlideJob {
            freq_khz,
            service_id,
            hash,
            data,
            received_at: Instant::now(),
        });
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("Radyo durum kilidi")
    }

    pub fn playback_output(&self, local: bool) -> &str {
        self.output_override
            .as_deref()
            .unwrap_or(if local { "mac" } else { "browser" })
    }

    pub fn route_playback(&self, local: bool) {
        let mut state = self.lock();
        let output = self.playback_output(local);
        if state.audio.output != output {
            state.audio.output = output.into();
            self.mix.update(&state.audio);
            self.emit("audio_state", &state.audio);
        }
    }

    pub fn emit(&self, event: &'static str, payload: impl Serialize) {
        if self.events.receiver_count() == 0 {
            return;
        }
        let _ = self.events.send(ControlEvent::Update {
            name: event,
            text: json!({ "type": event, "payload": payload })
                .to_string()
                .into(),
        });
    }

    pub async fn command<T: Send + 'static>(
        &self,
        execute: impl FnOnce(&mut Radio) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (send, receive) = oneshot::channel();
        {
            let state = self.lock();
            ensure!(state.scan.status != "running", "Radyo taraması sürüyor");
            self.commands
                .try_send(Box::new(move |radio| {
                    let _ = send.send(execute(radio));
                }))
                .map_err(|_| anyhow!("Radyo işlem kuyruğu dolu veya kapalı"))?;
        }
        receive.await?
    }

    pub fn tune_superseded(&self, seq: u64) -> bool {
        self.tune_seq.load(Ordering::Acquire) != seq
    }

    pub fn has_pending_tune(&self) -> bool {
        self.pending_tune
            .lock()
            .expect("pending tune lock")
            .is_some()
    }

    fn take_pending_tune(&self) -> Option<PendingTune> {
        self.pending_tune.lock().expect("pending tune lock").take()
    }

    pub async fn request_tune(
        &self,
        target: TuneCommand,
        local: bool,
    ) -> std::result::Result<TunedState, TuneError> {
        let (send, receive) = oneshot::channel();
        {
            let state = self.lock();
            if state.scan.status == "running" {
                return Err(TuneError::Conflict(anyhow!("Radyo taraması sürüyor")));
            }
            if self.closing.load(Relaxed) {
                return Err(TuneError::Conflict(anyhow!(
                    "Radyo işlem kuyruğu dolu veya kapalı"
                )));
            }
            let seq = self.tune_seq.fetch_add(1, Ordering::AcqRel) + 1;
            let mut slot = self.pending_tune.lock().expect("pending tune lock");
            if let Some(previous) = slot.replace(PendingTune {
                seq,
                requested: Instant::now(),
                local,
                target,
                reply: send,
            }) {
                let _ = previous.reply.send(Err(TuneError::Superseded));
            }
        }
        receive.await.unwrap_or_else(|_| {
            Err(TuneError::Conflict(anyhow!(
                "Radyo işlem kuyruğu dolu veya kapalı"
            )))
        })
    }

    pub fn start_scan(&self, scope: ScanBand, peek: bool) -> Result<String> {
        let mut state = self.lock();
        ensure!(state.scan.status != "running", "Zaten bir tarama sürüyor");
        if let Some(pending) = self.pending_tune.lock().expect("pending tune lock").take() {
            let _ = pending
                .reply
                .send(Err(TuneError::Conflict(anyhow!("Radyo taraması sürüyor"))));
        }
        let band = scope.band();
        if scope != ScanBand::Dab {
            ensure!(
                matches!(state.hardware.state, "connected" | "mock")
                    && state.hardware.source_mode != "iq_file",
                "FM taraması için B210 veya simülasyon gerekli"
            );
        }
        let id = hex::encode(rand::random::<[u8; 16]>());
        state.db.start_scan(
            &id,
            if scope == ScanBand::All {
                "all"
            } else {
                band.key()
            },
        )?;
        let job_id = id.clone();
        if self
            .commands
            .try_send(Box::new(move |radio| {
                radio.scan(&job_id, scope, peek || scope == ScanBand::All)
            }))
            .is_err()
        {
            state.db.finish_scan(&id, "error", 0)?;
            return Err(anyhow!("Radyo işlem kuyruğu dolu veya kapalı"));
        }
        self.cancel.store(false, Relaxed);
        let fm_first = scope == ScanBand::Fm
            || (scope == ScanBand::All && state.tuned.playing && state.tuned.band == Band::Fm);
        let initial_band = if fm_first { Band::Fm } else { band };
        state.scan = ScanState {
            status: "running",
            band: Some(initial_band),
            scope: Some(scope),
            phase: Some(if initial_band == Band::Fm {
                "spectrum"
            } else {
                "dab_channels"
            }),
            progress_pct: 0.0,
            current_freq_khz: None,
            found_count: 0,
            audio_continuous: !state.tuned.playing || state.tuned.band == Band::Fm,
            message: None,
        };
        self.emit("scan_progress", &state.scan);
        Ok(id)
    }

    pub fn stop_scan(&self) {
        let state = self.lock();
        if state.scan.status == "running" {
            self.cancel.store(true, Relaxed);
        }
    }
}

pub struct Radio {
    app: Arc<App>,
    source: Option<Box<dyn SdrSource>>,
    iq_file: Option<PathBuf>,
    fm: Option<Fm>,
    ddc: Option<WidebandDdc>,
    decimated_iq: Vec<Complex32>,
    dab_session: Option<DabSession>,
    /// Decoder of the last multiplex, kept without IQ for a quick return.
    parked: Option<Parked>,
    /// Multiplex the tuner is streaming, unless something else has used it since.
    streaming_dab: Option<u32>,
    gain_search: Option<PendingGain>,
    trace: Option<TuneTrace>,
    last_dab_mux: Option<(u32, dab::Multiplex)>,
    follow: Option<Follow>,
    dab_unlock_since: Option<Instant>,
    dab_metrics_previous: Option<dab::Multiplex>,
    dab_tune_started: Option<Instant>,
    dab_first_mot_frag_logged: bool,
    dab_first_slide_logged: bool,
    resampler: dab::Resampler,
    stereo: bool,
    last_dab_audio: Instant,
    pcm: mpsc::Sender<AudioFrame>,
    frame: [i16; FRAME_SAMPLES],
    used: usize,
    next_read: Instant,
    next_metrics: Instant,
    last_samples: Instant,
    fm_resume_from: Option<[i16; 2]>,
    /// Whether the last attempt on an ensemble delivered audio quickly.
    dab_quick: std::collections::HashMap<u32, bool>,
    iq_secondary: Vec<Complex32>,
    active_fm_gain: f32,
    active_dab_gain: f32,
    saturation_since: Option<Instant>,
    dab_saturation_since: Option<Instant>,
}

impl Radio {
    fn run(mut self, mut commands: mpsc::Receiver<Command>) {
        let mut iq = vec![Complex32::default(); 65_536];
        crate::rt::live_audio();
        let app = self.app.clone();
        let mut block = Instant::now();
        self.startup(|| !commands.is_empty() || app.has_pending_tune());
        while !self.app.closing.load(Relaxed) {
            let gap = block.elapsed().as_micros() as u64;
            app.mix.probe.rf_gap_us.fetch_max(gap, Relaxed);
            block = Instant::now();
            if let Some(source) = &self.source {
                let overflows = source.rx_stats().overflows;
                app.mix.probe.overflows.store(overflows, Relaxed);
            }
            if let Some(job) = self.app.take_pending_tune() {
                self.execute_pending_tune(job);
            } else if let Ok(command) = commands.try_recv() {
                command(&mut self);
            }
            if self
                .parked
                .as_ref()
                .is_some_and(|parked| parked.since.elapsed() > PARK_LIMIT)
            {
                self.parked = None;
            }
            // Only the worker and active request/stream handles retain the app.
            if Arc::strong_count(&self.app) == 1 {
                break;
            }
            if self.dab_session.is_some() {
                if let Err(error) = self.receive_dab(&mut iq) {
                    self.dab_failed(error);
                }
            } else if let Err(error) = self
                .follow_tick(Instant::now(), || {
                    !commands.is_empty() || app.has_pending_tune()
                })
                .and_then(|_| self.receive(&mut iq))
            {
                tracing::warn!("FM alıcısı: {error:#}");
                self.source = None;
                self.stop_live();
                self.parked = None;
                let mut state = self.app.lock();
                state.hardware.state = "error";
                state.hardware.warning = Some(error.to_string());
                state.dab = App::initial_dab(&state.hardware, self.app.decoder.is_some());
                self.app.emit("dab_update", &state.dab);
                self.app.emit("hardware_status", &state.hardware);
            }
        }
        let _ = self.app.take_pending_tune();
        self.stop_live();
    }

    fn execute_pending_tune(&mut self, job: PendingTune) {
        let seq = job.seq;
        let app = self.app.clone();
        let superseded = move || app.tune_superseded(seq);
        let mut trace = TuneTrace::new(
            job.requested,
            match &job.target {
                TuneCommand::Fixed(tune) => format!(
                    "{} {}{}",
                    tune.band.key(),
                    tune.freq_khz,
                    tune.service_id
                        .as_deref()
                        .map_or(String::new(), |id| format!("/{id}"))
                ),
                TuneCommand::Unified(id) => id.clone(),
            },
        );
        trace.mark(Stage::Started);
        if superseded() {
            trace.log_silent("yeni istek geldi");
            let _ = job.reply.send(Err(TuneError::Superseded));
            return;
        }
        self.trace = Some(trace);
        let generation = self.app.mix.clear.load(Relaxed);
        let result = match job.target {
            TuneCommand::Fixed(tune) => {
                let res = self.tune_fixed_with_cancel(tune, &superseded);
                if res.is_ok() {
                    self.follow = None;
                }
                if !superseded() {
                    self.follow_state();
                }
                res
            }
            TuneCommand::Unified(id) => self.tune_group(&id, &superseded),
        };
        let reply = match result {
            Ok(tuned) => {
                if superseded() {
                    Err(TuneError::Superseded)
                } else {
                    self.app.route_playback(job.local);
                    Ok(tuned)
                }
            }
            Err(_) if superseded() => Err(TuneError::Superseded),
            Err(error) => Err(TuneError::Conflict(error)),
        };
        let outcome = match &reply {
            Ok(_) => None,
            Err(TuneError::Superseded) => Some("yeni istek geldi"),
            Err(TuneError::Conflict(_)) => Some("hata"),
        };
        let _ = job.reply.send(reply);
        let Some(mut trace) = self.trace.take() else {
            return;
        };
        trace.mark(Stage::Replied);
        let now = self.app.mix.clear.load(Relaxed);
        match outcome {
            Some(outcome) => trace.log_silent(outcome),
            None if now == generation => trace.log_silent("zaten çalıyor"),
            None => self.app.tune_trace.answered(now, trace),
        }
    }

    fn mark(&mut self, stage: Stage) {
        if let Some(trace) = &mut self.trace {
            trace.mark(stage);
        }
    }

    fn mark_path(&mut self, path: &'static str) {
        if let Some(trace) = &mut self.trace {
            trace.path = path;
        }
    }

    /// Keeps the decoder of a multiplex that is no longer being listened to.
    fn park(&mut self, session: DabSession, mux: Option<dab::Multiplex>) {
        if let DabSession::Pipe(pipe) = session {
            if pipe.can_resume() {
                self.parked = Some(Parked {
                    pipe,
                    mux,
                    since: Instant::now(),
                });
            }
        }
    }

    fn receive(&mut self, iq: &mut [Complex32]) -> Result<()> {
        let Some(source) = &mut self.source else {
            std::thread::sleep(Duration::from_millis(5));
            return Ok(());
        };
        if self.fm.is_none() {
            std::thread::sleep(Duration::from_millis(5));
            return Ok(());
        }
        if !source.realtime() {
            if let Some(wait) = self.next_read.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait.min(Duration::from_millis(5)));
                return Ok(());
            }
            self.next_read = self
                .next_read
                .max(Instant::now() - Duration::from_millis(30))
                + Duration::from_millis(5);
        }
        let wideband = self.ddc.is_some();
        let length = if wideband {
            if source.realtime() {
                iq.len()
            } else {
                (WIDE_FM_RATE as usize / 200).min(iq.len())
            }
        } else if source.realtime() {
            16_384.min(iq.len())
        } else {
            source.fm_rate() as usize / 200
        };
        if !wideband && self.iq_secondary.len() < length {
            self.iq_secondary.resize(length, Complex32::default());
        }
        let (count, dual) = if wideband {
            (source.read(&mut iq[..length])?, false)
        } else {
            source.read_dual(&mut iq[..length], &mut self.iq_secondary[..length])?
        };
        if count == 0 {
            ensure!(
                self.last_samples.elapsed() < Duration::from_secs(2),
                "UHD IQ örneği göndermiyor"
            );
            return Ok(());
        }
        self.last_samples = Instant::now();
        self.process_fm_iq(&iq[..count], dual)
    }

    fn process_fm_iq(&mut self, samples: &[Complex32], dual: bool) -> Result<()> {
        let Some(fm) = &mut self.fm else {
            return Ok(());
        };
        let generation = self.app.mix.clear.load(Relaxed);
        let mut on_sample = |sample: [f32; 2]| {
            self.frame[self.used..self.used + 2].copy_from_slice(
                &sample.map(|value| (value.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16),
            );
            self.used += 2;
            if self.used == FRAME_SAMPLES {
                if let Some(tail) = self.fm_resume_from.take() {
                    for (i, pair) in self.frame.chunks_exact_mut(2).take(480).enumerate() {
                        let weight = i as f32 / 479.0;
                        for (sample, last) in pair.iter_mut().zip(tail) {
                            *sample = (f32::from(last) * (1.0 - weight)
                                + f32::from(*sample) * weight)
                                as i16;
                        }
                    }
                }
                if self.pcm.try_send((generation, Band::Fm, self.frame)).is_err() {
                    self.app.mix.probe.pcm_dropped.fetch_add(1, Relaxed);
                }
                self.used = 0;
            }
        };
        if let Some(ddc) = &mut self.ddc {
            let (peak, clip) = ddc.process(samples, &mut self.decimated_iq);
            fm.process_decimated(&self.decimated_iq, peak, clip, &mut on_sample);
        } else if dual {
            fm.process_dual(samples, &self.iq_secondary[..samples.len()], &mut on_sample);
        } else {
            fm.process(samples, &mut on_sample);
        }

        let Some(source) = &mut self.source else {
            return Ok(());
        };
        let wideband = self.ddc.is_some();
        if let Some(pending) = &mut self.gain_search {
            let (reading, snr) = fm.snr_reading();
            let action = pending.search.update(reading, snr, fm.adc_peak());
            if let Action::Set(gain) | Action::Done(gain, _) = action {
                if gain != self.active_fm_gain {
                    source.gain(gain, false)?;
                    self.active_fm_gain = gain;
                }
            }
            if let Action::Done(gain_db, snr_db) = action {
                self.app.lock().db.save_channel_gain(
                    &pending.key,
                    pending.freq_khz,
                    gain_db,
                    snr_db,
                )?;
                tracing::info!(
                    freq_khz = pending.freq_khz,
                    gain_db,
                    snr_db,
                    adc_peak = fm.adc_peak(),
                    elapsed_ms = pending.since.elapsed().as_millis(),
                    "Kanal otomatik kazanç çalarken belirlendi"
                );
                self.gain_search = None;
            }
        }
        // Anti-saturation guard for per-channel auto gain: step down if ADC approaches full scale.
        if source.realtime() && self.gain_search.is_none() && fm.adc_peak() > 0.90 {
            let since = *self.saturation_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= Duration::from_millis(250) {
                let (mode, freq, serial) = {
                    let state = self.app.lock();
                    (
                        state.settings.rf_gain_mode,
                        state.tuned.freq_khz,
                        state.hardware.serial.clone().unwrap_or_default(),
                    )
                };
                if mode == GainMode::ChannelAuto && self.active_fm_gain > 10.0 {
                    let next = (self.active_fm_gain - 3.0).max(10.0);
                    if source.gain(next, false).is_ok() {
                        self.active_fm_gain = next;
                        let snr = fm.metrics(next, Some(next), 0, 0).snr_db;
                        let key = gain_cache_key(&serial, wideband);
                        let _ = self
                            .app
                            .lock()
                            .db
                            .save_channel_gain(&key, freq, next, snr);
                        tracing::info!(
                            freq_khz = freq,
                            gain_db = next,
                            wideband,
                            "ADC doygunluk koruması: kazanç düşürüldü"
                        );
                    }
                }
                self.saturation_since = Some(Instant::now());
            }
        } else {
            self.saturation_since = None;
        }

        if Instant::now() < self.next_metrics {
            return Ok(());
        }
        self.next_metrics = Instant::now() + Duration::from_millis(500);
        let actual_gain = source.actual_gain();
        let fm_underruns = self.app.mix.fm_underruns.load(Relaxed);
        let mac_underruns = self.app.mix.mac_underruns.load(Relaxed);
        let metrics = {
            let state = self.app.lock();
            let nominal_gain = match state.settings.rf_gain_mode {
                GainMode::HwAgc => 0.0,
                GainMode::ChannelAuto => self.active_fm_gain,
                GainMode::Manual => state.settings.rf_gain_db,
            };
            fm.metrics(nominal_gain, actual_gain, fm_underruns, mac_underruns)
        };
        self.app.emit("signal_metrics", metrics.quantized());
        let rds = fm.rds().clone();
        self.update_fm_rds(rds, metrics.snr_db, metrics.stereo)
    }

    pub(crate) fn update_fm_rds(&mut self, rds: RdsState, snr_db: f32, stereo: bool) -> Result<()> {
        let mut state = self.app.lock();
        let mut display = rds.clone();
        display.ps = display.ps.filter(|ps| crate::rds::valid_ps(ps));
        let same_program =
            display.pi.is_none() || state.rds.pi.is_none() || display.pi == state.rds.pi;
        if same_program {
            display.pi = display.pi.or_else(|| state.rds.pi.clone());
            display.ps = display.ps.or_else(|| state.rds.ps.clone());
        }
        let rds_changed = display != state.rds;
        if rds_changed {
            state.rds = display;
            emit_rds(&self.app, &state);
        }
        if rds_changed || stereo != self.stereo {
            self.stereo = stereo;
            if let (Some(id), true) = (&state.tuned.station_id, rds.locked) {
                if let Some(mut station) = state.db.station(id)? {
                    let previous = station.clone();
                    station.apply_rds(&state.rds);
                    station.stereo = stereo;
                    if station != previous {
                        station.signal_db = snr_db;
                        station.heard();
                        state.db.edit(&station)?;
                        self.app.emit("station_updated", station);
                    }
                }
            }
        }
        Ok(())
    }

    fn stop_live(&mut self) {
        self.clear_live();
        if let Some(source) = &mut self.source {
            if let Err(error) = source.idle() {
                tracing::warn!("{error:#}");
            }
        }
        self.streaming_dab = None;
    }

    fn clear_live(&mut self) {
        self.clear_live_inner(true);
    }

    fn clear_live_inner(&mut self, clear_dab_visual: bool) {
        let mux = self.last_dab_mux.take().map(|(_, mux)| mux);
        if let Some(session) = self.dab_session.take() {
            self.park(session, mux);
        }
        self.gain_search = None;
        self.app.mix.dab.store(false, Relaxed);
        self.app.mix.fm_reserve_ms.store(0, Relaxed);
        self.app.mix.fm_probing.store(false, Relaxed);
        self.fm_resume_from = None;
        self.fm = None;
        self.ddc = None;
        self.used = 0;
        self.app.mix.reset();
        let mut state = self.app.lock();
        let old_temp = state.temporary_slide.take();
        logo::remove(&self.app.logos, old_temp.as_deref());
        if state.tuned.playing {
            state.tuned.playing = false;
            state.tuned.active_source = None;
            self.app.emit("tuned", &state.tuned);
        }
        if clear_dab_visual && state.dab.service_id.is_some() {
            state.dab = DabState {
                available: state.dab.available,
                weak_signal: state.dab.weak_signal,
                message: state.dab.message.take(),
                ..Default::default()
            };
            self.app.emit("dab_update", &state.dab);
        }
    }

    fn start_live(&mut self, freq: u32, settings: &Settings) -> Result<()> {
        self.configure_fm(freq, settings)?;
        self.app.mix.reset();
        Ok(())
    }

    fn use_wideband_live(&self, _settings: &Settings) -> bool {
        // Live FM stays narrowband (2.048 MS/s, 32.768 MHz MCR, +300 kHz LO offset) to avoid
        // saturating macOS USB 3 / IOKit under competing system load and to eliminate MCR switches
        // between live FM and DAB+. Wideband 25.6 MS/s is activated only during active scans.
        false
    }

    fn can_wideband_scan(&self, settings: &Settings) -> bool {
        !settings.fm_diversity
            && self.source.as_ref().is_some_and(|s| {
                s.supports_wideband() && (s.realtime() || cfg!(not(debug_assertions)))
            })
    }

    fn apply_fm_gain(&mut self, freq: u32, settings: &Settings, force_optimize: bool) -> Result<bool> {
        let wideband = self.use_wideband_live(settings);
        self.gain_search = None;
        let (cache_key, cached, nearest) = {
            let state = self.app.lock();
            let serial = state.hardware.serial.clone().unwrap_or_default();
            let key = gain_cache_key(&serial, wideband);
            let cached = if force_optimize {
                None
            } else {
                state.db.channel_gain(&key, freq)?
            };
            let nearest = state.db.nearest_channel_gain(&key, freq)?;
            (key, cached, nearest)
        };
        let source = self
            .source
            .as_deref_mut()
            .ok_or_else(|| anyhow!("FM alıcısı kullanılamıyor"))?;
        let mut optimized = false;
        match settings.rf_gain_mode {
            GainMode::HwAgc => {
                source.gain(settings.rf_gain_db, true)?;
                self.active_fm_gain = settings.rf_gain_db;
            }
            GainMode::Manual => {
                source.gain(settings.rf_gain_db, false)?;
                self.active_fm_gain = settings.rf_gain_db;
            }
            GainMode::ChannelAuto => {
                if !source.realtime() {
                    source.gain(settings.rf_gain_db, false)?;
                    self.active_fm_gain = settings.rf_gain_db;
                } else if let Some(gain) = cached {
                    source.gain(gain, false)?;
                    self.active_fm_gain = gain;
                } else if !force_optimize && !wideband {
                    // First visit: play at once, look for a better gain while listening.
                    let search = GainSearch::new(nearest.unwrap_or(DEFAULT_GAIN_DB));
                    source.gain(search.gain(), false)?;
                    self.active_fm_gain = search.gain();
                    self.gain_search = Some(PendingGain {
                        search,
                        key: cache_key,
                        freq_khz: freq,
                        since: Instant::now(),
                    });
                } else {
                    source.set_dual_rx(false)?;
                    let opt = if wideband {
                        optimize_wideband_fm_gain(source, freq)?
                    } else {
                        dsp::optimize_fm_gain(source, freq)?
                    };
                    self.active_fm_gain = opt.gain_db;
                    optimized = true;
                    self.app
                        .lock()
                        .db
                        .save_channel_gain(&cache_key, freq, opt.gain_db, opt.snr_db)?;
                    tracing::info!(
                        freq_khz = freq,
                        gain_db = opt.gain_db,
                        snr_db = opt.snr_db,
                        adc_peak = opt.adc_peak,
                        wideband,
                        "Kanal otomatik kazanç belirlendi"
                    );
                }
            }
        }
        self.saturation_since = None;
        Ok(optimized)
    }

    fn configure_fm(&mut self, freq: u32, settings: &Settings) -> Result<()> {
        let wideband = self.use_wideband_live(settings);
        self.streaming_dab = None;
        if wideband || !settings.fm_diversity {
            if let Some(source) = self.source.as_deref_mut() {
                source.set_rx_input(0, "RX2")?;
            }
        }
        self.apply_fm_gain(freq, settings, false)?;
        let source = self
            .source
            .as_mut()
            .ok_or_else(|| anyhow!("FM alıcısı kullanılamıyor"))?;
        if wideband {
            source.set_dual_rx(false)?;
            let rate = source.configure_with_offset(
                WIDE_FM_CENTER_KHZ,
                WIDE_FM_RATE,
                WIDE_FM_LO_OFFSET_HZ,
            )?;
            let ddc_rate = rate / WIDE_FM_DECIM as u32;
            match &mut self.ddc {
                Some(ddc) => ddc.retarget(freq),
                None => self.ddc = Some(WidebandDdc::new(WIDE_FM_CENTER_KHZ, freq, rate)),
            }
            self.fm = Some(Fm::new(freq, settings.deemphasis_us, ddc_rate));
        } else {
            let dual = settings.fm_diversity && source.rx_channels() >= 2;
            source.set_dual_rx(dual)?;
            let rate = source.configure_with_offset(freq, source.fm_rate(), FM_LO_OFFSET_HZ)?;
            // Re-apply gain after dual-RX transition since stream channel count may have changed.
            if dual {
                let agc = settings.rf_gain_mode == GainMode::HwAgc;
                source.gain(self.active_fm_gain, agc)?;
            }
            self.ddc = None;
            self.fm = Some(Fm::new(freq, settings.deemphasis_us, rate));
        }
        self.mark(Stage::Tuned);
        self.stereo = false;
        self.last_samples = Instant::now();
        self.next_read = Instant::now();
        self.used = 0;
        Ok(())
    }

    pub fn tune(&mut self, tune: Tune) -> Result<TunedState> {
        let result = self.tune_fixed_with_cancel(tune, || false);
        if result.is_ok() {
            self.follow = None;
        }
        self.follow_state();
        result
    }

    fn tune_fixed_with_cancel(
        &mut self,
        mut tune: Tune,
        pending: impl Fn() -> bool,
    ) -> Result<TunedState> {
        if pending() {
            return Err(anyhow!("superseded"));
        }
        if tune.band == Band::Dab {
            tune.service_id = tune
                .service_id
                .as_deref()
                .map(dab_service_id)
                .transpose()?
                .map(|id| format!("{id:04X}"));
        }
        let (previous, settings, station_id, service_id) = {
            let state = self.app.lock();
            let station = if let Some(id) = tune.station_id.as_deref() {
                let station = state
                    .db
                    .station(id)?
                    .ok_or_else(|| anyhow!("İstasyon bulunamadı"))?;
                ensure!(
                    station.band == tune.band
                        && station.freq_khz == tune.freq_khz
                        && tune
                            .service_id
                            .as_ref()
                            .is_none_or(|service| Some(service) == station.service_id.as_ref()),
                    "İstasyon ve frekans uyuşmuyor"
                );
                Some(station)
            } else {
                state
                    .db
                    .at_frequency(tune.band, tune.freq_khz, tune.service_id.as_deref())?
            };
            (
                state.tuned.clone(),
                state.settings.clone(),
                station.as_ref().map(|station| station.id.clone()),
                tune.service_id
                    .or_else(|| station.and_then(|station| station.service_id)),
            )
        };
        if pending() {
            return Err(anyhow!("superseded"));
        }
        if tune.band == Band::Fm {
            self.clear_live();
            let result = self
                .start_live(tune.freq_khz, &settings)
                .and_then(|()| self.commit_fm(tune.freq_khz, station_id));
            if result.is_err() && !pending() {
                self.restore(&previous, &settings);
            }
            result
        } else {
            let id = service_id
                .as_deref()
                .map(dab_service_id)
                .transpose()?
                .ok_or_else(|| anyhow!("DAB+ için servis kimliği gerekli"))?;
            self.check_dab(tune.freq_khz)?;
            match self.acquire_dab(
                tune.freq_khz,
                id,
                &settings,
                Duration::from_secs(7),
                Acquire::Tune,
                &pending,
            ) {
                Ok(tuned) => Ok(tuned),
                Err(error) => {
                    if !pending() {
                        self.set_dab_signal_status(false, true, Some(dab_weak_message(&error)));
                        self.restore(&previous, &settings);
                    }
                    Err(error)
                }
            }
        }
    }

    fn commit_fm(&self, freq_khz: u32, station_id: Option<String>) -> Result<TunedState> {
        let mut state = self.app.lock();
        let mut rds = RdsState {
            freq_khz,
            ..Default::default()
        };
        if let Some(id) = &station_id {
            if let Some(station) = state.db.station(id)? {
                rds.pi = station.rds_pi;
                rds.ps = station.rds_ps.filter(|ps| !ps.trim().is_empty());
            }
        }
        state.tuned = TunedState {
            band: Band::Fm,
            freq_khz,
            service_id: None,
            station_id,
            playing: true,
            active_source: Some(Band::Fm),
        };
        state.rds = rds;
        self.app.emit("tuned", &state.tuned);
        emit_rds(&self.app, &state);
        Ok(state.tuned.clone())
    }

    fn restore(&mut self, previous: &TunedState, settings: &Settings) {
        if previous.playing && !self.app.closing.load(Relaxed) {
            if previous.band == Band::Dab {
                if let Some(id) = previous
                    .service_id
                    .as_deref()
                    .and_then(|id| dab_service_id(id).ok())
                {
                    match self.start_dab(previous.freq_khz, id, settings, Duration::from_secs(7)) {
                        Ok(_) => return,
                        Err(error) if self.follow.is_some() => {
                            self.dab_failed(error);
                            return;
                        }
                        Err(error) => tracing::debug!("DAB+ yayını yeniden açılamadı: {error:#}"),
                    }
                }
            } else if self.start_live(previous.freq_khz, settings).is_ok()
                && self
                    .commit_fm(previous.freq_khz, previous.station_id.clone())
                    .is_ok()
            {
                return;
            }
        }
        self.stop_live();
    }

    fn check_dab(&self, freq: u32) -> Result<()> {
        ensure!(
            dab::CHANNELS.contains(&freq),
            "Geçersiz DAB+ Band III kanal frekansı"
        );
        if App::mock_dab(&self.app.lock().hardware) {
            return Ok(());
        }
        ensure!(self.app.decoder.is_some(), dab::NO_DECODER);
        ensure!(
            App::dab_hardware(&self.app.lock().hardware),
            dab::NO_HARDWARE
        );
        Ok(())
    }

    fn set_dab_signal_status(
        &self,
        available: bool,
        weak_signal: bool,
        message: Option<String>,
    ) {
        let mut state = self.app.lock();
        if state.dab.available != available
            || state.dab.weak_signal != weak_signal
            || state.dab.message != message
        {
            state.dab.available = available;
            state.dab.weak_signal = weak_signal;
            state.dab.message = message;
            self.app.emit("dab_update", &state.dab);
        }
    }

    fn apply_dab_gain(
        &mut self,
        freq: u32,
        settings: &Settings,
        force_optimize: bool,
    ) -> Result<(f32, bool, Option<f32>)> {
        let (serial, cached) = {
            let state = self.app.lock();
            let serial = state.hardware.serial.clone().unwrap_or_default();
            let cached = if force_optimize {
                None
            } else {
                state.db.dab_ensemble_gain(&serial, freq)?
            };
            (serial, cached)
        };
        let source = self.source.as_deref_mut().context(dab::NO_HARDWARE)?;
        source.set_dual_rx(false)?;
        self.dab_saturation_since = None;
        match settings.dab_gain_mode {
            GainMode::HwAgc => {
                if let Some(saved) = cached {
                    source.set_rx_input(saved.rx_channel, &saved.antenna)?;
                }
                source.gain(settings.dab_gain_db, true)?;
                self.active_dab_gain = settings.dab_gain_db;
                Ok((settings.dab_gain_db, false, None))
            }
            GainMode::Manual => {
                if let Some(saved) = cached {
                    source.set_rx_input(saved.rx_channel, &saved.antenna)?;
                }
                source.gain(settings.dab_gain_db, false)?;
                self.active_dab_gain = settings.dab_gain_db;
                Ok((settings.dab_gain_db, false, None))
            }
            GainMode::ChannelAuto => {
                if !source.realtime() {
                    source.gain(settings.dab_gain_db, false)?;
                    self.active_dab_gain = settings.dab_gain_db;
                    Ok((settings.dab_gain_db, false, None))
                } else if let Some(saved) = cached {
                    source.set_rx_input(saved.rx_channel, &saved.antenna)?;
                    source.gain(saved.gain_db, false)?;
                    self.active_dab_gain = saved.gain_db;
                    Ok((saved.gain_db, true, None))
                } else {
                    let opt = dab::spectrum::optimize_dab_gain(source, freq)?;
                    self.active_dab_gain = opt.gain_db;
                    self.app.lock().db.save_dab_ensemble_gain(
                        &serial,
                        freq,
                        opt.rx_channel,
                        opt.antenna,
                        opt.gain_db,
                        opt.margin_db,
                    )?;
                    tracing::info!(
                        freq_khz = freq,
                        rx_channel = opt.rx_channel,
                        antenna = opt.antenna,
                        gain_db = opt.gain_db,
                        margin_db = opt.margin_db,
                        adc_peak = opt.adc_peak,
                        adc_clip_pct = opt.adc_clip_pct,
                        "DAB+ ensemble otomatik kazanç belirlendi"
                    );
                    Ok((opt.gain_db, false, Some(opt.margin_db)))
                }
            }
        }
    }

    fn open_dab_session(
        &mut self,
        freq: u32,
        id: Option<u32>,
        settings: &Settings,
    ) -> Result<DabSession> {
        self.check_dab(freq)?;
        if App::mock_dab(&self.app.lock().hardware) {
            return Ok(DabSession::Mock(dab::mock::MockSession::new(
                self.app.mock_dab_signal.clone(),
                freq,
                id,
            )));
        }
        self.apply_dab_gain(freq, settings, false)?;
        self.source
            .as_deref_mut()
            .context(dab::NO_HARDWARE)?
            .configure(freq, dab::RATE)?;
        self.mark(Stage::Tuned);
        let path = self.app.decoder.as_ref().expect("welle-cli path");
        let source = self.source.as_deref_mut().context(dab::NO_HARDWARE)?;
        let pipe = dab::PipeSession::open(path, source, freq, id)?;
        self.streaming_dab = Some(freq);
        Ok(DabSession::Pipe(Box::new(pipe)))
    }

    fn start_dab(
        &mut self,
        freq: u32,
        id: u32,
        settings: &Settings,
        timeout: Duration,
    ) -> Result<TunedState> {
        self.acquire_dab(freq, id, settings, timeout, Acquire::Tune, || false)
    }

    fn acquire_dab(
        &mut self,
        freq: u32,
        id: u32,
        settings: &Settings,
        timeout: Duration,
        mode: Acquire,
        pending: impl Fn() -> bool,
    ) -> Result<TunedState> {
        let started = Instant::now();
        let handoff = mode == Acquire::Handoff;
        if pending() {
            return Err(anyhow!("superseded"));
        }
        let previous = self.app.lock().tuned.clone();
        if previous.playing
            && previous.band == Band::Dab
            && previous.freq_khz == freq
            && previous
                .service_id
                .as_deref()
                .and_then(|sid| dab_service_id(sid).ok())
                == Some(id)
        {
            return Ok(previous);
        }
        // (decoder, its last ensemble, IQ is still flowing)
        let mut existing = None;
        match self.dab_session.take() {
            Some(DabSession::Pipe(pipe)) if pipe.freq_khz() == freq => {
                let mux = self.last_dab_mux.take().map(|(_, mux)| mux);
                existing = Some((pipe, mux, self.streaming_dab == Some(freq)));
            }
            // Leaving this multiplex: clear_live_inner parks it.
            other => self.dab_session = other,
        }
        if existing.is_none() {
            if let Some(parked) = self.parked.take_if(|p| p.pipe.freq_khz() == freq) {
                // A superseded request left it a moment ago. UHD still holds the gap.
                let live = !handoff
                    && self.streaming_dab == Some(freq)
                    && parked.since.elapsed() < Duration::from_millis(250);
                existing = Some((parked.pipe, parked.mux, live));
            }
        }
        let was_live = existing.as_ref().is_some_and(|(_, _, live)| *live);
        let sid_hex = format!("{id:04X}");
        if !handoff {
            self.clear_live_inner(false);
            // Immediately surface any cached MOT slide/DLS for the target DAB+
            // station so the UI never flashes blank while acquiring audio.
            let mut state = self.app.lock();
            if let Ok(Some(cached)) = state
                .db
                .at_frequency(Band::Dab, freq, Some(&sid_hex))
            {
                let cached_slide = (cached.logo_source == "dab_mot")
                    .then(|| cached.logo_url.clone())
                    .flatten()
                    .filter(|url| logo::exists(&self.app.logos, Some(url)));
                state.dab = DabState {
                    available: true,
                    ensemble: cached.ensemble.clone(),
                    label: Some(cached.name.clone()),
                    service_id: cached.service_id.clone(),
                    dls: cached.dab_dls.clone(),
                    slideshow_url: cached_slide,
                    dominant_color: Some(cached.dominant_color.clone()),
                    accent_color: Some(cached.accent_color.clone()),
                    ..Default::default()
                };
                self.app.emit("dab_update", &state.dab);
            } else if state.dab.service_id.is_some() {
                state.dab = DabState {
                    available: state.dab.available,
                    message: state.dab.message.take(),
                    ..Default::default()
                };
                self.app.emit("dab_update", &state.dab);
            }
        }
        let mock = App::mock_dab(&self.app.lock().hardware);
        let mut used_cached_gain = false;
        if handoff && !mock {
            let (gain_db, from_cache, measured_margin) = self.apply_dab_gain(freq, settings, false)?;
            used_cached_gain = from_cache;
            let source = self.source.as_deref_mut().context(dab::NO_HARDWARE)?;
            let mut margin_db = match measured_margin {
                Some(margin) => margin,
                None => dab::spectrum::probe_db(source, freq)?,
            };
            let floor_db = self.follow.as_ref().expect("FM follow").spectrum_floor_db();
            // If a cached gain yields a weak OFDM shoulder (e.g. antenna moved), re-optimize once.
            if margin_db < floor_db
                && used_cached_gain
                && settings.dab_gain_mode == GainMode::ChannelAuto
                && started.elapsed() + Duration::from_millis(900) < timeout
            {
                let serial = self
                    .app
                    .lock()
                    .hardware
                    .serial
                    .clone()
                    .unwrap_or_default();
                let _ = self.app.lock().db.clear_dab_ensemble_gain(&serial, freq);
                let (_, _, fresh_margin) = self.apply_dab_gain(freq, settings, true)?;
                used_cached_gain = false;
                if let Some(margin) = fresh_margin {
                    margin_db = margin;
                }
            }
            // The sweep used up the reserve. The next trial starts with the new input and gain.
            ensure!(
                started.elapsed() < timeout / 2,
                "DAB+ kazancı yenilendi ({freq} kHz, {margin_db:.1} dB)"
            );
            tracing::info!(
                freq_khz = freq,
                gain_db,
                margin_db,
                floor_db,
                "DAB+ spektrum yoklaması"
            );
            if margin_db < floor_db {
                self.set_dab_signal_status(
                    false,
                    true,
                    Some(format!(
                        "DAB+ sinyali zayıf ({margin_db:.1} dB) — anten konumunu kontrol edin"
                    )),
                );
                return Err(anyhow!("DAB+ OFDM bloğu çok zayıf ({freq} kHz)"));
            }
        } else if !mock && !was_live {
            let (gain_db, from_cache, _) = self.apply_dab_gain(freq, settings, false)?;
            used_cached_gain = from_cache;
            if mode == Acquire::Direct {
                // A stored antenna or gain may no longer fit. That costs 40 ms to notice here,
                // and the whole time limit in the decoder.
                let source = self.source.as_deref_mut().context(dab::NO_HARDWARE)?;
                let margin_db = dab::spectrum::probe_db(source, freq)?;
                ensure!(
                    margin_db >= following::MIN_DAB_MARGIN_DB,
                    "DAB+ sinyali zayıf ({freq} kHz, {gain_db} dB kazançla {margin_db:.1} dB)"
                );
            }
        }
        let mut latest = dab::Multiplex::default();
        let mut session = None;
        if let Some((mut pipe, mux, live)) = existing {
            // The existing decoder keeps its ensemble. Service-tagged frames prevent
            // old PCM from being played.
            let usable = if live {
                pipe.select(id)
            } else {
                let source = self.source.as_deref_mut().context(dab::NO_HARDWARE)?;
                match pipe.resume(source, id) {
                    Ok(()) => true,
                    Err(error) => {
                        tracing::debug!("Bekleyen DAB+ çözücü sürdürülemedi: {error:#}");
                        false
                    }
                }
            };
            if usable {
                self.streaming_dab = Some(freq);
                self.mark(Stage::Tuned);
                self.mark_path(if live { "dab-sicak" } else { "dab-park" });
                // The service list is known. Do not wait for the next report to use it.
                if let Some(mux) = mux.filter(|mux| mux.services.iter().any(|s| s.id == id)) {
                    latest = dab::Multiplex {
                        selected: true,
                        selected_service_id: id,
                        locked: None,
                        ..mux
                    };
                }
                session = Some(DabSession::Pipe(pipe));
            }
        }
        let mut session = match session {
            Some(session) => session,
            None => {
                self.mark_path("dab-soguk");
                self.open_dab_session(freq, Some(id), settings)?
            }
        };
        self.mark(Stage::Decoder);
        let started = if mode == Acquire::Tune { Instant::now() } else { started };
        let tune_started = Instant::now();
        let mut iq = vec![Complex32::default(); 16_384];
        let mut pending_texts: Vec<(Option<u32>, String)> = Vec::new();
        let mut pending_slides: Vec<(Option<u32>, Vec<u8>)> = Vec::new();
        let mut first_mot_frag_ms: Option<u128> = None;
        let mut first_pcm = None;
        let mut initial_audio = Vec::new();
        let mut ready_seconds = 0.0;
        let mut stereo = false;
        'acquire: while started.elapsed() < timeout && !self.app.closing.load(Relaxed) && !pending() {
            let source = self.source.as_deref_mut().context(dab::NO_HARDWARE)?;
            session.feed(source, &mut iq)?;
            while let Some(event) = session.event()? {
                match event {
                    dab::Event::Multiplex(mux) => {
                        // In short trials, return the tuner early when a weak
                        // multiplex repeatedly supplies only uncorrectable MSC.
                        if handoff
                            && mux.selected
                            && mux.snr.is_some_and(|snr| snr <= 7.0)
                            && mux.stats.rs_attempts >= 30
                            && mux.stats.rs_failed == mux.stats.rs_attempts
                            && mux.stats.aac_attempts == 0
                        {
                            return Err(anyhow!("DAB+ MSC blokları düzeltilemedi ({freq} kHz)"));
                        }
                        if mux.locked == Some(false) {
                            initial_audio.clear();
                            ready_seconds = 0.0;
                        }
                        latest = mux;
                    }
                    dab::Event::Text { service_id, text } => {
                        pending_texts.push((service_id, text));
                        continue;
                    }
                    dab::Event::Slide { service_id, data } => {
                        pending_slides.push((service_id, data));
                        continue;
                    }
                    dab::Event::MotProgress {
                        service_id,
                        progress,
                    } => {
                        if (service_id.is_none() || service_id == Some(id))
                            && first_mot_frag_ms.is_none()
                        {
                            let ms = tune_started.elapsed().as_millis();
                            first_mot_frag_ms = Some(ms);
                            tracing::info!(
                                freq_khz = freq,
                                service_id = %sid_hex,
                                elapsed_ms = ms,
                                tid = progress.tid,
                                seg = progress.seg,
                                last = progress.last,
                                hdr = progress.hdr,
                                rx = progress.rx,
                                total = progress.total,
                                "DAB+ ilk MOT parçası"
                            );
                        }
                        continue;
                    }
                    dab::Event::Audio {
                        rate,
                        stereo: is_stereo,
                        pcm,
                    } => {
                        if pcm.is_empty() || rate == 0 {
                            continue;
                        }
                        self.mark(Stage::Pcm);
                        first_pcm.get_or_insert_with(|| tune_started.elapsed());
                        stereo = is_stereo;
                        // Newer than a report from before the frame lock.
                        latest.locked = None;
                        // Two 16-bit channels for both mono and stereo services.
                        ready_seconds += pcm.len() as f64 / (4.0 * f64::from(rate));
                        initial_audio.push((rate, pcm));
                    }
                    dab::Event::Fib(_) | dab::Event::Resumed => {
                        unreachable!("consumed by sidecar session")
                    }
                }
                // Decoded audio can arrive just before the report that describes it.
                if initial_audio.is_empty() || (handoff && ready_seconds < 0.26) {
                    continue;
                }
                if !latest.selected || latest.valid_fibs == 0 || latest.locked == Some(false) {
                    continue;
                }
                let Some(service) = latest.services.iter().find(|service| service.id == id) else {
                    continue;
                };
                if pending() {
                    break 'acquire;
                }
                let mux = &latest;
                let mut state = self.app.lock();
                let mut station = store_dab(&mut state.db, freq, mux, service)?;
                station.stereo = stereo;
                state.db.edit(&station)?;
                state.tuned = TunedState {
                    band: Band::Dab,
                    freq_khz: freq,
                    service_id: station.service_id.clone(),
                    station_id: Some(station.id.clone()),
                    playing: true,
                    active_source: Some(Band::Dab),
                };
                state.rds = RdsState {
                    freq_khz: freq,
                    ..Default::default()
                };
                let cached_slide = (station.logo_source == "dab_mot")
                    .then(|| station.logo_url.clone())
                    .flatten()
                    .filter(|url| logo::exists(&self.app.logos, Some(url)));
                state.dab = DabState {
                    available: true,
                    weak_signal: false,
                    message: None,
                    ensemble: station.ensemble.clone(),
                    label: Some(station.name.clone()),
                    service_id: station.service_id.clone(),
                    dls: station.dab_dls.clone(),
                    slideshow_url: cached_slide.clone(),
                    dominant_color: Some(station.dominant_color.clone()),
                    accent_color: Some(station.accent_color.clone()),
                };
                self.dab_session = Some(session);
                self.last_dab_mux = Some((freq, latest.clone()));
                if !was_live {
                    if first_pcm.is_some_and(|time| time <= QUICK_DAB_PCM) {
                        self.dab_quick.insert(freq, true);
                    } else {
                        self.dab_quick.remove(&freq);
                    }
                }
                self.fm = None;
                self.ddc = None;
                self.resampler = dab::Resampler::default();
                self.stereo = stereo;
                self.used = 0;
                self.last_dab_audio = Instant::now();
                self.dab_unlock_since = None;
                self.dab_metrics_previous = None;
                self.dab_tune_started = Some(tune_started);
                self.dab_first_mot_frag_logged = first_mot_frag_ms.is_some();
                self.dab_first_slide_logged = false;
                self.next_metrics = Instant::now();
                self.app.mix.dab.store(true, Relaxed);
                if !handoff {
                    self.app.mix.reset();
                }
                tracing::info!(
                    freq_khz = freq,
                    service_id = %sid_hex,
                    first_audio_ms = tune_started.elapsed().as_millis(),
                    cached_slide = cached_slide.is_some(),
                    "DAB+ servis kilidi ve ilk ses"
                );
                self.app.emit("tuned", &state.tuned);
                self.app.emit("dab_update", &state.dab);
                self.app.emit("station_updated", station);
                emit_rds(&self.app, &state);
                let tuned = state.tuned.clone();
                drop(state);
                for (rate, pcm) in initial_audio {
                    self.dab_pcm(rate, &pcm);
                }
                for (svc_id, text) in pending_texts {
                    if let Err(error) = self.dab_text_for(freq, svc_id, text) {
                        tracing::warn!("DAB+ metni kaydedilemedi: {error:#}");
                    }
                }
                for (svc_id, data) in pending_slides {
                    self.dab_slide_for(freq, svc_id, data);
                }
                return Ok(tuned);
            }
        }
        if pending() {
            // The next request is often for the same multiplex.
            self.park(session, (!latest.services.is_empty()).then_some(latest));
            return Err(anyhow!("superseded"));
        }
        if mode != Acquire::Tune && !latest.services.is_empty() {
            // It already knows the ensemble and the carrier offset: the next attempt is faster.
            self.park(session, Some(latest));
        }
        // A direct attempt is too short to blame the gain.
        if mode != Acquire::Direct
            && used_cached_gain
            && settings.dab_gain_mode == GainMode::ChannelAuto
        {
            let serial = self.app.lock().hardware.serial.clone().unwrap_or_default();
            let _ = self.app.lock().db.clear_dab_ensemble_gain(&serial, freq);
        }
        Err(anyhow!("DAB+ servisi alınamadı ({freq} kHz, {id:04X})"))
    }

    fn receive_dab(&mut self, iq: &mut [Complex32]) -> Result<()> {
        let len = 16_384.min(iq.len());
        let session = self.dab_session.as_mut().expect("DAB+ session");
        session.feed(
            self.source.as_deref_mut().expect("DAB+ receiver"),
            &mut iq[..len],
        )?;
        let (adc_peak, _adc_clip_pct) = session.adc_stats();
        if self
            .source
            .as_deref()
            .is_some_and(SdrSource::realtime)
            && adc_peak > 0.90
        {
            let since = *self.dab_saturation_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= Duration::from_millis(250) {
                let (mode, freq, serial) = {
                    let state = self.app.lock();
                    (
                        state.settings.dab_gain_mode,
                        state.tuned.freq_khz,
                        state.hardware.serial.clone().unwrap_or_default(),
                    )
                };
                if mode == GainMode::ChannelAuto && self.active_dab_gain > 16.0 {
                    let next = (self.active_dab_gain - 3.0).max(16.0);
                    if let Some(source) = self.source.as_deref_mut() {
                        if source.gain(next, false).is_ok() {
                            self.active_dab_gain = next;
                            let prev = self
                                .app
                                .lock()
                                .db
                                .dab_ensemble_gain(&serial, freq)
                                .ok()
                                .flatten();
                            let (rx_ch, ant, prev_margin) = prev.map_or(
                                (0, "RX2".to_owned(), 0.0),
                                |p| (p.rx_channel, p.antenna, p.margin_db),
                            );
                            let _ = self.app.lock().db.save_dab_ensemble_gain(
                                &serial,
                                freq,
                                rx_ch,
                                &ant,
                                next,
                                prev_margin,
                            );
                            tracing::info!(
                                freq_khz = freq,
                                gain_db = next,
                                adc_peak,
                                "DAB+ ADC doygunluk koruması: kazanç düşürüldü"
                            );
                        }
                    }
                }
                self.dab_saturation_since = Some(Instant::now());
            }
        } else {
            self.dab_saturation_since = None;
        }
        while let Some(event) = self.dab_session.as_mut().expect("DAB+ session").event()? {
            match event {
                dab::Event::Audio { rate, stereo, pcm } => {
                    let gap = self.last_dab_audio.elapsed().as_micros() as u64;
                    self.app.mix.probe.dab_gap_us.fetch_max(gap, Relaxed);
                    self.last_dab_audio = Instant::now();
                    self.dab_pcm(rate, &pcm);
                    if stereo != self.stereo {
                        let state = self.app.lock();
                        if let Some(id) = &state.tuned.station_id {
                            if let Some(mut station) = state.db.station(id)? {
                                station.stereo = stereo;
                                state.db.edit(&station)?;
                                self.app.emit("station_updated", station);
                            }
                        }
                        self.stereo = stereo;
                    }
                }
                dab::Event::Text { service_id, text } => {
                    let freq = self.app.lock().tuned.freq_khz;
                    self.dab_text_for(freq, service_id, text)?;
                }
                dab::Event::Slide { service_id, data } => {
                    let (freq, active_sid) = {
                        let state = self.app.lock();
                        (
                            state.tuned.freq_khz,
                            state
                                .tuned
                                .service_id
                                .as_deref()
                                .and_then(|sid| dab_service_id(sid).ok()),
                        )
                    };
                    if (service_id.is_none() || service_id == active_sid)
                        && !self.dab_first_slide_logged
                    {
                        self.dab_first_slide_logged = true;
                        let elapsed_ms = self
                            .dab_tune_started
                            .map_or(0, |t| t.elapsed().as_millis());
                        tracing::info!(
                            freq_khz = freq,
                            service_id = ?service_id,
                            elapsed_ms,
                            bytes = data.len(),
                            "DAB+ ilk tam MOT görseli alındı"
                        );
                    }
                    self.dab_slide_for(freq, service_id, data);
                }
                dab::Event::MotProgress {
                    service_id,
                    progress,
                } => {
                    if !self.dab_first_mot_frag_logged {
                        let (freq, active_sid) = {
                            let state = self.app.lock();
                            (
                                state.tuned.freq_khz,
                                state
                                    .tuned
                                    .service_id
                                    .as_deref()
                                    .and_then(|sid| dab_service_id(sid).ok()),
                            )
                        };
                        if service_id.is_none() || service_id == active_sid {
                            self.dab_first_mot_frag_logged = true;
                            let elapsed_ms = self
                                .dab_tune_started
                                .map_or(0, |t| t.elapsed().as_millis());
                            tracing::info!(
                                freq_khz = freq,
                                service_id = ?service_id,
                                elapsed_ms,
                                tid = progress.tid,
                                seg = progress.seg,
                                last = progress.last,
                                hdr = progress.hdr,
                                rx = progress.rx,
                                total = progress.total,
                                "DAB+ ilk MOT parçası"
                            );
                        }
                    }
                }
                dab::Event::Multiplex(mux) => {
                    if mux.locked == Some(false) {
                        self.dab_unlock_since.get_or_insert_with(Instant::now);
                    } else {
                        self.dab_unlock_since = None;
                    }
                    let mut state = self.app.lock();
                    let freq = state.tuned.freq_khz;
                    let mut changed = Vec::new();
                    for service in &mux.services {
                        let sid_hex = format!("{:04X}", service.id);
                        if state
                            .db
                            .at_frequency(Band::Dab, freq, Some(&sid_hex))?
                            .is_none()
                        {
                            changed.push(store_dab(&mut state.db, freq, &mux, service)?);
                        }
                    }
                    if let Some(id) = &state.tuned.station_id {
                        if let Some(station) = state.db.station(id)? {
                            if let Some(service) = mux.services.iter().find(|service| {
                                station
                                    .service_id
                                    .as_deref()
                                    .and_then(|sid| dab_service_id(sid).ok())
                                    == Some(service.id)
                            }) {
                                if service
                                    .links
                                    .linked_pi
                                    .as_ref()
                                    .is_some_and(|pis| pis != &station.dab_linked_pi)
                                    || service
                                        .links
                                        .fm
                                        .as_ref()
                                        .is_some_and(|fm| fm != &station.dab_fm)
                                {
                                    let station =
                                        store_dab(&mut state.db, station.freq_khz, &mux, service)?;
                                    changed.push(station);
                                }
                            }
                        }
                    }
                    for station in changed {
                        self.app.emit("station_updated", station);
                    }
                    let ensemble = optional_label(&mux.ensemble);
                    if state.dab.ensemble != ensemble && ensemble.is_some() {
                        state.dab.ensemble = ensemble;
                        self.app.emit("dab_update", &state.dab);
                    }
                    drop(state);
                    if mux.valid_fibs > 0 && !mux.services.is_empty() {
                        self.last_dab_mux = Some((freq, mux.clone()));
                    }
                    self.dab_metrics(freq, mux);
                }
                dab::Event::Fib(_) | dab::Event::Resumed => {
                    unreachable!("consumed by sidecar session")
                }
            }
        }
        ensure!(
            self.dab_unlock_since
                .is_none_or(|since| since.elapsed() < Duration::from_millis(500)),
            "DAB+ kilidi kayboldu"
        );
        ensure!(
            self.last_dab_audio.elapsed() < Duration::from_millis(1500),
            "DAB+ ses sinyali alınamıyor"
        );
        Ok(())
    }

    fn dab_metrics(&mut self, freq_khz: u32, mux: dab::Multiplex) {
        if Instant::now() < self.next_metrics {
            return;
        }
        self.next_metrics = Instant::now() + Duration::from_millis(500);
        let quality = mux.quality(self.dab_metrics_previous.as_ref());
        let weak_signal = quality.is_weak();
        let actual_gain = self
            .source
            .as_deref()
            .and_then(SdrSource::actual_gain)
            .or(Some(self.active_dab_gain))
            .map(|g| (g * 2.0).round() / 2.0);
        let (adc_peak, adc_clip_pct) = self
            .dab_session
            .as_ref()
            .map_or((0.0, 0.0), DabSession::adc_stats);
        let weak_msg = weak_signal.then(|| {
            if let Some(snr) = quality.snr_db {
                format!("DAB+ sinyali zayıf ({snr:.0} dB) — anten konumunu kontrol edin")
            } else {
                dab::WEAK_SIGNAL_HINT.into()
            }
        });
        self.set_dab_signal_status(true, weak_signal, weak_msg);
        self.app.emit(
            "signal_metrics",
            json!({
                "freq_khz": freq_khz,
                "snr_db": quality.locked.filter(|locked| !locked).map(|_| 0.0).or(quality.snr_db),
                "rssi_dbm": null,
                "rssi_calibrated": false,
                "stereo": self.stereo,
                "pilot_locked": false,
                "rds_locked": false,
                "audio_level": 0,
                "actual_gain_db": actual_gain,
                "adc_peak": (adc_peak * 1000.0).round() / 1000.0,
                "adc_clip_pct": (adc_clip_pct * 100.0).round() / 100.0,
                "weak_signal": weak_signal,
                "dab_quality": quality,
                "dab_audio_underrun_frames": self.app.mix.dab_underruns.load(Relaxed),
                "dab_audio_dropped_frames": self.app.mix.dab_pcm_dropped.load(Relaxed),
            }),
        );
        self.dab_metrics_previous = Some(mux);
    }

    fn dab_text_for(&self, freq_khz: u32, service_id: Option<u32>, text: String) -> Result<()> {
        let mut state = self.app.lock();
        let text = (!text.is_empty()).then_some(text);
        let station = match service_id {
            Some(sid) => state
                .db
                .at_frequency(Band::Dab, freq_khz, Some(&format!("{sid:04X}")))?,
            None => state
                .tuned
                .station_id
                .as_deref()
                .map(|id| state.db.station(id))
                .transpose()?
                .flatten(),
        };
        let is_active = match (&station, &state.tuned.station_id) {
            (Some(st), Some(active_id)) => {
                state.tuned.band == Band::Dab && st.id == *active_id
            }
            (None, _) => service_id.is_none(),
            _ => false,
        };
        if let Some(mut station) = station {
            if station.dab_dls != text {
                station.dab_dls.clone_from(&text);
                state.db.edit(&station)?;
                self.app.emit("station_updated", station);
            }
        }
        if is_active && state.dab.dls != text {
            state.dab.dls = text;
            self.app.emit("dab_update", &state.dab);
        }
        Ok(())
    }

    fn dab_pcm(&mut self, rate: u32, pcm: &[u8]) {
        let generation = self.app.mix.clear.load(Relaxed);
        self.resampler.push(rate, pcm, |sample| {
            self.frame[self.used..self.used + 2].copy_from_slice(&sample);
            self.used += 2;
            if self.used == FRAME_SAMPLES {
                if self
                    .pcm
                    .try_send((generation, Band::Dab, self.frame))
                    .is_err()
                {
                    self.app.mix.dab_pcm_dropped.fetch_add(1, Relaxed);
                }
                self.used = 0;
            }
        });
    }

    fn dab_slide_for(&self, freq_khz: u32, service_id: Option<u32>, data: Vec<u8>) {
        self.app.enqueue_dab_slide(freq_khz, service_id, data);
    }

    pub fn reconnect(&mut self, mode: Option<String>) -> Result<HardwareStatus> {
        let (mut settings, previous, current) = {
            let state = self.app.lock();
            (
                state.settings.clone(),
                state.tuned.clone(),
                state.hardware.source_mode.clone(),
            )
        };
        if let Some(mode) = &mode {
            settings.source_mode.clone_from(mode);
        }
        let mode = mode.unwrap_or(current);
        self.open_source(&mode, &previous, &settings);
        let mut state = self.app.lock();
        state.db.save_settings(&settings)?;
        state.settings = settings;
        Ok(state.hardware.clone())
    }

    fn open_source(&mut self, mode: &str, previous: &TunedState, settings: &Settings) {
        self.stop_live();
        self.parked = None;
        self.source = None;
        let (hardware, source) = sdr::open(mode, self.iq_file.as_deref());
        self.source = source;
        {
            let mut state = self.app.lock();
            state.hardware = hardware;
            state.dab = App::initial_dab(&state.hardware, self.app.decoder.is_some());
            state.rds = RdsState {
                freq_khz: state.tuned.freq_khz,
                ..Default::default()
            };
            self.app.emit("hardware_status", &state.hardware);
            self.app.emit("dab_update", &state.dab);
            emit_rds(&self.app, &state);
        }
        if previous.playing {
            self.restore(previous, settings);
        }
    }

    pub fn configure(&mut self, patch: SettingsPatch) -> Result<Settings> {
        let (old, previous, mode) = {
            let state = self.app.lock();
            (
                state.settings.clone(),
                state.tuned.clone(),
                state.hardware.source_mode.clone(),
            )
        };
        let rf_gain_mode = if let Some(mode) = patch.rf_gain_mode {
            mode
        } else if let Some(agc) = patch.rf_agc {
            if agc {
                GainMode::HwAgc
            } else {
                GainMode::Manual
            }
        } else {
            old.rf_gain_mode
        };
        let settings = Settings {
            dab_fm_auto: patch.dab_fm_auto.unwrap_or(old.dab_fm_auto),
            rf_gain_db: patch.rf_gain_db.unwrap_or(old.rf_gain_db),
            rf_agc: rf_gain_mode == GainMode::HwAgc,
            rf_gain_mode,
            dab_gain_mode: patch.dab_gain_mode.unwrap_or(old.dab_gain_mode),
            dab_gain_db: patch.dab_gain_db.unwrap_or(old.dab_gain_db),
            fm_diversity: patch.fm_diversity.unwrap_or(old.fm_diversity),
            deemphasis_us: patch.deemphasis_us.unwrap_or(old.deemphasis_us),
            fm_scan_threshold_db: patch
                .fm_scan_threshold_db
                .unwrap_or(old.fm_scan_threshold_db),
            source_mode: patch.source_mode.clone().unwrap_or(old.source_mode.clone()),
        };
        let next_mode = patch.source_mode.as_deref().unwrap_or(&mode);
        let fm_gain_touched = patch.rf_gain_db.is_some()
            || patch.rf_agc.is_some()
            || patch.rf_gain_mode.is_some()
            || patch.optimize_channel_gain == Some(true);
        let dab_gain_touched = patch.dab_gain_mode.is_some()
            || patch.dab_gain_db.is_some()
            || patch.optimize_dab_gain == Some(true)
            || patch.optimize_channel_gain == Some(true);
        if mode != next_mode {
            self.open_source(next_mode, &previous, &settings);
        } else if self.source.is_some() {
            let on_dab = self.dab_session.is_some();
            if !on_dab && self.fm.is_some() && settings.fm_diversity != old.fm_diversity {
                self.configure_fm(previous.freq_khz, &settings)?;
                self.app.mix.reset();
            } else if on_dab && dab_gain_touched {
                let force = patch.optimize_dab_gain == Some(true)
                    || patch.optimize_channel_gain == Some(true);
                if force {
                    let state = self.app.lock();
                    let serial = state.hardware.serial.as_deref().unwrap_or("");
                    let _ = state.db.clear_dab_ensemble_gain(serial, previous.freq_khz);
                }
                if let Err(error) = self.apply_dab_gain(previous.freq_khz, &settings, force) {
                    let _ = self.apply_dab_gain(previous.freq_khz, &old, false);
                    if let Some(source) = self.source.as_deref_mut() {
                        let _ = source.configure(previous.freq_khz, dab::RATE);
                    }
                    return Err(error);
                }
                if let Some(source) = self.source.as_deref_mut() {
                    source.configure(previous.freq_khz, dab::RATE)?;
                }
            } else if !on_dab && fm_gain_touched {
                let force = patch.optimize_channel_gain == Some(true);
                if force {
                    let wideband = self.use_wideband_live(&settings);
                    let state = self.app.lock();
                    let serial = state.hardware.serial.as_deref().unwrap_or("");
                    let key = gain_cache_key(serial, wideband);
                    let _ = state.db.clear_channel_gain(&key, previous.freq_khz);
                }
                let optimized = self.apply_fm_gain(previous.freq_khz, &settings, force)?;
                if optimized && settings.fm_diversity {
                    self.configure_fm(previous.freq_khz, &settings)?;
                }
            }
        }
        if let Some(fm) = &mut self.fm {
            fm.set_deemphasis(settings.deemphasis_us);
            if settings.deemphasis_us != old.deemphasis_us {
                // Let the change be heard now, not after the reserve.
                self.app.mix.reset();
            }
        }
        let mut state = self.app.lock();
        state.db.save_settings(&settings)?;
        state.settings = settings.clone();
        drop(state);
        if settings.dab_fm_auto != old.dab_fm_auto {
            if let Some(follow) = &mut self.follow {
                follow.reset_probe();
            }
        }
        self.follow_state();
        self.app.emit("snapshot", self.app.lock().snapshot()?);
        Ok(settings)
    }

    fn scan(&mut self, id: &str, scope: ScanBand, peek: bool) {
        let scan_started = Instant::now();
        let (previous, settings) = {
            let state = self.app.lock();
            (state.tuned.clone(), state.settings.clone())
        };
        let app = self.app.clone();
        let cancelled = || app.cancel.load(Relaxed) || app.closing.load(Relaxed);
        let mut errors = Vec::new();
        let mut audio_continuous = true;
        let mut audio_pause_ms: Option<u128> = None;

        if !cancelled() {
            let live_fm_scan = previous.playing
                && previous.band == Band::Fm
                && self.fm.is_some()
                && self.can_wideband_scan(&settings);

            if live_fm_scan {
                // The reserve collected while listening covers the ~450 ms narrowband<->wideband
                // MCR transitions. Slowing FM down to build one now would be audible.
                let saved_nb_gain = self.active_fm_gain;
                let fm_underruns_before = self.app.mix.fm_underruns.load(Relaxed)
                    + self.app.mix.fm_probe_underruns.load(Relaxed);
                if scope != ScanBand::Dab && !cancelled() {
                    let span = if scope == ScanBand::All {
                        (0.0, 50.0)
                    } else {
                        (0.0, 100.0)
                    };
                    {
                        let mut state = app.lock();
                        state.scan.band = Some(Band::Fm);
                        state.scan.phase = Some("spectrum");
                        state.scan.audio_continuous = true;
                        state.scan.message =
                            Some("Dinleme kesintisiz sürüyor · Geniş bant FM taraması".into());
                        self.app.emit("scan_progress", &state.scan);
                    }
                    if let Err(error) = self.enter_wideband_fm(previous.freq_khz, &settings) {
                        errors.push(format!("FM · {error}"));
                    } else if let Err(error) =
                        self.scan_fm_live(id, &settings, peek, span, &cancelled)
                    {
                        errors.push(format!("FM · {error}"));
                    }
                }
                if scope != ScanBand::Fm && !cancelled() {
                    let span = if scope == ScanBand::All {
                        (50.0, 50.0)
                    } else {
                        (0.0, 100.0)
                    };
                    let before_count = app.lock().scan.found_count;
                    let result = self.scan_dab_while_playing_fm(
                        id,
                        &previous,
                        &settings,
                        saved_nb_gain,
                        span,
                        &cancelled,
                    );
                    if !cancelled() {
                        let dab_found = app.lock().scan.found_count.saturating_sub(before_count);
                        let message = result
                            .as_ref()
                            .err()
                            .map(ToString::to_string)
                            .or_else(|| (dab_found == 0).then(|| dab::WEAK_SIGNAL_HINT.into()));
                        self.set_dab_signal_status(dab_found > 0, dab_found == 0, message);
                    }
                    if let Err(error) = result {
                        errors.push(format!("DAB+ · {error}"));
                    }
                }
                if self.ddc.is_some() {
                    if let Err(error) =
                        self.restore_narrowband_fm(previous.freq_khz, &settings, saved_nb_gain)
                    {
                        errors.push(format!("FM · {error}"));
                    }
                }
                self.app.mix.fm_probing.store(false, Relaxed);
                let fm_underruns_after = self.app.mix.fm_underruns.load(Relaxed)
                    + self.app.mix.fm_probe_underruns.load(Relaxed);
                let dropped_frames = fm_underruns_after.saturating_sub(fm_underruns_before);
                if dropped_frames > 0 {
                    audio_continuous = false;
                    audio_pause_ms = Some(u128::from(dropped_frames) * 20);
                }
                self.follow_state();
            } else {
                // Playing DAB+ (cross-band single LO), dual-RX MRC, or idle.
                let was_playing = previous.playing;
                let mut skip_dab_freq = None;
                if was_playing {
                    audio_continuous = false;
                    let mut state = app.lock();
                    state.scan.audio_continuous = false;
                    state.scan.message = Some(if previous.band == Band::Dab {
                        "Tek LO nedeniyle DAB+ sesi tarama boyunca kısa süre duraklatıldı".into()
                    } else {
                        "Çift anten modundan tek alıcı taramasına geçildi".into()
                    });
                    self.app.emit("scan_progress", &state.scan);
                }
                // While playing DAB+, publish the active multiplex's services immediately before retuning.
                if previous.band == Band::Dab && scope != ScanBand::Fm {
                    if let Some((freq, mux)) = self.last_dab_mux.clone() {
                        if !mux.services.is_empty() {
                            let span = if scope == ScanBand::All {
                                (0.0, 50.0)
                            } else {
                                (0.0, 100.0)
                            };
                            let _ = publish_dab_scan(&app, id, 1, freq, Some(mux), span);
                            skip_dab_freq = Some(freq);
                        }
                    }
                }
                let pause_started = was_playing.then(Instant::now);
                self.stop_live();

                if scope != ScanBand::Fm {
                    let span = if scope == ScanBand::All {
                        (0.0, 50.0)
                    } else {
                        (0.0, 100.0)
                    };
                    let before_count = app.lock().scan.found_count;
                    let result = self.scan_dab(id, &settings, skip_dab_freq, span, cancelled);
                    if !cancelled() {
                        let dab_found = app.lock().scan.found_count.saturating_sub(before_count)
                            + u32::from(skip_dab_freq.is_some());
                        let message = result
                            .as_ref()
                            .err()
                            .map(ToString::to_string)
                            .or_else(|| (dab_found == 0).then(|| dab::WEAK_SIGNAL_HINT.into()));
                        self.set_dab_signal_status(dab_found > 0, dab_found == 0, message);
                    }
                    if let Err(error) = result {
                        errors.push(format!("DAB+ · {error}"));
                    }
                }
                if scope != ScanBand::Dab && !cancelled() {
                    let span = if scope == ScanBand::All {
                        (50.0, 50.0)
                    } else {
                        (0.0, 100.0)
                    };
                    {
                        let mut state = app.lock();
                        state.scan.band = Some(Band::Fm);
                        state.scan.phase = Some("spectrum");
                        self.app.emit("scan_progress", &state.scan);
                    }
                    let result = self
                        .source
                        .as_deref_mut()
                        .context("FM alıcısı kullanılamıyor")
                        .and_then(|source| {
                            let scan_gain = if settings.rf_gain_mode == GainMode::ChannelAuto {
                                40.0
                            } else {
                                settings.rf_gain_db
                            };
                            source.set_rx_input(0, "RX2")?;
                            source.gain(scan_gain, settings.rf_agc)?;
                            dsp::scan::run(
                                source,
                                (settings.rf_gain_mode == GainMode::ChannelAuto)
                                    .then_some(scan_gain),
                                settings.fm_scan_threshold_db,
                                peek,
                                settings.deemphasis_us,
                                cancelled,
                                |progress| publish_scan(&app, id, progress, span),
                            )
                        });
                    if let Err(error) = result {
                        errors.push(format!("FM · {error}"));
                    }
                }
                let mut previous = previous;
                if previous.station_id.is_none() && previous.band == Band::Fm {
                    previous.station_id = app.lock().tuned.station_id.clone();
                }
                self.restore(&previous, &settings);
                if let Some(started) = pause_started {
                    audio_pause_ms = Some(started.elapsed().as_millis());
                }
                self.follow_state();
            }
        }

        let elapsed_ms = scan_started.elapsed().as_millis();
        tracing::info!(
            elapsed_ms,
            audio_continuous,
            ?audio_pause_ms,
            "Tarama tamamlandı"
        );

        let mut state = app.lock();
        state.scan.status = if app.cancel.load(Relaxed) {
            "stopped"
        } else if errors.is_empty() {
            "complete"
        } else {
            "error"
        };
        state.scan.phase = Some("done");
        state.scan.current_freq_khz = None;
        state.scan.audio_continuous = audio_continuous;
        if state.scan.status == "complete" {
            state.scan.progress_pct = 100.0;
        }
        state.scan.message = Some(match state.scan.status {
            "complete" if scope == ScanBand::Dab && state.scan.found_count == 0 => {
                dab::NO_SIGNAL.into()
            }
            "complete" if !audio_continuous => {
                let pause_sec = audio_pause_ms.unwrap_or(0) as f32 / 1000.0;
                match scope {
                    ScanBand::Dab => {
                        format!("DAB+ taraması tamamlandı (ses {pause_sec:.1} sn durakladı)")
                    }
                    ScanBand::All => {
                        format!("FM ve DAB+ taraması tamamlandı (ses {pause_sec:.1} sn durakladı)")
                    }
                    ScanBand::Fm => {
                        format!("FM taraması tamamlandı (ses {pause_sec:.1} sn durakladı)")
                    }
                }
            }
            "complete" if scope == ScanBand::Dab => "DAB+ Band III taraması tamamlandı".into(),
            "complete" if scope == ScanBand::All => "FM ve DAB+ taraması tamamlandı".into(),
            "complete" => "FM taraması kesintisiz tamamlandı".into(),
            "stopped" => "Tarama durduruldu".into(),
            _ => errors.join(" / "),
        });
        if let Err(error) = state
            .db
            .finish_scan(id, state.scan.status, state.scan.found_count)
        {
            tracing::warn!("Tarama geçmişi yazılamadı: {error:#}");
        }
        app.emit("scan_progress", &state.scan);
    }

    fn enter_wideband_fm(&mut self, freq: u32, settings: &Settings) -> Result<()> {
        if self.ddc.is_some() {
            return Ok(());
        }
        let started = Instant::now();
        let tail = [self.frame[FRAME_SAMPLES - 2], self.frame[FRAME_SAMPLES - 1]];
        self.gain_search = None;
        self.app.mix.fm_probing.store(true, Relaxed);
        let result = (|| -> Result<()> {
            let wb_gain = match settings.rf_gain_mode {
                GainMode::HwAgc | GainMode::Manual => settings.rf_gain_db,
                GainMode::ChannelAuto => {
                    let state = self.app.lock();
                    let serial = state.hardware.serial.clone().unwrap_or_default();
                    let key = gain_cache_key(&serial, true);
                    state
                        .db
                        .channel_gain(&key, freq)?
                        .unwrap_or_else(|| self.active_fm_gain.min(40.0))
                }
            };
            let agc = settings.rf_gain_mode == GainMode::HwAgc;
            let source = self
                .source
                .as_deref_mut()
                .ok_or_else(|| anyhow!("FM alıcısı kullanılamıyor"))?;
            source.set_dual_rx(false)?;
            source.set_rx_input(0, "RX2")?;
            source.gain(wb_gain, agc)?;
            self.active_fm_gain = wb_gain;
            let rate = source.configure_with_offset(
                WIDE_FM_CENTER_KHZ,
                WIDE_FM_RATE,
                WIDE_FM_LO_OFFSET_HZ,
            )?;
            if settings.rf_gain_mode == GainMode::ChannelAuto {
                self.active_fm_gain = protect_scan_gain(source, wb_gain)?;
            }
            let ddc_rate = rate / WIDE_FM_DECIM as u32;
            self.ddc = Some(WidebandDdc::new(WIDE_FM_CENTER_KHZ, freq, rate));
            self.fm = Some(Fm::new(freq, settings.deemphasis_us, ddc_rate));
            Ok(())
        })();
        self.fm_resume_from = Some(tail);
        self.used = 0;
        self.last_samples = Instant::now();
        self.next_read = Instant::now();
        self.app.mix.fm_probing.store(false, Relaxed);
        tracing::info!(
            freq_khz = freq,
            switch_ms = started.elapsed().as_millis(),
            ok = result.is_ok(),
            "Tarama için geniş bant FM (25,6 MS/s) moduna geçildi"
        );
        result
    }

    fn restore_narrowband_fm(
        &mut self,
        freq: u32,
        settings: &Settings,
        nb_gain: f32,
    ) -> Result<()> {
        let started = Instant::now();
        let tail = [self.frame[FRAME_SAMPLES - 2], self.frame[FRAME_SAMPLES - 1]];
        self.app.mix.fm_probing.store(true, Relaxed);
        let result = (|| -> Result<()> {
            let agc = settings.rf_gain_mode == GainMode::HwAgc;
            let source = self
                .source
                .as_deref_mut()
                .ok_or_else(|| anyhow!("FM alıcısı kullanılamıyor"))?;
            source.set_dual_rx(false)?;
            source.set_rx_input(0, "RX2")?;
            source.gain(nb_gain, agc)?;
            self.active_fm_gain = nb_gain;
            let rate = source.configure_with_offset(freq, source.fm_rate(), FM_LO_OFFSET_HZ)?;
            self.ddc = None;
            self.fm = Some(Fm::new(freq, settings.deemphasis_us, rate));
            Ok(())
        })();
        self.fm_resume_from = Some(tail);
        self.used = 0;
        self.last_samples = Instant::now();
        self.next_read = Instant::now();
        self.app.mix.fm_probing.store(false, Relaxed);
        tracing::info!(
            freq_khz = freq,
            switch_ms = started.elapsed().as_millis(),
            ok = result.is_ok(),
            "Canlı FM dar bant (2,048 MS/s) moduna dönüldü"
        );
        result
    }

    /// Scans the full 87.5–108.0 MHz FM band (spectrum + parallel polyphase RDS) on a background
    /// worker thread using cloned IQ chunks from the live 25.6 MS/s wideband FM playback stream.
    fn scan_fm_live(
        &mut self,
        id: &str,
        settings: &Settings,
        peek: bool,
        span: (f32, f32),
        cancelled: &(impl Fn() -> bool + Sync),
    ) -> Result<()> {
        let realtime = self.source.as_ref().is_some_and(|s| s.realtime());
        let (iq_tx, iq_rx) = std::sync::mpsc::sync_channel::<Vec<Complex32>>(64);
        let (prog_tx, prog_rx) = std::sync::mpsc::channel::<dsp::scan::Progress>();
        let threshold = settings.fm_scan_threshold_db;

        let mut iq = vec![Complex32::default(); 65_536];
        let mut scan_result: Result<()> = Ok(());
        let mut lost_blocks = 0_u32;
        use std::sync::mpsc::TrySendError;

        std::thread::scope(|scope| {
            let worker = scope.spawn(move || -> Result<()> {
                let mut scanner = ParallelFmScanner::new(threshold, peek, realtime, 0);
                while let Ok(chunk) = iq_rx.recv() {
                    if cancelled() {
                        break;
                    }
                    let done = scanner.push(&chunk, |progress| {
                        let _ = prog_tx.send(progress);
                        Ok(())
                    })?;
                    if done {
                        break;
                    }
                }
                Ok(())
            });

            loop {
                while let Ok(progress) = prog_rx.try_recv() {
                    if let Err(error) = publish_scan(&self.app, id, progress, span) {
                        scan_result = Err(error);
                        break;
                    }
                }
                if scan_result.is_err() || cancelled() || worker.is_finished() {
                    break;
                }
                let Some(source) = &mut self.source else {
                    scan_result = Err(anyhow!("FM alıcısı kullanılamıyor"));
                    break;
                };
                let length = if realtime {
                    iq.len()
                } else {
                    (WIDE_FM_RATE as usize / 200).min(iq.len())
                };
                if !realtime {
                    if let Some(wait) = self.next_read.checked_duration_since(Instant::now()) {
                        std::thread::sleep(wait.min(Duration::from_millis(5)));
                        continue;
                    }
                    self.next_read = self
                        .next_read
                        .max(Instant::now() - Duration::from_millis(30))
                        + Duration::from_millis(5);
                }
                let count = match source.read(&mut iq[..length]) {
                    Ok(n) => n,
                    Err(error) => {
                        scan_result = Err(error);
                        break;
                    }
                };
                if count == 0 {
                    if self.last_samples.elapsed() >= Duration::from_secs(2) {
                        scan_result = Err(anyhow!("UHD IQ örneği göndermiyor"));
                        break;
                    }
                    continue;
                }
                self.last_samples = Instant::now();
                // Non-blocking clone into the scanner thread so live FM audio can never stall.
                // A lost block breaks the RDS groups of every station, so it is counted.
                if let Err(TrySendError::Full(_)) = iq_tx.try_send(iq[..count].to_vec()) {
                    lost_blocks += 1;
                }
                if let Err(error) = self.process_fm_iq(&iq[..count], false) {
                    scan_result = Err(error);
                    break;
                }
            }

            drop(iq_tx);
            while let Ok(progress) = prog_rx.try_recv() {
                if scan_result.is_ok() {
                    scan_result = publish_scan(&self.app, id, progress, span);
                }
            }
            if let Ok(Err(error)) = worker.join() {
                if scan_result.is_ok() {
                    scan_result = Err(error);
                }
            }
        });
        if lost_blocks > 0 {
            tracing::warn!(lost_blocks, "FM taraması canlı akışa yetişemedi");
        }

        scan_result
    }

    /// Scans DAB+ Band III while FM is playing by hiding brief single-LO Band III hops
    /// behind `FmBuffer`'s audio reserve, restoring narrowband 2.048 MS/s FM directly.
    fn scan_dab_while_playing_fm(
        &mut self,
        id: &str,
        previous: &TunedState,
        settings: &Settings,
        nb_gain: f32,
        span: (f32, f32),
        cancelled: &(impl Fn() -> bool + Sync),
    ) -> Result<()> {
        self.check_dab(dab::CHANNELS[0])?;
        if App::mock_dab(&self.app.lock().hardware) {
            {
                let mut state = self.app.lock();
                state.scan.band = Some(Band::Dab);
                state.scan.phase = Some("dab_channels");
                self.app.emit("scan_progress", &state.scan);
            }
            return publish_dab_scan(
                &self.app,
                id,
                dab::CHANNELS.len(),
                dab::mock::FREQUENCY,
                Some(dab::mock::multiplex(
                    self.app.mock_dab_signal.load(Relaxed) != 0,
                    None,
                )),
                span,
            );
        }

        {
            let mut state = self.app.lock();
            state.scan.band = Some(Band::Dab);
            state.scan.phase = Some("dab_channels");
            state.scan.audio_continuous = true;
            state.scan.message =
                Some("DAB+ Band III taranıyor".into());
            self.app.emit("scan_progress", &state.scan);
        }

        // The 4-hop Band III spectrum sweep (~150 ms), the strongest candidate (~1.3–2.1 s) and
        // the rate transitions fit into a full FM reserve. With less of it, or for further
        // candidates, FM pauses for the rest of the hop and the pause is reported.
        let app = self.app.clone();
        let serial = app.lock().hardware.serial.clone().unwrap_or_default();
        let decoder = app.decoder.as_ref().expect("welle-cli decoder");
        let (first_result, remaining, total) =
            self.with_fm_hop_to_band_iii(previous.freq_khz, nb_gain, settings, |source| {
                let hop_start = Instant::now();
                let candidates = dab::spectrum::candidates_wideband(source, cancelled)?;
                if candidates.is_empty() || cancelled() {
                    return Ok((None, Vec::new(), 0));
                }
                let total = candidates.len();
                let mut iter = candidates.into_iter();
                let first_freq = iter.next().expect("non-empty candidates");
                prepare_dab_candidate(&app, &serial, source, first_freq, settings, false)?;
                let budget = Duration::from_millis(2600)
                    .saturating_sub(hop_start.elapsed())
                    .max(Duration::from_millis(2400));
                let mux =
                    dab::scan_channel_narrowband(decoder, source, first_freq, budget, cancelled)?;
                Ok((Some((first_freq, mux)), iter.collect::<Vec<_>>(), total))
            })?;

        if cancelled() {
            return Ok(());
        }
        if total == 0 {
            publish_dab_scan(
                &self.app,
                id,
                dab::CHANNELS.len(),
                dab::CHANNELS[dab::CHANNELS.len() - 1],
                None,
                span,
            )?;
            return Ok(());
        }

        let mut processed = 0_usize;
        let _ = previous;
        if let Some((freq, mux)) = first_result {
            processed += 1;
            let step = (dab::CHANNELS.len() / 4
                + (dab::CHANNELS.len() - dab::CHANNELS.len() / 4) * processed / total)
                .min(dab::CHANNELS.len());
            publish_dab_scan(&self.app, id, step, freq, Some(mux), span)?;
        }

        // Decode each additional candidate (e.g. 12C on RX2·TX/RX) with ensemble-optimized
        // port/gain at 2.048 MS/s. The hops follow each other to keep the pause short.
        for freq in remaining {
            if cancelled() {
                break;
            }
            {
                let mut state = self.app.lock();
                state.scan.current_freq_khz = Some(freq);
                state.scan.message =
                    Some("Sonraki DAB+ kanalı çözülüyor".into());
                self.app.emit("scan_progress", &state.scan);
            }
            let mux = self.with_fm_hop_to_band_iii(previous.freq_khz, nb_gain, settings, |source| {
                prepare_dab_candidate(&app, &serial, source, freq, settings, false)?;
                dab::scan_channel_narrowband(
                    decoder,
                    source,
                    freq,
                    Duration::from_millis(2400),
                    cancelled,
                )
            })?;
            processed += 1;
            let step = (dab::CHANNELS.len() / 4
                + (dab::CHANNELS.len() - dab::CHANNELS.len() / 4) * processed / total)
                .min(dab::CHANNELS.len());
            publish_dab_scan(&self.app, id, step, freq, Some(mux), span)?;
        }
        Ok(())
    }

    /// Executes a short single-LO hop to Band III while `FmBuffer` keeps playing buffered FM
    /// audio, then restores narrowband 2.048 MS/s FM directly (sharing the 32.768 MHz MCR with
    /// DAB+ narrowband decode for zero return MCR switch).
    fn with_fm_hop_to_band_iii<T>(
        &mut self,
        fm_freq: u32,
        nb_gain: f32,
        settings: &Settings,
        action: impl FnOnce(&mut dyn SdrSource) -> Result<T>,
    ) -> Result<T> {
        let tail = [self.frame[FRAME_SAMPLES - 2], self.frame[FRAME_SAMPLES - 1]];
        let fm_agc = settings.rf_gain_mode == GainMode::HwAgc;
        let dab_gain = match settings.dab_gain_mode {
            GainMode::ChannelAuto => following::DEFAULT_DAB_GAIN_DB,
            GainMode::Manual | GainMode::HwAgc => settings.dab_gain_db,
        };
        let dab_agc = settings.dab_gain_mode == GainMode::HwAgc;
        let started = Instant::now();
        self.app.mix.fm_probing.store(true, Relaxed);

        let result = (|| {
            let source = self.source.as_deref_mut().context(dab::NO_HARDWARE)?;
            source.gain(dab_gain, dab_agc)?;
            action(source)
        })();

        // Always restore narrowband FM immediately on RX1·RX2 at 2.048 MS/s (32.768 MHz MCR).
        if let Some(source) = self.source.as_deref_mut() {
            let _ = source.set_dual_rx(false);
            let _ = source.set_rx_input(0, "RX2");
            let _ = source.gain(nb_gain, fm_agc);
            self.active_fm_gain = nb_gain;
            if let Ok(rate) =
                source.configure_with_offset(fm_freq, source.fm_rate(), FM_LO_OFFSET_HZ)
            {
                if self.ddc.is_some() {
                    self.ddc = None;
                    self.fm = Some(Fm::new(fm_freq, settings.deemphasis_us, rate));
                }
            }
        }
        self.fm_resume_from = Some(tail);
        self.used = 0;
        self.last_samples = Instant::now();
        self.next_read = Instant::now();
        self.app.mix.fm_probing.store(false, Relaxed);
        tracing::info!(
            hop_ms = started.elapsed().as_millis(),
            fm_buffer_left_ms = self.app.mix.fm_buffer_ms.load(Relaxed),
            "Band III zaman paylaşımlı yoklama tamamlandı, FM sürüyor"
        );
        result
    }

    fn scan_dab(
        &mut self,
        id: &str,
        settings: &Settings,
        skip_freq: Option<u32>,
        span: (f32, f32),
        cancelled: impl Fn() -> bool,
    ) -> Result<()> {
        self.check_dab(dab::CHANNELS[0])?;
        if App::mock_dab(&self.app.lock().hardware) {
            return publish_dab_scan(
                &self.app,
                id,
                dab::CHANNELS.len(),
                dab::mock::FREQUENCY,
                Some(dab::mock::multiplex(
                    self.app.mock_dab_signal.load(Relaxed) != 0,
                    None,
                )),
                span,
            );
        }
        let serial = self
            .app
            .lock()
            .hardware
            .serial
            .clone()
            .unwrap_or_default();
        let source = self.source.as_deref_mut().context(dab::NO_HARDWARE)?;
        source.set_dual_rx(false)?;
        dab::scan(
            self.app.decoder.as_ref().expect("welle-cli decoder"),
            source,
            skip_freq,
            cancelled,
            |source, freq| prepare_dab_candidate(&self.app, &serial, source, freq, settings, true),
            |index, freq, mux| publish_dab_scan(&self.app, id, index, freq, mux, span),
        )
    }
}

fn prepare_dab_candidate(
    app: &App,
    serial: &str,
    source: &mut dyn SdrSource,
    freq: u32,
    settings: &Settings,
    force_optimize: bool,
) -> Result<()> {
    let scan_gain = match settings.dab_gain_mode {
        GainMode::ChannelAuto => following::DEFAULT_DAB_GAIN_DB,
        GainMode::Manual | GainMode::HwAgc => settings.dab_gain_db,
    };
    if settings.dab_gain_mode == GainMode::ChannelAuto && source.realtime() {
        if !force_optimize {
            if let Ok(Some(saved)) = app.lock().db.dab_ensemble_gain(serial, freq) {
                source.set_rx_input(saved.rx_channel, &saved.antenna)?;
                source.gain(saved.gain_db, false)?;
                return Ok(());
            }
        }
        let inputs = dab::spectrum::dab_inputs(source);
        let mut best_margin = f32::NEG_INFINITY;
        let mut best_input = inputs[0];
        for &(ch, ant) in inputs {
            source.set_rx_input(ch, ant)?;
            source.gain(scan_gain, false)?;
            let margin = dab::spectrum::probe_db(source, freq)?;
            if margin > best_margin {
                best_margin = margin;
                best_input = (ch, ant);
            }
        }
        if best_margin >= 1.8 {
            let opt = dab::spectrum::optimize_dab_gain(source, freq)?;
            let _ = app.lock().db.save_dab_ensemble_gain(
                serial,
                freq,
                opt.rx_channel,
                opt.antenna,
                opt.gain_db,
                opt.margin_db,
            );
        } else {
            source.set_rx_input(best_input.0, best_input.1)?;
            source.gain(scan_gain, false)?;
        }
    } else {
        source.set_rx_input(0, "RX2")?;
        source.gain(scan_gain, settings.dab_gain_mode == GainMode::HwAgc)?;
    }
    Ok(())
}

fn gain_cache_key(serial: &str, wideband: bool) -> String {
    if wideband {
        format!("{serial}:wb")
    } else {
        serial.to_owned()
    }
}

fn dab_weak_message(error: &anyhow::Error) -> String {
    let text = error.to_string();
    if text.contains("zayıf") {
        text
    } else {
        format!("{} ({text})", dab::WEAK_SIGNAL_HINT)
    }
}

fn dab_service_id(id: &str) -> Result<u32> {
    let id = id
        .strip_prefix("0x")
        .or_else(|| id.strip_prefix("0X"))
        .unwrap_or(id);
    let parsed = u32::from_str_radix(id, 16).context("Geçersiz DAB+ servis kimliği")?;
    ensure!(parsed != 0, "Geçersiz DAB+ servis kimliği");
    Ok(parsed)
}

fn optional_label(label: &str) -> Option<String> {
    (!label.trim().is_empty()).then(|| label.trim().to_owned())
}

fn dab_station(freq: u32, mux: &dab::Multiplex, service: &dab::Service) -> Station {
    let mut station = Station::dab(freq, service.id, &service.label);
    station.ensemble = optional_label(&mux.ensemble);
    station.signal_db = mux.snr.unwrap_or(0.0);
    station.heard();
    station
}

fn store_dab(
    db: &mut Database,
    freq: u32,
    mux: &dab::Multiplex,
    service: &dab::Service,
) -> Result<Station> {
    let mut station = dab_station(freq, mux, service);
    let previous = db.station(&station.id)?;
    if let Some(pis) = &service.links.linked_pi {
        station.dab_linked_pi.clone_from(pis);
    } else if let Some(previous) = &previous {
        station.dab_linked_pi.clone_from(&previous.dab_linked_pi);
    }
    if let Some(fm) = &service.links.fm {
        station.dab_fm.clone_from(fm);
    } else if let Some(previous) = previous {
        station.dab_fm = previous.dab_fm;
    }
    // A deactivated hard link must not survive solely via its old frequency.
    station
        .dab_fm
        .retain(|&(pi, _)| u32::from(pi) == service.id || station.dab_linked_pi.contains(&pi));
    for &(_, fm_freq) in &station.dab_fm {
        if db.at_frequency(Band::Fm, fm_freq, None)?.is_none() {
            db.upsert(Station::fm(fm_freq))?;
        }
    }
    db.upsert(station)
}

fn save_multiplex(db: &mut Database, freq: u32, mux: &dab::Multiplex) -> Result<()> {
    for service in &mux.services {
        store_dab(db, freq, mux, service)?;
    }
    Ok(())
}

fn publish_dab_scan(
    app: &App,
    id: &str,
    index: usize,
    freq: u32,
    mux: Option<dab::Multiplex>,
    (base_pct, span_pct): (f32, f32),
) -> Result<()> {
    let mut state = app.lock();
    if app.cancel.load(Relaxed) {
        return Ok(());
    }
    state.scan.current_freq_khz = Some(freq);
    let frac = (index as f32 / dab::CHANNELS.len() as f32).clamp(0.0, 1.0);
    state.scan.progress_pct = base_pct + frac * span_pct;
    app.emit("scan_progress", &state.scan);
    if let Some(mux) = mux {
        for service in &mux.services {
            let station = store_dab(&mut state.db, freq, &mux, service)?;
            state.scan.found_count += 1;
            state.db.scan_count(id, state.scan.found_count)?;
            let mut payload = json!(state.scan);
            payload["found_station"] = json!(&station);
            app.emit("scan_progress", payload);
            app.emit("station_updated", station);
        }
    }
    Ok(())
}

fn publish_scan(
    app: &App,
    id: &str,
    progress: dsp::scan::Progress,
    (base_pct, span_pct): (f32, f32),
) -> Result<()> {
    let mut state = app.lock();
    if app.cancel.load(Relaxed) {
        return Ok(());
    }
    state.scan.phase = Some(progress.phase);
    state.scan.progress_pct = base_pct + (progress.percent / 100.0).clamp(0.0, 1.0) * span_pct;
    state.scan.current_freq_khz = Some(progress.frequency);
    let mut station = None;
    if let Some(finding) = progress.finding {
        let mut found = Station::fm(finding.freq_khz);
        found.signal_db = finding.signal_db;
        found.stereo = finding.stereo;
        if let Some(rds) = &finding.rds {
            found.apply_rds(rds);
        } else if let Some(previous) = state.db.at_frequency(Band::Fm, finding.freq_khz, None)? {
            found.stereo = previous.stereo;
        }
        found.heard();
        let found = state.db.upsert(found)?;
        if state.tuned.band == Band::Fm
            && state.tuned.freq_khz == found.freq_khz
            && state.tuned.station_id.is_none()
        {
            state.tuned.station_id = Some(found.id.clone());
            app.emit("tuned", &state.tuned);
        }
        state.scan.found_count += 1;
        state.db.scan_count(id, state.scan.found_count)?;
        app.emit("station_updated", &found);
        station = Some(found);
    }
    let mut payload = json!(state.scan);
    if let Some(station) = station {
        payload["found_station"] = json!(station);
    }
    app.emit("scan_progress", payload);
    Ok(())
}

fn emit_rds(app: &App, state: &State) {
    let mut payload = json!(state.rds);
    if let Some(id) = &state.tuned.station_id {
        payload["station_id"] = json!(id);
    }
    app.emit("rds_update", payload);
}

fn run_slide_worker(app_weak: std::sync::Weak<App>, queue: Arc<SlideQueue>) {
    loop {
        let job = {
            let mut jobs = queue.jobs.lock().expect("slide queue lock");
            loop {
                if let Some(job) = jobs.pop_front() {
                    break Some(job);
                }
                let Some(app) = app_weak.upgrade() else {
                    break None;
                };
                if app.closing.load(Relaxed) {
                    break None;
                }
                drop(app);
                let (guard, _) = queue
                    .ready
                    .wait_timeout(jobs, Duration::from_millis(250))
                    .expect("slide queue condvar");
                jobs = guard;
            }
        };
        let Some(job) = job else {
            break;
        };
        let Some(app) = app_weak.upgrade() else {
            break;
        };
        if app.closing.load(Relaxed) {
            break;
        }
        if let Err(error) = process_slide_job(&app, job) {
            tracing::warn!("DAB+ slaytı işlenemedi: {error:#}");
        }
    }
}

fn process_slide_job(app: &App, job: SlideJob) -> Result<()> {
    let hash_hex = hex::encode(job.hash);
    // 1. Fast deduplication check under lock before touching image codecs or disk.
    let target_id = {
        let mut state = app.lock();
        let station = match job.service_id {
            Some(sid) => state
                .db
                .at_frequency(Band::Dab, job.freq_khz, Some(&format!("{sid:04X}")))?,
            None => state
                .tuned
                .station_id
                .as_deref()
                .map(|id| state.db.station(id))
                .transpose()?
                .flatten(),
        };
        let Some(station) = station else {
            return Ok(());
        };
        let is_active = state.tuned.band == Band::Dab
            && state.tuned.station_id.as_deref() == Some(station.id.as_str());
        if station.logo_source == "manual" && !is_active {
            return Ok(());
        }
        let cached_hash_matches = state.slide_hashes.get(&station.id) == Some(&job.hash)
            || station.dab_slide_hash.as_deref() == Some(hash_hex.as_str());
        let file_ready = if station.logo_source == "manual" {
            logo::exists(&app.logos, state.temporary_slide.as_deref())
        } else {
            logo::exists(&app.logos, station.logo_url.as_deref())
        };
        if cached_hash_matches && file_ready {
            state.slide_hashes.insert(station.id.clone(), job.hash);
            if is_active && station.logo_source != "manual" && state.dab.slideshow_url != station.logo_url
            {
                state.dab.slideshow_url.clone_from(&station.logo_url);
                state.dab.dominant_color = Some(station.dominant_color.clone());
                state.dab.accent_color = Some(station.accent_color.clone());
                app.emit("dab_update", &state.dab);
            }
            return Ok(());
        }
        station.id
    };

    // 2. Decode, aspect-preserving resize, color extraction, and PNG save OFF the RF thread.
    let decode_start = Instant::now();
    let image = logo::process_dab_slide(&job.data)?;
    let (full, thumb) = logo::save(&app.logos, &image)?;
    let decode_ms = decode_start.elapsed().as_millis();

    // 3. Commit to SQLite and emit WebSocket events.
    let mut state = app.lock();
    let Some(mut station) = state.db.station(&target_id)? else {
        logo::remove(&app.logos, Some(&full));
        logo::remove(&app.logos, Some(&thumb));
        return Ok(());
    };
    let is_active = state.tuned.band == Band::Dab
        && state.tuned.station_id.as_deref() == Some(station.id.as_str());
    if station.logo_source == "manual" {
        logo::remove(&app.logos, Some(&thumb));
        if !is_active {
            logo::remove(&app.logos, Some(&full));
            return Ok(());
        }
        let old_temp = state.temporary_slide.replace(full.clone());
        logo::remove(&app.logos, old_temp.as_deref());
    } else {
        let old_full = station.logo_url.replace(full.clone());
        let old_thumb = station.logo_thumb_url.replace(thumb.clone());
        station.logo_source = "dab_mot".into();
        station.dab_slide_hash = Some(hash_hex);
        station.dominant_color.clone_from(&image.dominant);
        station.accent_color.clone_from(&image.accent);
        if let Err(error) = state.db.edit(&station) {
            logo::remove(&app.logos, Some(&full));
            logo::remove(&app.logos, Some(&thumb));
            return Err(error);
        }
        logo::remove(&app.logos, old_full.as_deref());
        logo::remove(&app.logos, old_thumb.as_deref());
        app.emit("station_updated", &station);
        if is_active {
            let old_temp = state.temporary_slide.take();
            logo::remove(&app.logos, old_temp.as_deref());
        }
    }
    state.slide_hashes.insert(station.id.clone(), job.hash);
    if is_active {
        state.dab.slideshow_url = Some(full);
        state.dab.dominant_color = Some(image.dominant);
        state.dab.accent_color = Some(image.accent);
        app.emit("dab_update", &state.dab);
    }
    tracing::info!(
        freq_khz = job.freq_khz,
        service_id = ?job.service_id,
        station_id = %station.id,
        active = is_active,
        raw_bytes = job.data.len(),
        png_bytes = image.full.len(),
        decode_ms,
        total_ms = job.received_at.elapsed().as_millis(),
        "DAB+ MOT görseli işlendi"
    );
    Ok(())
}

/// Decoder time to the first PCM that makes an ensemble worth a direct start.
const QUICK_DAB_PCM: Duration = Duration::from_millis(750);

#[derive(Clone, Copy, PartialEq)]
enum Acquire {
    /// The listener asked for this service and waits for it.
    Tune,
    /// FM is available as well: DAB+ has to be audible within the time limit.
    Direct,
    /// FM keeps playing from its reserve.
    Handoff,
}

/// Longest time a decoder without IQ is kept (about 23 MB, no CPU).
const PARK_LIMIT: Duration = Duration::from_secs(600);

struct Parked {
    pipe: Box<dab::PipeSession>,
    mux: Option<dab::Multiplex>,
    since: Instant,
}

/// Gain of a first-visited FM station that is being refined while it plays.
struct PendingGain {
    search: GainSearch,
    key: String,
    freq_khz: u32,
    since: Instant,
}

enum DabSession {
    Pipe(Box<dab::PipeSession>),
    Mock(dab::mock::MockSession),
}
impl DabSession {
    fn feed(&mut self, source: &mut dyn SdrSource, iq: &mut [Complex32]) -> Result<()> {
        match self {
            Self::Pipe(pipe) => pipe.feed(source, iq),
            Self::Mock(_) => {
                std::thread::sleep(Duration::from_millis(5));
                Ok(())
            }
        }
    }
    fn adc_stats(&self) -> (f32, f32) {
        match self {
            Self::Pipe(pipe) => pipe.adc_stats(),
            Self::Mock(_) => (0.0, 0.0),
        }
    }
    fn event(&mut self) -> Result<Option<dab::Event>> {
        match self {
            Self::Pipe(pipe) => pipe.event(),
            Self::Mock(mock) => Ok(mock.event()),
        }
    }
}
