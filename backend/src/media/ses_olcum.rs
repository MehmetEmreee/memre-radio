//! Ses zincirinin hangi halkasının geciktiğini sayar. `MEMRE_SES_OLCUM=1` her saniye loga yazar.

use super::audio_bus::Mix;
use std::{
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        Arc,
    },
    time::{Duration, Instant},
};

/// Yalnız atomik sayaçlar: CoreAudio geri çağrısından da güvenle yazılır.
#[derive(Default)]
pub struct AudioProbe {
    /// 20 ms ses tikinin en büyük gecikmesi.
    pub tick_late_us: AtomicU64,
    /// Atlanan, yani çıkışa hiç yazılmayan 20 ms'lik tikler.
    pub ticks_skipped: AtomicU64,
    /// Bir IQ bloğunun okunup işlenmesindeki en uzun ara.
    pub rf_gap_us: AtomicU64,
    /// Kuyruk dolu olduğu için atılan PCM çerçeveleri.
    pub pcm_dropped: AtomicU64,
    /// İki DAB+ ses paketi arasındaki en uzun ara.
    pub dab_gap_us: AtomicU64,
    /// UHD'nin bildirdiği IQ taşması sayısı.
    pub overflows: AtomicU64,
    /// Mac açıkken ses verilemeyen örnek çifti sayısı (48 kHz).
    pub mac_silent: AtomicU64,
    /// Geri çağrı anında halkadaki en az ses, ms + 1 (0: ölçüm yok).
    pub mac_low_ms: AtomicU64,
}

fn major_faults() -> i64 {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    usage.ru_majflt
}

pub fn log_every_second(mix: Arc<Mix>) {
    if std::env::var_os("MEMRE_SES_OLCUM").is_none() {
        return;
    }
    std::thread::spawn(move || {
        let started = Instant::now();
        let mut faults = major_faults();
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let now = major_faults();
            let probe = &mix.probe;
            let ms = |value: &AtomicU64| value.swap(0, Relaxed) as f64 / 1000.0;
            // Birikenler (toplam) ve son saniyenin en büyükleri.
            eprintln!(
                "SES t={:.1} tik={:.1} atlanan={} rf={:.1} dabara={:.1} macdip={} macsessiz={:.1} \
                 fm={} mac={} dab={} pcmatilan={} tasma={} sayfa={}",
                started.elapsed().as_secs_f64(),
                ms(&probe.tick_late_us),
                probe.ticks_skipped.load(Relaxed),
                ms(&probe.rf_gap_us),
                ms(&probe.dab_gap_us),
                probe.mac_low_ms.swap(0, Relaxed) as i64 - 1,
                probe.mac_silent.load(Relaxed) as f64 / 48.0,
                mix.fm_underruns.load(Relaxed),
                mix.mac_underruns.load(Relaxed),
                mix.dab_underruns.load(Relaxed),
                probe.pcm_dropped.load(Relaxed),
                probe.overflows.load(Relaxed),
                now - faults,
            );
            faults = now;
        }
    });
}
