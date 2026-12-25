mod following;
pub use following::UnifiedStation;

use anyhow::{anyhow, Result};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{path::Path, sync::LazyLock, time::Duration};
use subtle::ConstantTimeEq;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Band {
    Fm,
    Dab,
}

impl Band {
    pub fn key(self) -> &'static str {
        match self {
            Self::Fm => "fm",
            Self::Dab => "dab",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GainMode {
    #[default]
    ChannelAuto,
    HwAgc,
    Manual,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Settings {
    #[serde(default = "default_following")]
    pub dab_fm_auto: bool,
    pub rf_gain_db: f32,
    pub rf_agc: bool,
    #[serde(default)]
    pub rf_gain_mode: GainMode,
    #[serde(default)]
    pub dab_gain_mode: GainMode,
    #[serde(default = "default_dab_gain_db")]
    pub dab_gain_db: f32,
    #[serde(default)]
    pub fm_diversity: bool,
    pub deemphasis_us: u32,
    pub fm_scan_threshold_db: f32,
    pub source_mode: String,
}

fn default_following() -> bool {
    true
}

fn default_dab_gain_db() -> f32 {
    44.0
}

#[derive(Clone, Debug, PartialEq)]
pub struct DabEnsembleGain {
    pub rx_channel: usize,
    pub antenna: String,
    pub gain_db: f32,
    pub margin_db: f32,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Station {
    pub id: String,
    pub band: Band,
    pub freq_khz: u32,
    pub service_id: Option<String>,
    pub ensemble: Option<String>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dab_label: Option<String>,
    pub custom_name: Option<String>,
    pub rds_pi: Option<String>,
    pub rds_ps: Option<String>,
    pub rds_rt: Option<String>,
    pub rds_pty: Option<String>,
    pub dab_dls: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dab_linked_pi: Vec<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dab_fm: Vec<(u16, u32)>,
    pub signal_db: f32,
    pub stereo: bool,
    pub favorite: bool,
    pub logo_source: String,
    pub logo_url: Option<String>,
    pub logo_thumb_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dab_slide_hash: Option<String>,
    pub dominant_color: String,
    pub accent_color: String,
    pub last_heard_at: Option<String>,
}

pub fn palette(id: &str) -> (String, String) {
    let hash = Sha256::digest(id);
    let hue = u16::from_le_bytes([hash[0], hash[1]]) as f32 % 360.0;
    let hsv = |h: f32, s: f32, v: f32| {
        let h = h / 60.0;
        let c = v * s;
        let x = c * (1.0 - (h % 2.0 - 1.0).abs());
        let (r, g, b) = match h as u32 {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        let byte = |component: f32| ((component + v - c) * 255.0_f32).round() as u8;
        format!("#{:02X}{:02X}{:02X}", byte(r), byte(g), byte(b))
    };
    (
        hsv(hue, 0.78, 0.67),
        hsv((hue + 42.0 + f32::from(hash[2] % 38)) % 360.0, 0.65, 0.95),
    )
}

fn dab_display_name<'a>(label: &'a str, fallback: &'a str) -> &'a str {
    static PREFIX: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^\d{1,3}\s*[-.]\s*").unwrap());
    let label = label.trim();
    let name = PREFIX
        .find(label)
        .map_or(label, |prefix| &label[prefix.end()..]);
    if name.is_empty() {
        fallback
    } else {
        name
    }
}

impl Station {
    fn from_saved(body: &str) -> Result<Self> {
        let mut station: Self = serde_json::from_str(body)?;
        if station.band == Band::Fm && !station.name.trim().is_empty() {
            station.name = station.name.trim().into();
        }
        if station.band == Band::Dab && station.dab_label.is_none() {
            // Older rows stored the broadcast label in name.
            let label = std::mem::take(&mut station.name);
            let fallback = station.service_id.as_deref().unwrap_or(&label);
            station.name = dab_display_name(&label, fallback).into();
            station.dab_label = Some(label);
        }
        if station.rds_pty.as_deref() == Some("Country") {
            station.rds_pty = Some(crate::rds::pty_label(25).into());
        }
        Ok(station)
    }

    pub fn fm(freq_khz: u32) -> Self {
        let id = format!("fm-{freq_khz}");
        let (dominant_color, accent_color) = palette(&id);
        Self {
            id,
            band: Band::Fm,
            freq_khz,
            service_id: None,
            ensemble: None,
            name: format!("{:.1} MHz", freq_khz as f64 / 1_000.0),
            dab_label: None,
            custom_name: None,
            rds_pi: None,
            rds_ps: None,
            rds_rt: None,
            rds_pty: None,
            dab_dls: None,
            dab_linked_pi: Vec::new(),
            dab_fm: Vec::new(),
            signal_db: 0.0,
            stereo: false,
            favorite: false,
            logo_source: "generated".into(),
            logo_url: None,
            logo_thumb_url: None,
            dab_slide_hash: None,
            dominant_color,
            accent_color,
            last_heard_at: None,
        }
    }

    pub fn dab(freq_khz: u32, service_id: u32, label: &str) -> Self {
        let service_id = format!("{service_id:04X}");
        let id = format!("dab-{freq_khz}-{service_id}");
        let (dominant_color, accent_color) = palette(&id);
        let mut station = Self::fm(freq_khz);
        station.id = id;
        station.band = Band::Dab;
        station.name = dab_display_name(label, &service_id).into();
        station.dab_label = Some(label.into());
        station.service_id = Some(service_id);
        station.dominant_color = dominant_color;
        station.accent_color = accent_color;
        station
    }

    pub fn apply_rds(&mut self, rds: &crate::rds::RdsState) {
        if let Some(pi) = &rds.pi {
            if self.rds_pi.as_ref().is_some_and(|old| old != pi) {
                self.rds_ps = None;
                self.name = format!("{:.1} MHz", self.freq_khz as f64 / 1_000.0);
            }
            self.rds_pi = Some(pi.clone());
        }
        if let Some(ps) = rds.ps.as_ref().filter(|ps| crate::rds::valid_ps(ps)) {
            self.name = ps.trim().into();
            self.rds_ps = Some(ps.clone());
        }
        self.rds_rt = rds.rt.clone();
        self.rds_pty = rds.pty_label.map(str::to_owned);
    }

    pub fn heard(&mut self) {
        self.last_heard_at = Some(Utc::now().to_rfc3339());
    }
}

fn stations(db: &Connection, band: Option<Band>) -> Result<Vec<Station>> {
    let mut statement = db.prepare(
        "SELECT body FROM stations WHERE (?1 IS NULL OR band=?1) ORDER BY band, freq_khz, id",
    )?;
    let rows = statement.query_map([band.map(Band::key)], |row| row.get::<_, String>(0))?;
    rows.map(|result| Station::from_saved(&result?)).collect()
}

pub struct Database(Connection);
const SESSION_SECONDS: i64 = 2_592_000;

fn pin_hash(salt: &[u8], pin: &str) -> Vec<u8> {
    let mut hash = Sha256::new();
    hash.update(salt);
    hash.update(pin);
    hash.finalize().to_vec()
}

fn token_key(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

impl Database {
    pub fn open(path: &Path, initial_pin: &str) -> Result<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(3))?;
        db.execute_batch(
            "
            PRAGMA journal_mode=WAL;
            CREATE TABLE IF NOT EXISTS stations (
                id TEXT PRIMARY KEY, band TEXT NOT NULL, freq_khz INTEGER NOT NULL,
                service_id TEXT, body TEXT NOT NULL
            );
            CREATE UNIQUE INDEX IF NOT EXISTS station_identity
                ON stations(band, freq_khz, COALESCE(service_id, ''));
            CREATE TABLE IF NOT EXISTS station_links (
                fm_id TEXT NOT NULL, dab_id TEXT NOT NULL, evidence TEXT NOT NULL,
                PRIMARY KEY (fm_id, dab_id)
            );
            CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, body TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS auth_state (
                id INTEGER PRIMARY KEY CHECK(id = 1), salt BLOB NOT NULL, pin_hash BLOB NOT NULL
            );
            CREATE TABLE IF NOT EXISTS auth_sessions (
                token_hash BLOB PRIMARY KEY, expires_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS scan_history (
                id TEXT PRIMARY KEY, band TEXT NOT NULL, started_at TEXT NOT NULL,
                finished_at TEXT, status TEXT NOT NULL, found_count INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS channel_gains (
                serial TEXT NOT NULL, freq_khz INTEGER NOT NULL,
                gain_db REAL NOT NULL, snr_db REAL NOT NULL, updated_at TEXT NOT NULL,
                PRIMARY KEY (serial, freq_khz)
            );
            CREATE TABLE IF NOT EXISTS dab_ensemble_gains (
                serial TEXT NOT NULL, freq_khz INTEGER NOT NULL,
                rx_channel INTEGER NOT NULL DEFAULT 0, antenna TEXT NOT NULL DEFAULT 'RX2',
                gain_db REAL NOT NULL, margin_db REAL NOT NULL, updated_at TEXT NOT NULL,
                PRIMARY KEY (serial, freq_khz)
            );
        ",
        )?;
        let salt: [u8; 32] = rand::random();
        db.execute(
            "INSERT OR IGNORE INTO auth_state VALUES(1, ?1, ?2)",
            params![salt.as_slice(), pin_hash(&salt, initial_pin)],
        )?;
        db.execute(
            "DELETE FROM auth_sessions WHERE expires_at <= ?1",
            [Utc::now().timestamp()],
        )?;
        db.execute(
            "UPDATE scan_history SET status='stopped', finished_at=?1 WHERE status='running'",
            [Utc::now().to_rfc3339()],
        )?;
        let tx = db.unchecked_transaction()?;
        following::refresh_links(&tx)?;
        tx.commit()?;
        Ok(Self(db))
    }

    pub fn verify_pin(&self, pin: &str) -> Result<bool> {
        let (salt, expected): (Vec<u8>, Vec<u8>) = self.0.query_row(
            "SELECT salt, pin_hash FROM auth_state WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(bool::from(pin_hash(&salt, pin).ct_eq(&expected)))
    }

    pub fn update_pin(&mut self, pin: &str) -> Result<()> {
        let salt: [u8; 32] = rand::random();
        let transaction = self.0.transaction()?;
        transaction.execute(
            "UPDATE auth_state SET salt=?1, pin_hash=?2 WHERE id=1",
            params![salt.as_slice(), pin_hash(&salt, pin)],
        )?;
        transaction.execute("DELETE FROM auth_sessions", [])?;
        transaction.commit()?;
        Ok(())
    }

    pub fn login(&self) -> Result<String> {
        let token = hex::encode(rand::random::<[u8; 32]>());
        self.0.execute(
            "INSERT INTO auth_sessions VALUES(?1, ?2)",
            params![token_key(&token), Utc::now().timestamp() + SESSION_SECONDS],
        )?;
        Ok(token)
    }

    pub fn session(&self, token: &str) -> Result<bool> {
        if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(false);
        }
        Ok(self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM auth_sessions WHERE token_hash=?1 AND expires_at>?2)",
            params![token_key(token), Utc::now().timestamp()],
            |row| row.get(0),
        )?)
    }

    pub fn logout(&self, token: &str) -> Result<()> {
        self.0.execute(
            "DELETE FROM auth_sessions WHERE token_hash=?1",
            [token_key(token)],
        )?;
        Ok(())
    }

    pub fn settings(&self) -> Result<Option<Settings>> {
        let value: Option<String> = self
            .0
            .query_row("SELECT body FROM settings WHERE key='radio'", [], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(value
            .map(|value| serde_json::from_str(&value))
            .transpose()?)
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        self.0.execute("INSERT INTO settings VALUES('radio', ?1) ON CONFLICT(key) DO UPDATE SET body=excluded.body",
            [serde_json::to_string(settings)?])?;
        Ok(())
    }

    pub fn channel_gain(&self, serial: &str, freq_khz: u32) -> Result<Option<f32>> {
        let value: Option<f64> = self
            .0
            .query_row(
                "SELECT gain_db FROM channel_gains WHERE serial=?1 AND freq_khz=?2",
                params![serial, freq_khz],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value.map(|v| v as f32))
    }

    /// Starting gain for a frequency without its own entry: that of the nearest known station,
    /// because band-wide blockers and the antenna response change slowly with frequency.
    pub fn nearest_channel_gain(&self, serial: &str, freq_khz: u32) -> Result<Option<f32>> {
        let value: Option<f64> = self
            .0
            .query_row(
                "SELECT gain_db FROM channel_gains WHERE serial=?1
                 ORDER BY ABS(freq_khz - ?2), freq_khz LIMIT 1",
                params![serial, freq_khz],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value.map(|v| v as f32))
    }

    pub fn save_channel_gain(
        &self,
        serial: &str,
        freq_khz: u32,
        gain_db: f32,
        snr_db: f32,
    ) -> Result<()> {
        self.0.execute(
            "INSERT INTO channel_gains (serial, freq_khz, gain_db, snr_db, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(serial, freq_khz) DO UPDATE SET
               gain_db=excluded.gain_db, snr_db=excluded.snr_db, updated_at=excluded.updated_at",
            params![
                serial,
                freq_khz,
                f64::from(gain_db),
                f64::from(snr_db),
                Utc::now().to_rfc3339()
            ],
        )?;
        Ok(())
    }

    pub fn clear_channel_gain(&self, serial: &str, freq_khz: u32) -> Result<()> {
        self.0.execute(
            "DELETE FROM channel_gains WHERE serial=?1 AND freq_khz=?2",
            params![serial, freq_khz],
        )?;
        Ok(())
    }

    pub fn dab_ensemble_gain(
        &self,
        serial: &str,
        freq_khz: u32,
    ) -> Result<Option<DabEnsembleGain>> {
        let value: Option<(i64, String, f64, f64)> = self
            .0
            .query_row(
                "SELECT rx_channel, antenna, gain_db, margin_db FROM dab_ensemble_gains WHERE serial=?1 AND freq_khz=?2",
                params![serial, freq_khz],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        Ok(value.map(|(rx_channel, antenna, gain_db, margin_db)| DabEnsembleGain {
            rx_channel: rx_channel.max(0) as usize,
            antenna,
            gain_db: gain_db as f32,
            margin_db: margin_db as f32,
        }))
    }

    pub fn save_dab_ensemble_gain(
        &self,
        serial: &str,
        freq_khz: u32,
        rx_channel: usize,
        antenna: &str,
        gain_db: f32,
        margin_db: f32,
    ) -> Result<()> {
        self.0.execute(
            "INSERT INTO dab_ensemble_gains (serial, freq_khz, rx_channel, antenna, gain_db, margin_db, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(serial, freq_khz) DO UPDATE SET
               rx_channel=excluded.rx_channel, antenna=excluded.antenna,
               gain_db=excluded.gain_db, margin_db=excluded.margin_db, updated_at=excluded.updated_at",
            params![
                serial,
                freq_khz,
                rx_channel as i64,
                antenna,
                f64::from(gain_db),
                f64::from(margin_db),
                Utc::now().to_rfc3339()
            ],
        )?;
        Ok(())
    }

    pub fn clear_dab_ensemble_gain(&self, serial: &str, freq_khz: u32) -> Result<()> {
        self.0.execute(
            "DELETE FROM dab_ensemble_gains WHERE serial=?1 AND freq_khz=?2",
            params![serial, freq_khz],
        )?;
        Ok(())
    }

    pub fn stations(&self, band: Option<Band>) -> Result<Vec<Station>> {
        stations(&self.0, band)
    }

    pub fn station(&self, id: &str) -> Result<Option<Station>> {
        let value: Option<String> = self
            .0
            .query_row("SELECT body FROM stations WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .optional()?;
        value.as_deref().map(Station::from_saved).transpose()
    }

    pub fn at_frequency(
        &self,
        band: Band,
        freq: u32,
        service: Option<&str>,
    ) -> Result<Option<Station>> {
        let id: Option<String> = self.0.query_row(
            "SELECT id FROM stations WHERE band=?1 AND freq_khz=?2 AND COALESCE(service_id, '')=COALESCE(?3, '')",
            params![band.key(), freq, service], |row| row.get(0)).optional()?;
        id.map(|id| self.station(&id))
            .transpose()
            .map(Option::flatten)
    }

    pub fn upsert(&mut self, mut station: Station) -> Result<Station> {
        if station
            .rds_ps
            .as_deref()
            .is_some_and(|ps| !crate::rds::valid_ps(ps))
        {
            station.rds_ps = None;
        }
        let transaction = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let previous: Option<String> = transaction.query_row(
            "SELECT body FROM stations WHERE band=?1 AND freq_khz=?2 AND COALESCE(service_id, '')=COALESCE(?3, '')",
            params![station.band.key(), station.freq_khz, station.service_id], |row| row.get(0)).optional()?;
        if let Some(previous) = previous {
            let old = Station::from_saved(&previous)?;
            station.id = old.id;
            if station.band == Band::Dab {
                station.dab_dls = station.dab_dls.or(old.dab_dls);
                station.stereo |= old.stereo;
            }
            station.favorite = old.favorite;
            station.custom_name = old.custom_name;
            station.logo_source = old.logo_source;
            station.logo_url = old.logo_url;
            station.logo_thumb_url = old.logo_thumb_url;
            station.dab_slide_hash = old.dab_slide_hash;
            station.dominant_color = old.dominant_color;
            station.accent_color = old.accent_color;
            let same_program =
                station.rds_pi.is_none() || old.rds_pi.is_none() || station.rds_pi == old.rds_pi;
            if same_program {
                if station.band == Band::Fm && station.rds_ps.is_none() {
                    station.name = old.name;
                }
                station.rds_ps = station.rds_ps.or(old.rds_ps);
                station.rds_rt = station.rds_rt.or(old.rds_rt);
                station.rds_pty = station.rds_pty.or(old.rds_pty);
                station.rds_pi = station.rds_pi.or(old.rds_pi);
            }
        }
        transaction.execute(
            "INSERT INTO stations VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(id) DO UPDATE SET body=excluded.body",
            params![
                station.id,
                station.band.key(),
                station.freq_khz,
                station.service_id,
                serde_json::to_string(&station)?
            ],
        )?;
        following::refresh_links(&transaction)?;
        transaction.commit()?;
        Ok(station)
    }

    pub fn edit(&self, station: &Station) -> Result<()> {
        let tx = self.0.unchecked_transaction()?;
        let previous = self.station(&station.id)?;
        let count = tx.execute(
            "UPDATE stations SET body=?2 WHERE id=?1",
            params![station.id, serde_json::to_string(station)?],
        )?;
        if count == 1 {
            if previous.is_some_and(|old| {
                old.rds_pi != station.rds_pi
                    || old.rds_ps != station.rds_ps
                    || old.name != station.name
                    || old.dab_linked_pi != station.dab_linked_pi
                    || old.dab_fm != station.dab_fm
            }) {
                following::refresh_links(&tx)?;
            }
            tx.commit()?;
            Ok(())
        } else {
            Err(anyhow!("İstasyon bulunamadı"))
        }
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        let tx = self.0.unchecked_transaction()?;
        tx.execute("DELETE FROM stations WHERE id=?1", [id])?;
        following::refresh_links(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn start_scan(&self, id: &str, band: &str) -> Result<()> {
        self.0.execute(
            "INSERT INTO scan_history (id, band, started_at, status) VALUES(?1, ?2, ?3, 'running')",
            params![id, band, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn scan_count(&self, id: &str, count: u32) -> Result<()> {
        self.0.execute(
            "UPDATE scan_history SET found_count=?2 WHERE id=?1",
            params![id, count],
        )?;
        Ok(())
    }

    pub fn finish_scan(&self, id: &str, status: &str, count: u32) -> Result<()> {
        self.0.execute(
            "UPDATE scan_history SET finished_at=?2, status=?3, found_count=?4 WHERE id=?1",
            params![id, Utc::now().to_rfc3339(), status, count],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dab_display_name_removes_only_one_numbered_prefix() {
        for (label, expected) in [
            (" 19-TRT HABER ", "TRT HABER"),
            ("05-Kalp FM", "Kalp FM"),
            ("01-BEST FM", "BEST FM"),
            ("10-45'lik", "45'lik"),
            ("7 .  Rock FM", "Rock FM"),
            ("45'lik", "45'lik"),
            ("1012-FM", "1012-FM"),
            ("01-02-Radyo", "02-Radyo"),
            ("10-", "4830"),
        ] {
            let station = Station::dab(225648, 0x4830, label);
            assert_eq!(station.name, expected);
            assert_eq!(station.dab_label.as_deref(), Some(label));
            let saved = Station::from_saved(&serde_json::to_string(&station).unwrap()).unwrap();
            assert_eq!(saved.name, expected);
            assert_eq!(saved.dab_label.as_deref(), Some(label));
        }
    }

    #[test]
    fn saved_dab_station_recovers_legacy_label() {
        let mut station = Station::dab(225648, 0x4830, "10-45'lik");
        station.name = station.dab_label.take().unwrap();
        let saved = Station::from_saved(&serde_json::to_string(&station).unwrap()).unwrap();
        assert_eq!(saved.name, "45'lik");
        assert_eq!(saved.dab_label.as_deref(), Some("10-45'lik"));
    }

    #[test]
    fn upsert_preserves_manual_logo_and_user_fields() {
        let mut db = Database::open(Path::new(":memory:"), "2026").unwrap();
        let mut station = db.upsert(Station::fm(88400)).unwrap();
        station.favorite = true;
        station.custom_name = Some("Ev radyosu".into());
        station.logo_source = "manual".into();
        station.logo_url = Some("/api/v1/logos/fm-88400.png".into());
        station.logo_thumb_url = Some("/api/v1/logos/fm-88400-thumb.png".into());
        station.dominant_color = "#123456".into();
        station.accent_color = "#ABCDEF".into();
        db.edit(&station).unwrap();
        let mut found = Station::fm(88400);
        found.id = "scan-provisional-id".into();
        found.service_id = Some(String::new());
        found.rds_ps = Some("TRT FM  ".into());
        found.signal_db = 27.0;
        let updated = db.upsert(found).unwrap();
        assert_eq!(db.stations(None).unwrap().len(), 1);
        assert_eq!(updated.id, station.id);
        assert!(updated.favorite);
        assert_eq!(updated.custom_name, station.custom_name);
        assert_eq!(updated.logo_source, "manual");
        assert_eq!(updated.logo_url, station.logo_url);
        assert_eq!(updated.logo_thumb_url, station.logo_thumb_url);
        assert_eq!(updated.dominant_color, station.dominant_color);
        assert_eq!(updated.accent_color, station.accent_color);
        assert_eq!(updated.rds_ps.as_deref(), Some("TRT FM  "));
        assert_eq!(updated.signal_db, 27.0);
    }

    #[test]
    fn channel_gains_persist_and_legacy_settings_deserialize() {
        let db = Database::open(Path::new(":memory:"), "2026").unwrap();
        assert_eq!(db.channel_gain("TEST0001", 92000).unwrap(), None);
        db.save_channel_gain("TEST0001", 92000, 44.0, 21.5).unwrap();
        assert_eq!(db.channel_gain("TEST0001", 92000).unwrap(), Some(44.0));
        db.save_channel_gain("TEST0001", 92000, 40.0, 22.0).unwrap();
        assert_eq!(db.channel_gain("TEST0001", 92000).unwrap(), Some(40.0));
        db.save_channel_gain("TEST0001", 104000, 26.0, 22.0).unwrap();
        assert_eq!(db.nearest_channel_gain("TEST0001", 95000).unwrap(), Some(40.0));
        assert_eq!(db.nearest_channel_gain("TEST0001", 101000).unwrap(), Some(26.0));
        assert_eq!(db.nearest_channel_gain("other", 95000).unwrap(), None);
        db.clear_channel_gain("TEST0001", 92000).unwrap();
        assert_eq!(db.channel_gain("TEST0001", 92000).unwrap(), None);

        let legacy = r#"{"dab_fm_auto":false,"rf_gain_db":44.0,"rf_agc":true,"deemphasis_us":50,"fm_scan_threshold_db":10.0,"source_mode":"auto"}"#;
        let parsed: Settings = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.rf_gain_mode, GainMode::ChannelAuto);
        assert_eq!(parsed.dab_gain_mode, GainMode::ChannelAuto);
        assert_eq!(parsed.dab_gain_db, 44.0);
        assert!(!parsed.fm_diversity);

        // DAB+ ensemble gains are persisted separately from FM channel gains.
        assert_eq!(db.dab_ensemble_gain("TEST0001", 220352).unwrap(), None);
        db.save_dab_ensemble_gain("TEST0001", 220352, 0, "RX2", 42.0, 11.2)
            .unwrap();
        db.save_dab_ensemble_gain("TEST0001", 227360, 1, "TX/RX", 45.0, 10.4)
            .unwrap();
        db.save_channel_gain("TEST0001", 92000, 34.0, 22.0).unwrap();
        assert_eq!(
            db.dab_ensemble_gain("TEST0001", 220352).unwrap(),
            Some(DabEnsembleGain {
                rx_channel: 0,
                antenna: "RX2".into(),
                gain_db: 42.0,
                margin_db: 11.2,
            })
        );
        assert_eq!(
            db.dab_ensemble_gain("TEST0001", 227360).unwrap(),
            Some(DabEnsembleGain {
                rx_channel: 1,
                antenna: "TX/RX".into(),
                gain_db: 45.0,
                margin_db: 10.4,
            })
        );
        db.clear_channel_gain("TEST0001", 92000).unwrap();
        assert!(db.dab_ensemble_gain("TEST0001", 220352).unwrap().is_some());
        db.clear_dab_ensemble_gain("TEST0001", 220352).unwrap();
        assert_eq!(db.dab_ensemble_gain("TEST0001", 220352).unwrap(), None);
    }
}
