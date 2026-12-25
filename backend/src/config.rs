use anyhow::{ensure, Result};
use std::{collections::BTreeSet, env, net::Ipv4Addr, path::PathBuf, process::Command};

pub struct Config {
    pub host: String,
    pub port: u16,
    pub pin: String,
    pub bypass: bool,
    pub source: String,
    pub iq_file: Option<PathBuf>,
    pub data: PathBuf,
    pub frontend: PathBuf,
    pub output: String,
    pub output_override: Option<String>,
}

impl Config {
    pub fn load() -> Result<Self> {
        let get = |key, fallback: &str| env::var(key).unwrap_or_else(|_| fallback.into());
        let source = get("MEMRE_SOURCE", "auto");
        let output_override = env::var("MEMRE_DEFAULT_AUDIO_OUTPUT").ok();
        let output = output_override.clone().unwrap_or_else(|| "browser".into());
        ensure!(
            matches!(source.as_str(), "auto" | "uhd" | "mock" | "iq_file")
                || (cfg!(feature = "replay") && source == "replay"),
            "MEMRE_SOURCE geçersiz"
        );
        ensure!(valid_output(&output), "MEMRE_DEFAULT_AUDIO_OUTPUT geçersiz");
        Ok(Self {
            host: get("MEMRE_HOST", "0.0.0.0"),
            port: get("MEMRE_PORT", "8765").parse()?,
            pin: get("MEMRE_PIN", "2026"),
            bypass: get("MEMRE_LOCALHOST_BYPASS", "true").parse()?,
            source,
            output,
            output_override,
            iq_file: env::var_os("MEMRE_IQ_FILE").map(Into::into),
            data: get("MEMRE_DATA_DIR", "./data").into(),
            frontend: get("MEMRE_FRONTEND_DIR", "../frontend/dist").into(),
        })
    }
}

pub fn valid_output(value: &str) -> bool {
    matches!(value, "mac" | "browser" | "both" | "muted")
}

pub fn lan_urls(port: u16) -> Vec<String> {
    let mut hosts = BTreeSet::new();
    unsafe {
        let mut list = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) == 0 {
            let mut ptr = list;
            while let Some(interface) = ptr.as_ref() {
                let addr = interface.ifa_addr;
                if !addr.is_null()
                    && (*addr).sa_family as i32 == libc::AF_INET
                    && interface.ifa_flags & libc::IFF_UP as u32 != 0
                {
                    let addr = &*addr.cast::<libc::sockaddr_in>();
                    let ip = Ipv4Addr::from(addr.sin_addr.s_addr.to_ne_bytes());
                    if matches!(ip.octets(), [10, ..] | [192, 168, ..]) {
                        hosts.insert(ip.to_string());
                    }
                }
                ptr = interface.ifa_next;
            }
            libc::freeifaddrs(list);
        }
    }
    if let Ok(result) = Command::new("scutil")
        .args(["--get", "LocalHostName"])
        .output()
    {
        if result.status.success() {
            let name = String::from_utf8_lossy(&result.stdout);
            if !name.trim().is_empty() {
                hosts.insert(format!("{}.local", name.trim()));
            }
        }
    }
    hosts
        .into_iter()
        .map(|host| format!("http://{host}:{port}"))
        .collect()
}
