use super::{Band, Database, Station};
use anyhow::Result;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize)]
pub struct Link {
    pub fm_id: String,
    pub dab_id: String,
    pub evidence: String,
}

#[derive(Serialize)]
pub struct UnifiedStation {
    pub id: String,
    pub name: String,
    pub fm: Vec<Station>,
    pub dab: Vec<Station>,
    pub links: Vec<Link>,
    pub active_source: Option<Band>,
}

impl UnifiedStation {
    pub fn contains(&self, id: &str) -> bool {
        self.fm
            .iter()
            .chain(&self.dab)
            .any(|station| station.id == id)
    }
}

fn broadcast_id(id: Option<&str>) -> Option<u16> {
    let value = u16::from_str_radix(id?, 16).ok()?;
    (value != 0).then_some(value)
}

fn normal(label: &str) -> String {
    label
        .chars()
        .flat_map(char::to_lowercase)
        .filter_map(|c| {
            Some(match c {
                'ı' => 'i',
                'ş' => 's',
                'ç' => 'c',
                'ğ' => 'g',
                'ü' => 'u',
                'ö' => 'o',
                c if c.is_alphanumeric() => c,
                _ => return None,
            })
        })
        .collect()
}

fn evidence(fm: &Station, dab: &Station) -> u8 {
    let pi = broadcast_id(fm.rds_pi.as_deref());
    if let Some(pi) = pi {
        if dab.dab_linked_pi.contains(&pi)
            || dab
                .dab_fm
                .iter()
                .any(|&(advertised, freq)| advertised == pi && freq == fm.freq_khz)
        {
            return 3;
        }
        if broadcast_id(dab.service_id.as_deref()) == Some(pi) {
            return 2;
        }
    } else if dab.dab_fm.iter().any(|&(_, freq)| freq == fm.freq_khz) {
        return 3;
    }
    if let Some(ps) = &fm.rds_ps {
        let name = normal(ps);
        if name.chars().count() >= 4 && name == normal(&dab.name) {
            return 1;
        }
    }
    0
}

fn links(rows: &[Station]) -> Vec<Link> {
    let mut candidates = Vec::new();
    let mut best_fm = BTreeMap::new();
    let mut best_dab = BTreeMap::new();
    for fm in rows.iter().filter(|row| row.band == Band::Fm) {
        for dab in rows.iter().filter(|row| row.band == Band::Dab) {
            let score = evidence(fm, dab);
            if score == 0 {
                continue;
            }
            candidates.push((&fm.id, &dab.id, score));
            for (best, id) in [(&mut best_fm, &fm.id), (&mut best_dab, &dab.id)] {
                let (top, count) = best.entry(id).or_insert((0, 0));
                if score > *top {
                    (*top, *count) = (score, 1);
                } else if score == *top {
                    *count += 1;
                }
            }
        }
    }
    candidates
        .into_iter()
        .filter_map(|(fm, dab, score)| {
            let (fm_top, fm_count) = best_fm[fm];
            let (dab_top, dab_count) = best_dab[dab];
            if score != fm_top || (score == 1 && (dab_top != 1 || fm_count != 1 || dab_count != 1))
            {
                return None;
            }
            Some(Link {
                fm_id: fm.clone(),
                dab_id: dab.clone(),
                evidence: match score {
                    3 => "fig",
                    2 => "pi_sid",
                    _ => "name",
                }
                .into(),
            })
        })
        .collect()
}

pub(super) fn refresh_links(db: &Connection) -> Result<()> {
    let links = links(&super::stations(db, None)?);
    db.execute("DELETE FROM station_links", [])?;
    for link in links {
        db.execute(
            "INSERT INTO station_links VALUES(?1, ?2, ?3)",
            params![link.fm_id, link.dab_id, link.evidence],
        )?;
    }
    Ok(())
}

