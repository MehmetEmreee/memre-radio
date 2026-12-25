mod api;
mod config;
mod dab;
mod db;
mod dsp;
mod media;
mod radio;
mod rds;
mod rt;
mod sdr;

use anyhow::Result;
use std::{io::Write, net::SocketAddr};
use tokio::net::TcpListener;

fn main() -> Result<()> {
    if std::env::var_os("UHD_IMAGES_DIR").is_none_or(|value| value.is_empty()) {
        std::env::set_var("UHD_IMAGES_DIR", sdr::DEFAULT_IMAGES);
    }
    tracing_subscriber::fmt::init();
    match std::env::args().nth(1).as_deref() {
        Some("--dab-spectrum") => return dab::spectrum::measure(),
        Some("--dab-diagnose") => return dab::spectrum::diagnose(),
        Some("--dab-mot-bench") => return dab::spectrum::mot_bench(),
        Some("--fm-olc") => return dsp::survey::measure(),
        Some("--fm-tara-dosya") => return dsp::survey::scan_file(),
        _ => {}
    }
    let config = config::Config::load()?;
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let listener = TcpListener::bind((config.host.as_str(), config.port)).await?;
            let address = listener.local_addr()?;
            let (app, _mac_stream) = radio::App::new(&config, address.port())?;
            tracing::info!("memre-radio {address} adresinde dinliyor");
            if std::env::var_os("MEMRE_LAUNCHER").is_some() {
                if let Ok(mut terminal) = std::fs::OpenOptions::new().write(true).open("/dev/fd/3")
                {
                    for url in &app.lan {
                        let _ = writeln!(terminal, "Telefon: {url}");
                    }
                    if app.lock().db.verify_pin(&config.pin)? {
                        let _ = writeln!(terminal, "PIN: {}", config.pin);
                    } else {
                        let _ = writeln!(terminal, "PIN: Ayarlar'da kaydettiğiniz PIN");
                    }
                }
            }
            let mut terminate =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
            let server = axum::serve(
                api::timeout_listener(listener),
                api::router(app.clone(), &config)
                    .into_make_service_with_connect_info::<SocketAddr>(),
            );
            let result = tokio::select! {
                result = async { server.await } => result,
                _ = tokio::signal::ctrl_c() => Ok(()),
                _ = terminate.recv() => Ok(()),
            };
            app.shutdown();
            result?;
            Ok(())
        })
}
