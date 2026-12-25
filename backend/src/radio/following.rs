use super::*;

pub(super) const PROBE_INTERVAL: Duration = Duration::from_secs(2);
/// Unplayed FM that covers a whole DAB+ trial, including the way back.
const FIRST_RESERVE_MS: u32 = 1600;
const RETRY_RESERVE_MS: u32 = 3000;
/// Collected unnoticeably over several minutes while FM plays. Also covers scans.
const FM_RESERVE_MS: u32 = 3800;
/// Limit for a paired station that starts on DAB+, from the request to decoded audio. Falling
/// back to FM takes about 0.2 s more.
pub(super) const DIRECT_DAB_TIMEOUT: Duration = Duration::from_millis(900);
/// Limit for each ensemble that is tried before anything plays.
const LEARN_TIMEOUT: Duration = Duration::from_millis(2500);
/// Spectral shoulder of a receivable ensemble.
pub(super) const MIN_DAB_MARGIN_DB: f32 = 5.0;
const FM_RETURN_MARGIN_MS: u32 = 350;
const FAILED_PROBE_INTERVAL: Duration = Duration::from_secs(25);
pub(super) const DEFAULT_DAB_GAIN_DB: f32 = 44.0;

#[derive(Clone, Default, PartialEq, Serialize)]
pub struct FollowingState {
    pub enabled: bool,
    pub station_id: Option<String>,
    pub status: &'static str,
}

pub(super) struct Follow {
    // A legacy source ID survives regrouping when new stations are discovered.
    pub(super) anchor: String,
    pub(super) next_probe: Instant,
    pub(super) failures: u32,
    extended_probe: bool,
}

impl Follow {
    fn reserve_ms(&self) -> u32 {
        if self.extended_probe {
            RETRY_RESERVE_MS
        } else {
            FIRST_RESERVE_MS
        }
    }

    pub(super) fn reset_probe(&mut self) {
        self.failures = 0;
        self.extended_probe = false;
        self.next_probe = Instant::now() + PROBE_INTERVAL;
    }

    pub(super) fn spectrum_floor_db(&self) -> f32 {
        // Recheck marginal ensembles periodically, even when their spectral
        // shape has not noticeably improved since the last short probe.
        if self.failures % 3 == 2 {
            2.0
        } else {
            MIN_DAB_MARGIN_DB
        }
    }

    fn new(anchor: String) -> Self {
        Self {
            anchor,
            next_probe: Instant::now() + PROBE_INTERVAL,
            failures: 0,
            extended_probe: false,
        }
    }
}

impl Radio {
    pub(super) fn startup(&mut self, pending: impl Fn() -> bool) {
        if self.source.is_none() {
            return;
        }
        let (settings, mut preferred) = {
            let state = self.app.lock();
            (
                state.settings.clone(),
                state.db.unified(None).unwrap_or_default(),
            )
        };
        if settings.dab_fm_auto {
            preferred.retain(|station| !station.dab.is_empty());
            if preferred.is_empty() && self.check_dab(dab::CHANNELS[0]).is_ok() {
                if let Err(error) = self.discover_startup_dab(&settings, &pending) {
                    tracing::debug!("Açılış DAB+ keşfi: {error:#}");
                }
                if let Ok(stations) = self.app.lock().db.unified(None) {
                    preferred = stations
                        .into_iter()
                        .filter(|group| !group.dab.is_empty())
                        .collect();
                }
            }
            preferred.sort_by(|a, b| b.dab[0].signal_db.total_cmp(&a.dab[0].signal_db));
            // Later choices then know whether DAB+ or FM is audible sooner. The strongest ensemble
            // comes last, so its decoder is the one left waiting.
            let mut ensembles: Vec<&Station> = Vec::new();
            for station in preferred.iter().filter(|station| !station.fm.is_empty()) {
                let dab = &station.dab[0];
                if ensembles.len() < 3 && ensembles.iter().all(|e| e.freq_khz != dab.freq_khz) {
                    ensembles.push(dab);
                }
            }
            if !App::mock_dab(&self.app.lock().hardware) {
                for dab in ensembles.into_iter().rev() {
                    if pending() {
                        return;
                    }
                    if let Err(error) = self.learn_dab(dab, &settings, &pending) {
                        self.dab_quick.insert(dab.freq_khz, false);
                        tracing::info!(freq_khz = dab.freq_khz, "DAB+ ensemble açılmadı: {error:#}");
                    }
                }
            }
            let mut tried_freqs = Vec::new();
            for station in &preferred {
                if pending() {
                    return;
                }
                let freq = station.dab[0].freq_khz;
                if tried_freqs.contains(&freq) {
                    continue;
                }
                tried_freqs.push(freq);
                if self.tune_group(&station.id, &pending).is_ok() {
                    return;
                }
            }
        }
        if pending() {
            return;
        }
        let _ = self.tune(Tune {
            band: Band::Fm,
            freq_khz: 92000,
            station_id: None,
            service_id: None,
        });
    }