impl Database {
    pub fn unified(&self, active: Option<&str>) -> Result<Vec<UnifiedStation>> {
        let rows = self.stations(None)?;
        let mut query = self
            .0
            .prepare("SELECT fm_id, dab_id, evidence FROM station_links ORDER BY fm_id, dab_id")?;
        let links = query
            .query_map([], |row| {
                Ok(Link {
                    fm_id: row.get(0)?,
                    dab_id: row.get(1)?,
                    evidence: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut neighbors = BTreeMap::<&str, Vec<&str>>::new();
        for link in &links {
            neighbors.entry(&link.fm_id).or_default().push(&link.dab_id);
            neighbors.entry(&link.dab_id).or_default().push(&link.fm_id);
        }
        let by_id: BTreeMap<_, _> = rows.iter().map(|row| (row.id.as_str(), row)).collect();
        let mut visited = BTreeSet::new();
        let mut result = Vec::new();
        for row in &rows {
            if visited.contains(row.id.as_str()) {
                continue;
            }
            let mut queue = vec![row.id.as_str()];
            let mut group = BTreeSet::new();
            while let Some(id) = queue.pop() {
                if visited.insert(id) {
                    group.insert(id);
                    if let Some(next) = neighbors.get(id) {
                        queue.extend(next);
                    }
                }
            }
            let (mut fm, mut dab): (Vec<_>, Vec<_>) = group
                .iter()
                .filter_map(|id| by_id.get(id).map(|row| (*row).clone()))
                .partition(|row| row.band == Band::Fm);
            let id = fm
                .first()
                .or(dab.first())
                .expect("station group")
                .id
                .clone();
            let strongest = |a: &Station, b: &Station| {
                b.signal_db.total_cmp(&a.signal_db).then(a.id.cmp(&b.id))
            };
            fm.sort_by(strongest);
            dab.sort_by(strongest);
            let primary = dab.first().or(fm.first()).expect("station group");
            result.push(UnifiedStation {
                id,
                name: primary
                    .custom_name
                    .as_ref()
                    .unwrap_or(&primary.name)
                    .clone(),
                links: links
                    .iter()
                    .filter(|link| group.contains(link.fm_id.as_str()))
                    .cloned()
                    .collect(),
                active_source: active
                    .filter(|id| group.contains(id))
                    .and_then(|id| by_id.get(id))
                    .map(|row| row.band),
                fm,
                dab,
            });
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_prioritizes_fig_then_id_then_unique_broadcast_label() {
        let mut exact = Station::fm(88400);
        exact.rds_pi = Some("3201".into());
        exact.rds_ps = Some("Farklı".into());
        let mut name = Station::fm(92000);
        name.rds_pi = Some("3202".into());
        name.rds_ps = Some("  KRAL FM ".into());
        let mut fig = Station::fm(95600);
        fig.rds_pi = Some("3203".into());
        let matched = Station::dab(225648, 0x3201, "TRT Radyo FM");
        let named = Station::dab(225648, 0x4322, "Kral-FM");
        let mut linked = Station::dab(225648, 0x4323, "Radyo");
        linked.dab_linked_pi = vec![0x3203];
        let all = vec![exact, name, fig, matched, named, linked];
        let found = links(&all);
        assert_eq!(
            found
                .iter()
                .map(|link| link.evidence.as_str())
                .collect::<Vec<_>>(),
            ["pi_sid", "name", "fig"]
        );
        let duplicate = Station::dab(227360, 0x4325, "Kral FM");
        assert_eq!(links(&[all, vec![duplicate]].concat()).len(), 2);
    }

    #[test]
    fn name_link_survives_missing_ps_until_conflicting_pi() {
        let mut db = Database::open(std::path::Path::new(":memory:"), "2026").unwrap();
        db.upsert(Station::dab(225648, 0x4830, "05-Kral-FM"))
            .unwrap();
        let rds = |pi: &str, ps: Option<&str>| crate::rds::RdsState {
            pi: Some(pi.into()),
            ps: ps.map(str::to_owned),
            locked: true,
            ..Default::default()
        };
        let mut fm = Station::fm(92000);
        fm.apply_rds(&rds("3202", Some("KRAL FM ")));
        let mut fm = db.upsert(fm).unwrap();
        for ps in [None, Some("        "), Some("KRAL")] {
            fm.apply_rds(&rds("3202", ps));
            db.edit(&fm).unwrap();
            let mut scan = Station::fm(92000);
            scan.rds_ps = ps.map(str::to_owned);
            fm = db.upsert(scan).unwrap();
            assert_eq!(fm.rds_ps.as_deref(), Some("KRAL FM "));
            assert_eq!(fm.name, "KRAL FM");
            let unified = db.unified(None).unwrap();
            assert_eq!(unified[0].name, "Kral-FM");
            assert_eq!(unified[0].links[0].evidence, "name");
        }

        fm.apply_rds(&rds("4830", None));
        db.edit(&fm).unwrap();
        assert_eq!(fm.rds_ps, None);
        assert_eq!(fm.name, "92.0 MHz");
        assert_eq!(db.unified(None).unwrap()[0].links[0].evidence, "pi_sid");

        fm.apply_rds(&rds("3230", Some("YENI FM ")));
        db.edit(&fm).unwrap();
        assert_eq!(fm.name, "YENI FM");
        assert_eq!(db.unified(None).unwrap().len(), 2);
    }

    #[test]
    fn saves_links_and_rebuilds_after_station_removal() {
        let temp =
            std::env::temp_dir().join(format!("memre-links-{:016x}.sqlite", rand::random::<u64>()));
        let mut db = Database::open(&temp, "2026").unwrap();
        let mut fm = Station::fm(88400);
        fm.rds_pi = Some("3201".into());
        db.upsert(fm).unwrap();
        let dab = db.upsert(Station::dab(225648, 0x3201, "Radyo")).unwrap();
        let saved: u32 =
            db.0.query_row("SELECT count(*) FROM station_links", [], |row| row.get(0))
                .unwrap();
        assert_eq!(saved, 1);
        drop(db);
        let db = Database::open(&temp, "2026").unwrap();
        let groups = db.unified(Some(&dab.id)).unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].active_source, Some(Band::Dab));
        db.delete(&dab.id).unwrap();
        assert!(db.unified(None).unwrap()[0].links.is_empty());
        drop(db);
        std::fs::remove_file(temp).unwrap();
    }
}
