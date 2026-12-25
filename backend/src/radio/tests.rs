use super::*;

/// Realtime source with silence instead of a signal. Counts retunes.
struct Silence {
    freq_khz: u32,
    retunes: Arc<AtomicU64>,
    gains: Arc<Mutex<Vec<f32>>>,
}

impl SdrSource for Silence {
    fn fm_rate(&self) -> u32 {
        dab::RATE
    }
    fn configure(&mut self, freq_khz: u32, rate: u32) -> Result<u32> {
        if std::mem::replace(&mut self.freq_khz, freq_khz) != freq_khz {
            self.retunes.fetch_add(1, Relaxed);
        }
        Ok(rate)
    }
    fn gain(&mut self, db: f32, _agc: bool) -> Result<()> {
        self.gains.lock().unwrap().push(db);
        Ok(())
    }
    fn read(&mut self, samples: &mut [Complex32]) -> Result<usize> {
        std::thread::sleep(Duration::from_millis(5));
        samples.fill(Complex32::default());
        Ok(samples.len())
    }
    fn realtime(&self) -> bool {
        true
    }
}

fn tune(band: Band, freq_khz: u32, service_id: Option<&str>) -> TuneCommand {
    TuneCommand::Fixed(Tune {
        band,
        freq_khz,
        service_id: service_id.map(str::to_owned),
        station_id: None,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rapid_changes_keep_the_decoder_and_first_fm_visit_does_not_wait_for_a_gain_sweep() {
    let data = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join(format!("park-test-{:016x}", rand::random::<u64>()));
    let config = Config {
        host: "127.0.0.1".into(),
        port: 8765,
        pin: "2026".into(),
        bypass: true,
        source: "mock".into(),
        iq_file: None,
        data: data.clone(),
        frontend: data.join("dist"),
        output: "browser".into(),
        output_override: Some("browser".into()),
    };
    let (app, _audio) = App::new(&config, config.port).unwrap();
    let (retunes, gains) = (Arc::new(AtomicU64::new(0)), Arc::default());
    let source = Silence {
        freq_khz: 0,
        retunes: retunes.clone(),
        gains: Arc::clone(&gains),
    };
    app.command(move |radio| {
        radio.stop_live();
        radio.source = Some(Box::new(source));
        let mut state = radio.app.lock();
        state.hardware.state = "connected";
        state.hardware.source_mode = "uhd".into();
        state.settings.rf_gain_mode = GainMode::ChannelAuto;
        state.db.save_channel_gain("", 99_600, 40.0, 30.0)?;
        state
            .db
            .save_dab_ensemble_gain("", 220_352, 0, "RX2", 44.0, 9.0)
    })
    .await
    .unwrap();

    // No gain is stored for this frequency: it starts with that of the nearest station.
    gains.lock().unwrap().clear();
    let started = Instant::now();
    app.request_tune(tune(Band::Fm, 98_000, None), false)
        .await
        .unwrap_or_else(|_| panic!("FM"));
    assert!(started.elapsed() < Duration::from_millis(200));
    assert_eq!(gains.lock().unwrap().first(), Some(&40.0));

    // Needs the bundled sidecar, which exists only for macOS.
    if app.decoder.as_ref().is_some_and(dab::Decoder::can_resume) {
        let before = retunes.load(Relaxed);
        let request = |sid: &'static str| {
            let app = app.clone();
            tokio::spawn(async move {
                app.request_tune(tune(Band::Dab, 220_352, Some(sid)), false)
                    .await
            })
        };
        let parked_pid = || {
            app.command(|radio| Ok(radio.parked.as_ref().map(|parked| parked.pipe.pid())))
        };
        let first = request("3201");
        tokio::time::sleep(Duration::from_millis(150)).await;
        let second = request("4830");
        tokio::time::sleep(Duration::from_millis(150)).await;
        let fm = app
            .request_tune(tune(Band::Fm, 99_600, None), false)
            .await
            .unwrap_or_else(|_| panic!("FM"));
        assert_eq!(fm.freq_khz, 99_600);
        for request in [first, second] {
            assert!(matches!(request.await.unwrap(), Err(TuneError::Superseded)));
        }
        // One retune to the multiplex and one back: the second service reused the first decoder.
        assert_eq!(retunes.load(Relaxed) - before, 2);
        let pid = parked_pid().await.unwrap();
        assert!(pid.is_some());

        let third = request("3201");
        tokio::time::sleep(Duration::from_millis(150)).await;
        app.request_tune(tune(Band::Fm, 99_600, None), false)
            .await
            .unwrap_or_else(|_| panic!("FM"));
        assert!(matches!(third.await.unwrap(), Err(TuneError::Superseded)));
        assert_eq!(parked_pid().await.unwrap(), pid);
    }
    app.shutdown();
    drop(app);
    let _ = std::fs::remove_dir_all(data);
}

/// Realtime FM tone. Band III carries noise and, if `block` is not empty, a 1.536 MHz wide
/// block that looks like an ensemble but never decodes.
struct ToneAndUndecodableDab {
    freq_khz: u32,
    block: Vec<Complex32>,
    phase: f32,
    sample: u64,
    due: Instant,
    seed: u32,
}

impl SdrSource for ToneAndUndecodableDab {
    fn fm_rate(&self) -> u32 {
        dab::RATE
    }
    fn configure(&mut self, freq_khz: u32, rate: u32) -> Result<u32> {
        self.freq_khz = freq_khz;
        self.due = Instant::now();
        Ok(rate)
    }
    fn gain(&mut self, _db: f32, _agc: bool) -> Result<()> {
        Ok(())
    }
    fn read(&mut self, samples: &mut [Complex32]) -> Result<usize> {
        use std::f32::consts::TAU;
        let rate = dab::RATE as f32;
        let mut random = || {
            self.seed = self.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (self.seed >> 16) as f32 / 65_536.0 - 0.5
        };
        for sample in samples.iter_mut() {
            self.sample += 1;
            *sample = if self.freq_khz < 110_000 {
                let time = (self.sample % u64::from(dab::RATE)) as f32 / rate;
                self.phase = (self.phase + TAU * 40_000.0 / rate * (TAU * 1000.0 * time).sin()) % TAU;
                Complex32::from_polar(0.1, self.phase)
            } else {
                Complex32::new(random(), random()) * 0.002
            };
        }
        if self.freq_khz > 110_000 && !self.block.is_empty() {
            for (i, sample) in samples.iter_mut().enumerate() {
                *sample += self.block[(self.sample as usize + i) % self.block.len()];
            }
        }
        self.due += Duration::from_secs_f32(samples.len() as f32 / rate);
        std::thread::sleep(self.due.saturating_duration_since(Instant::now()));
        Ok(samples.len())
    }
    fn realtime(&self) -> bool {
        true
    }
}

/// Every 500 Hz carrier of the block with a scattered phase.
fn undecodable_block() -> Vec<Complex32> {
    const LENGTH: usize = 4096;
    let mut spectrum = vec![Complex32::default(); LENGTH];
    for carrier in 1..=1536_usize {
        let phase = (carrier * carrier % 977) as f32;
        spectrum[carrier] = Complex32::from_polar(0.0004, phase);
        spectrum[LENGTH - carrier] = Complex32::from_polar(0.0004, phase * 1.7);
    }
    rustfft::FftPlanner::new()
        .plan_fft_inverse(LENGTH)
        .process(&mut spectrum);
    spectrum
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failing_dab_start_never_keeps_the_listener_in_silence() {
    let data = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join(format!("silence-test-{:016x}", rand::random::<u64>()));
    let config = Config {
        host: "127.0.0.1".into(),
        port: 8765,
        pin: "2026".into(),
        bypass: true,
        source: "mock".into(),
        iq_file: None,
        data: data.clone(),
        frontend: data.join("dist"),
        output: "browser".into(),
        output_override: Some("browser".into()),
    };
    let (app, _audio) = App::new(&config, config.port).unwrap();
    // Needs the bundled sidecar, which exists only for macOS.
    if app.decoder.as_ref().is_some_and(dab::Decoder::can_resume) {
        // (ensemble opened quickly before, block visible, silence in ms)
        for (quick, visible, expected) in [
            (None, true, 0..=400),
            (Some(true), false, 0..=700),
            // Runs into the time limit.
            (Some(true), true, 700..=1400),
        ] {
            app.command(move |radio| {
                radio.stop_live();
                radio.source = Some(Box::new(ToneAndUndecodableDab {
                    freq_khz: 0,
                    block: if visible { undecodable_block() } else { Vec::new() },
                    phase: 0.0,
                    sample: 0,
                    due: Instant::now(),
                    seed: 7,
                }));
                radio.parked = None;
                radio.dab_quick.clear();
                if let Some(quick) = quick {
                    radio.dab_quick.insert(225_648, quick);
                }
                let mut state = radio.app.lock();
                state.hardware.state = "connected";
                state.hardware.source_mode = "uhd".into();
                state.settings.rf_gain_mode = GainMode::ChannelAuto;
                for freq in [92_000, 99_600] {
                    state.db.save_channel_gain("", freq, 40.0, 30.0)?;
                }
                state
                    .db
                    .save_dab_ensemble_gain("", 225_648, 0, "RX2", 34.0, 9.0)
            })
            .await
            .unwrap();
            app.request_tune(tune(Band::Fm, 99_600, None), false)
                .await
                .unwrap_or_else(|_| panic!("FM"));
            tokio::time::sleep(Duration::from_millis(500)).await;
            let mut audio = app.audio_frames.subscribe();
            let listener = tokio::spawn(async move {
                let (mut silence, mut longest) = (0, 0);
                loop {
                    let frame = tokio::time::timeout(Duration::from_millis(500), audio.recv());
                    let frame = frame.await.expect("audio clock").expect("no lag");
                    if frame.is_empty() {
                        return (silence, longest);
                    }
                    let quiet = frame[16..].iter().all(|&byte| byte == 0);
                    silence = if quiet { silence + 20 } else { 0 };
                    longest = longest.max(silence);
                }
            });
            let paired = app.lock().db.unified(None).unwrap();
            let paired = paired
                .iter()
                .find(|group| !group.fm.is_empty() && !group.dab.is_empty())
                .unwrap();
            assert_eq!(paired.dab[0].freq_khz, 225_648);
            let tuned = app
                .request_tune(TuneCommand::Unified(paired.id.clone()), false)
                .await
                .unwrap_or_else(|_| panic!("station"));
            assert_eq!(tuned.active_source, Some(Band::Fm));
            tokio::time::sleep(Duration::from_millis(500)).await;
            let _ = app.audio_frames.send(Bytes::new());
            let (silence, longest) = listener.await.unwrap();
            assert_eq!(silence, 0, "FM is audible at the end");
            println!("{quick:?} {visible}: en uzun sessizlik {longest} ms");
            assert!(expected.contains(&longest), "{quick:?} {visible}: {longest} ms");
            if quick.is_some() {
                // The next choice does not wait again.
                app.command(|radio| {
                    assert_eq!(radio.dab_quick.get(&225_648), Some(&false));
                    Ok(())
                })
                .await
                .unwrap();
            }
        }
    }
    app.shutdown();
    drop(app);
    let _ = std::fs::remove_dir_all(data);
}