    fn discover_startup_dab(
        &mut self,
        settings: &Settings,
        pending: impl Fn() -> bool,
    ) -> Result<()> {
        if App::mock_dab(&self.app.lock().hardware) {
            return Ok(());
        }
        let app = self.app.clone();
        let cancelled = || pending() || app.closing.load(Relaxed);
        let source = self.source.as_deref_mut().context(dab::NO_HARDWARE)?;
        // Keep spectrum windows comparable across Band III channels; each candidate
        // then runs per-ensemble auto gain optimization before FIC acquisition.
        let scan_gain = match settings.dab_gain_mode {
            GainMode::ChannelAuto => DEFAULT_DAB_GAIN_DB,
            GainMode::Manual | GainMode::HwAgc => settings.dab_gain_db,
        };
        source.gain(scan_gain, settings.dab_gain_mode == GainMode::HwAgc)?;
        let candidates = dab::spectrum::candidates(source, cancelled)?;
        tracing::info!(?candidates, "Açılış DAB+ spektrum adayları");
        let mut iq = vec![Complex32::default(); 12_000];
        for freq in candidates.into_iter().take(3) {
            if cancelled() {
                break;
            }
            let mut session = self.open_dab_session(freq, None, settings)?;
            let deadline = Instant::now() + Duration::from_millis(2800);
            let mut latest: Option<dab::Multiplex> = None;
            'candidate: while Instant::now() < deadline && !cancelled() {
                session.feed(
                    self.source.as_deref_mut().context(dab::NO_HARDWARE)?,
                    &mut iq,
                )?;
                while let Some(event) = session.event()? {
                    if let dab::Event::Multiplex(mux) = event {
                        if mux.locked != Some(false)
                            && mux.valid_fibs > 0
                            && !mux.services.is_empty()
                        {
                            let labelled = !mux.ensemble.trim().is_empty()
                                && mux.services.iter().all(|s| !s.label.trim().is_empty());
                            let ready = labelled && mux.valid_fibs >= 60;
                            latest = Some(mux);
                            if ready {
                                break 'candidate;
                            }
                        }
                    }
                }
            }
            if let Some(mux) = latest {
                save_multiplex(&mut app.lock().db, freq, &mux)?;
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn tune_unified(&mut self, id: &str) -> Result<TunedState> {
        self.tune_group(id, || false)
    }

    pub(super) fn tune_group(&mut self, id: &str, pending: impl Fn() -> bool) -> Result<TunedState> {
        if pending() {
            return Err(anyhow!("superseded"));
        }
        let (station, settings) = {
            let state = self.app.lock();
            let station = state
                .db
                .unified(None)?
                .into_iter()
                .find(|station| station.id == id || station.contains(id))
                .ok_or_else(|| anyhow!("Birleşik istasyon bulunamadı"))?;
            (station, state.settings.clone())
        };
        let previous = self.app.lock().tuned.clone();
        let previous_follow = self.follow.take();
        let anchor = station
            .fm
            .first()
            .or(station.dab.first())
            .expect("station source")
            .id
            .clone();
        self.follow = Some(Follow::new(anchor));
        let result = if let Some(fm) = station.fm.first() {
            // Starting on DAB+ avoids a change of source while listening, but only an ensemble
            // that is known to open quickly may keep the listener waiting.
            let direct = station.dab.first().filter(|dab| {
                settings.dab_fm_auto
                    && self.check_dab(dab.freq_khz).is_ok()
                    && self.dab_opens_quickly(dab.freq_khz, &settings)
            });
            match direct
                .map(|dab| self.play_dab(dab, &settings, Acquire::Direct, &pending))
            {
                Some(Ok(tuned)) => Ok(tuned),
                Some(Err(error)) if pending() => Err(error),
                attempt => {
                    if let (Some(Err(error)), Some(dab)) = (attempt, direct) {
                        tracing::info!(freq_khz = dab.freq_khz, "DAB+ başlamadı, FM çalıyor: {error:#}");
                        self.dab_quick.insert(dab.freq_khz, false);
                        self.set_dab_signal_status(false, true, Some(dab_weak_message(&error)));
                    }
                    self.play_fm(fm, &settings)
                }
            }
        } else if let Some(dab) = station.dab.first() {
            self.play_dab(dab, &settings, Acquire::Tune, &pending)
        } else {
            Err(anyhow!("İstasyon kaynağı kullanılamıyor"))
        };
        if result.is_err() {
            self.follow = previous_follow;
            if !pending() {
                self.restore(&previous, &settings);
            }
        }
        if !pending() {
            self.follow_state();
        }
        result
    }

    fn dab_opens_quickly(&self, freq: u32, settings: &Settings) -> bool {
        let state = self.app.lock();
        if App::mock_dab(&state.hardware) {
            return self.dab_quick.get(&freq) != Some(&false);
        }
        if self.dab_session.is_some() && self.streaming_dab == Some(freq) {
            return true;
        }
        let serial = state.hardware.serial.as_deref().unwrap_or("");
        // Without a stored gain the sweep alone takes half a second.
        let gain_known = settings.dab_gain_mode != GainMode::ChannelAuto
            || matches!(state.db.dab_ensemble_gain(serial, freq), Ok(Some(_)));
        let waiting = self
            .parked
            .as_ref()
            .is_some_and(|parked| parked.pipe.freq_khz() == freq);
        gain_known && self.dab_quick.get(&freq).copied().unwrap_or(waiting)
    }

    /// Opens an ensemble while nothing plays yet: checks the stored antenna and gain, measures
    /// how fast audio arrives and leaves the decoder waiting.
    fn learn_dab(
        &mut self,
        dab: &Station,
        settings: &Settings,
        pending: impl Fn() -> bool,
    ) -> Result<()> {
        let freq = dab.freq_khz;
        let id = dab_service_id(dab.service_id.as_deref().context("Eksik servis kimliği")?)?;
        self.check_dab(freq)?;
        let (_, cached, measured) = self.apply_dab_gain(freq, settings, false)?;
        let source = self.source.as_deref_mut().context(dab::NO_HARDWARE)?;
        let mut margin_db = match measured {
            Some(margin) => margin,
            None => dab::spectrum::probe_db(source, freq)?,
        };
        if margin_db < MIN_DAB_MARGIN_DB && cached {
            margin_db = self
                .apply_dab_gain(freq, settings, true)?
                .2
                .unwrap_or(margin_db);
        }
        ensure!(margin_db >= MIN_DAB_MARGIN_DB, "sinyal zayıf ({margin_db:.1} dB)");
        let mut session = self.open_dab_session(freq, Some(id), settings)?;
        let opened = Instant::now();
        let mut iq = vec![Complex32::default(); 16_384];
        let (mut mux, mut first_pcm) = (None, None);
        while opened.elapsed() < LEARN_TIMEOUT && !pending() {
            session.feed(self.source.as_deref_mut().context(dab::NO_HARDWARE)?, &mut iq)?;
            while let Some(event) = session.event()? {
                match event {
                    dab::Event::Audio { .. } => {
                        first_pcm.get_or_insert_with(|| opened.elapsed());
                    }
                    dab::Event::Multiplex(latest) if !latest.services.is_empty() => {
                        mux = Some(latest);
                    }
                    _ => {}
                }
            }
            if first_pcm.is_some() && mux.is_some() {
                break;
            }
        }
        if pending() {
            return Ok(());
        }
        let quick = first_pcm.is_some_and(|time| time <= QUICK_DAB_PCM);
        if quick || first_pcm.is_none() {
            self.dab_quick.insert(freq, quick);
        } else {
            // Slow from scratch. Only the waiting decoder makes a direct start worth trying.
            self.dab_quick.remove(&freq);
        }
        tracing::info!(
            freq_khz = freq,
            margin_db,
            first_pcm_ms = first_pcm.map(|time| time.as_millis()),
            quick,
            "DAB+ ensemble açılış süresi ölçüldü"
        );
        if first_pcm.is_some() {
            self.park(session, mux);
        }
        Ok(())
    }

    fn play_dab(
        &mut self,
        dab: &Station,
        settings: &Settings,
        mode: Acquire,
        pending: impl Fn() -> bool,
    ) -> Result<TunedState> {
        let id = dab_service_id(dab.service_id.as_deref().context("Eksik servis kimliği")?)?;
        self.check_dab(dab.freq_khz)?;
        let timeout = if mode == Acquire::Direct {
            DIRECT_DAB_TIMEOUT
        } else {
            Duration::from_secs(7)
        };
        self.acquire_dab(dab.freq_khz, id, settings, timeout, mode, pending)
    }

    fn play_fm(&mut self, fm: &Station, settings: &Settings) -> Result<TunedState> {
        self.clear_live();
        self.start_live(fm.freq_khz, settings)?;
        self.commit_fm(fm.freq_khz, Some(fm.id.clone()))
    }

    fn group(&self, state: &State) -> Result<Option<crate::db::UnifiedStation>> {
        let Some(follow) = &self.follow else {
            return Ok(None);
        };
        let groups = state.db.unified(None)?;
        let index = groups
            .iter()
            .position(|group| group.contains(&follow.anchor))
            .or_else(|| {
                state
                    .tuned
                    .station_id
                    .as_deref()
                    .and_then(|id| groups.iter().position(|group| group.contains(id)))
            });
        Ok(index.and_then(|index| groups.into_iter().nth(index)))
    }

    pub(super) fn follow_state(&self) {
        let mut state = self.app.lock();
        let group = self.group(&state).ok().flatten();
        let enabled = state.settings.dab_fm_auto;
        let station_id = group.as_ref().map(|group| group.id.clone());
        let can_probe = App::mock_dab(&state.hardware)
            || (App::dab_hardware(&state.hardware) && self.app.decoder.is_some());
        let status = match (enabled, group, state.tuned.active_source) {
            (false, _, _) => "disabled",
            (true, Some(group), Some(Band::Dab)) if !group.fm.is_empty() => "dab",
            (true, Some(group), Some(Band::Fm)) if can_probe && !group.dab.is_empty() => {
                "fm_fallback"
            }
            (true, _, _) => "idle",
        };
        let on_fm = state.tuned.playing && state.tuned.active_source == Some(Band::Fm);
        self.app
            .mix
            .fm_reserve_ms
            .store(if on_fm { FM_RESERVE_MS } else { 0 }, Relaxed);
        let next = FollowingState {
            enabled,
            station_id,
            status,
        };
        if state.following != next {
            state.following = next;
            self.app.emit("service_following", &state.following);
        }
    }

    pub(super) fn dab_failed(&mut self, error: anyhow::Error) {
        tracing::warn!("DAB+ alıcısı: {error:#}");
        let freq = self.app.lock().tuned.freq_khz;
        self.dab_quick.insert(freq, false);
        // Do not keep a decoder that has just failed.
        self.dab_session = None;
        let (group, settings, failed_freq, serial) = {
            let state = self.app.lock();
            (
                self.group(&state).ok().flatten(),
                state.settings.clone(),
                state.tuned.freq_khz,
                state.hardware.serial.clone().unwrap_or_default(),
            )
        };
        if settings.dab_gain_mode == GainMode::ChannelAuto {
            let _ = self
                .app
                .lock()
                .db
                .clear_dab_ensemble_gain(&serial, failed_freq);
        }
        self.stop_live();
        self.set_dab_signal_status(false, true, Some(dab_weak_message(&error)));
        if let Some(group) = group.filter(|_| settings.dab_fm_auto) {
            if let Some(fm) = group.fm.first() {
                if self.play_fm(fm, &settings).is_ok() {
                    if let Some(follow) = &mut self.follow {
                        follow.reset_probe();
                    }
                    self.switch_event(&group.id, Some(Band::Dab), Band::Fm, "dab_lost");
                }
            }
        }
        self.follow_state();
    }

    fn switch_event(&self, id: &str, from: Option<Band>, to: Band, reason: &'static str) {
        self.app.emit(
            "source_switched",
            json!({
                "station_id": id, "from": from, "to": to, "reason": reason,
            }),
        );
    }

    pub(super) fn follow_tick(&mut self, now: Instant, pending: impl Fn() -> bool) -> Result<()> {
        if self.fm.is_none()
            || self
                .follow
                .as_ref()
                .is_none_or(|follow| now < follow.next_probe)
            || pending()
        {
            return Ok(());
        }
        let (group, previous, settings, mock) = {
            let state = self.app.lock();
            (
                self.group(&state)?,
                state.tuned.clone(),
                state.settings.clone(),
                App::mock_dab(&state.hardware),
            )
        };
        let Some(group) = group.filter(|_| settings.dab_fm_auto) else {
            self.follow.as_mut().expect("station selected").next_probe = now + PROBE_INTERVAL;
            self.follow_state();
            return Ok(());
        };
        let Some(dab) = group
            .dab
            .first()
            .filter(|dab| self.check_dab(dab.freq_khz).is_ok())
        else {
            self.follow.as_mut().expect("station selected").next_probe = now + PROBE_INTERVAL;
            self.follow_state();
            return Ok(());
        };
        self.follow_state();
        let reserve_ms = self.app.mix.fm_buffer_ms.load(Relaxed);
        let target = self.follow.as_ref().expect("station selected").reserve_ms();
        if !mock && reserve_ms < target {
            // Do not start retuning until there is enough unplayed FM for the
            // whole trial, the FM retune back and demodulator restart.
            self.follow.as_mut().expect("station selected").next_probe =
                now + Duration::from_millis(100);
            return Ok(());
        }
        let id = dab_service_id(dab.service_id.as_deref().context("Eksik servis kimliği")?)?;
        let tail = [self.frame[FRAME_SAMPLES - 2], self.frame[FRAME_SAMPLES - 1]];
        let underruns = self.app.mix.fm_probe_underruns.load(Relaxed);
        tracing::info!(
            freq_khz = dab.freq_khz,
            reserve_ms,
            "DAB+ yoklaması başladı"
        );
        let started = Instant::now();
        self.app.mix.fm_probing.store(true, Relaxed);
        let mock_signal = self.app.mock_dab_signal.clone();
        let cancelled = || pending() || (mock && mock_signal.load(Relaxed) != 1);
        let result = self.acquire_dab(
            dab.freq_khz,
            id,
            &settings,
            Duration::from_millis(u64::from(target - FM_RETURN_MARGIN_MS)),
            Acquire::Handoff,
            cancelled,
        );
        let acquisition_ms = started.elapsed().as_millis();
        if result.is_ok() {
            self.app.mix.fm_probing.store(false, Relaxed);
            tracing::info!(
                freq_khz = dab.freq_khz,
                reserve_ms,
                acquisition_ms,
                "DAB+ yoklaması başarılı"
            );
            self.switch_event(&group.id, Some(Band::Fm), Band::Dab, "dab_recovered");
            self.follow_state();
            return Ok(());
        }

        if !mock {
            self.configure_fm(previous.freq_khz, &settings)?;
            self.fm_resume_from = Some(tail);
        }
        self.app.mix.fm_probing.store(false, Relaxed);
        let follow = self.follow.as_mut().expect("station selected");
        let backoff = FAILED_PROBE_INTERVAL * (1 << follow.failures.min(3));
        if !pending() {
            follow.failures = follow.failures.saturating_add(1);
            follow.extended_probe |= acquisition_ms > 1000;
        }
        follow.next_probe = Instant::now() + backoff;
        tracing::info!(
            freq_khz = dab.freq_khz,
            reserve_ms,
            acquisition_ms,
            interruption_ms = started.elapsed().as_millis(),
            missing_pcm_frames = self.app.mix.fm_probe_underruns.load(Relaxed) - underruns,
            retry_seconds = backoff.as_secs(),
            error = %result.err().expect("failed acquisition"),
            "DAB+ yoklaması başarısız, FM sürüyor"
        );
        self.follow_state();
        Ok(())
    }
}
