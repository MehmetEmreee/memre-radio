// ETSI EN 300 401 §8.1.8, §8.1.15, §8.1.20: FM/RDS FI, national hard links,
// and FIG 0/13 User Application signalling (MOT SlideShow / SPI).
use std::collections::{BTreeMap, BTreeSet};

pub const UA_MOT_SLIDESHOW: u16 = 0x0002;
pub const UA_SPI_EPG: u16 = 0x0007;

#[derive(Default)]
struct LinkageSet {
    sid: u16,
    active: bool,
    pis: BTreeSet<u16>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserAppInfo {
    pub has_mot_slideshow: bool,
    pub xpad_app_ty: Option<u8>,
    pub has_spi: bool,
}

#[derive(Default)]
pub struct Signalling {
    sets: BTreeMap<u16, LinkageSet>,
    frequencies: BTreeMap<(bool, u16), BTreeSet<u32>>,
    user_apps: BTreeMap<u32, UserAppInfo>,
    spi_services: BTreeSet<u32>,
}

impl Signalling {
    pub fn read(&mut self, mut fib: &[u8]) {
        while let Some((&header, data)) = fib.split_first() {
            let length = usize::from(header & 31);
            let Some((fig, rest)) = data.split_at_checked(length) else {
                break;
            };
            if header == 0xff || fig.is_empty() {
                break;
            }
            if header >> 5 == 0 {
                match fig[0] {
                    0x06 | 0x86 => self.links(fig[0] == 0x86, &fig[1..]),
                    // FIG 0/13: User application information (MOT SlideShow, SPI/EPG).
                    b if (b & 0x1f) == 13 => self.user_applications(b & 0x20 != 0, &fig[1..]),
                    // Frequency information for other ensembles can also identify a linked PI.
                    0x15 | 0x55 | 0x95 | 0xd5 => self.frequency(fig[0], &fig[1..]),
                    _ => {}
                }
            }
            fib = rest;
        }
    }

    fn links(&mut self, continuation: bool, mut data: &[u8]) {
        while data.len() >= 2 {
            let flags = data[0];
            let lsn = u16::from_be_bytes([flags & 0x0f, data[1]]);
            let (active, hard, international) =
                (flags & 0x40 != 0, flags & 0x20 != 0, flags & 0x10 != 0);
            data = &data[2..];
            if flags & 0x80 == 0 {
                if hard && !international {
                    if let Some(set) = self.sets.get_mut(&lsn) {
                        set.active = active;
                        if !continuation {
                            set.pis.clear();
                        } // Change event for this database key.
                    }
                }
                continue;
            }
            let Some((&header, ids)) = data.split_first() else {
                break;
            };
            let count = usize::from(header & 15);
            let width = if international { 3 } else { 2 };
            let Some((ids, rest)) = ids.split_at_checked(count * width) else {
                break;
            };
            data = rest;
            // International links require ECC and must not be matched on PI alone.
            let qualifier = header >> 4;
            if international || !hard || !matches!(qualifier, 0 | 2) || count == 0 || lsn == 0 {
                continue;
            }
            let mut ids = ids
                .chunks_exact(2)
                .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]));
            if !continuation {
                let sid = ids.next().expect("key service");
                let set = self.sets.entry(lsn).or_default();
                if set.sid != sid {
                    set.pis.clear();
                }
                set.sid = sid;
                set.active = active;
            }
            if let Some(set) = self.sets.get_mut(&lsn) {
                set.active = active;
                if qualifier == 2 {
                    set.pis.extend(ids.filter(|pi| *pi != 0));
                }
            }
        }
    }

    fn user_applications(&mut self, pd: bool, mut data: &[u8]) {
        let sid_len = if pd { 4 } else { 2 };
        while data.len() > sid_len {
            let sid = if pd {
                u32::from_be_bytes([data[0], data[1], data[2], data[3]])
            } else {
                u32::from(u16::from_be_bytes([data[0], data[1]]))
            };
            let app_count = usize::from(data[sid_len] & 0x0f);
            data = &data[sid_len + 1..];
            for _ in 0..app_count {
                if data.len() < 2 {
                    return;
                }
                let ua_type = (u16::from(data[0]) << 3) | u16::from(data[1] >> 5);
                let ua_len = usize::from(data[1] & 0x1f);
                let Some((ua_data, rest)) = data[2..].split_at_checked(ua_len) else {
                    return;
                };
                data = rest;
                let info = self.user_apps.entry(sid).or_default();
                if ua_type == UA_MOT_SLIDESHOW {
                    info.has_mot_slideshow = true;
                    if !pd && ua_data.len() >= 2 {
                        let xpad = ua_data[0] & 0x1f;
                        if (2..=30).contains(&xpad) {
                            info.xpad_app_ty = Some(xpad);
                        }
                    }
                } else if ua_type == UA_SPI_EPG {
                    info.has_spi = true;
                    self.spi_services.insert(sid);
                }
            }
        }
    }

    pub fn user_app(&self, sid: u32) -> UserAppInfo {
        self.user_apps.get(&sid).cloned().unwrap_or_default()
    }

    pub fn spi_services(&self) -> Vec<u32> {
        self.spi_services.iter().copied().collect()
    }

    fn frequency(&mut self, fig: u8, mut data: &[u8]) {
        while data.len() >= 2 {
            let length = usize::from(data[1] & 31);
            let Some((mut list, rest)) = data[2..].split_at_checked(length) else {
                break;
            };
            data = rest;
            while list.len() >= 3 {
                let pi = u16::from_be_bytes([list[0], list[1]]);
                let flags = list[2];
                let Some((freqs, rest)) = list[3..].split_at_checked(usize::from(flags & 7)) else {
                    break;
                };
                list = rest;
                if flags >> 4 == 8 && pi != 0 {
                    let stored = self.frequencies.entry((fig & 0x40 != 0, pi)).or_default();
                    if fig & 0x80 == 0 {
                        stored.clear();
                    }
                    stored.extend(
                        freqs
                            .iter()
                            .filter(|code| (1..=204).contains(*code))
                            .map(|code| 87500 + u32::from(*code) * 100),
                    );
                }
            }
        }
    }

    pub fn services(&self, sid: u32) -> ServiceLinks {
        let Ok(sid) = u16::try_from(sid) else {
            return Default::default();
        };
        let known: Vec<_> = self.sets.values().filter(|set| set.sid == sid).collect();
        let linked: BTreeSet<_> = known
            .iter()
            .filter(|set| set.active)
            .flat_map(|set| set.pis.iter().copied())
            .collect();
        let mut frequencies = BTreeSet::new();
        let mut saw_fi = false;
        for pi in linked.iter().copied().chain(std::iter::once(sid)) {
            for other in [false, true] {
                if let Some(freqs) = self.frequencies.get(&(other, pi)) {
                    saw_fi = true;
                    frequencies.extend(freqs.iter().map(|&freq| (pi, freq)));
                }
            }
        }
        ServiceLinks {
            linked_pi: (!known.is_empty()).then(|| linked.into_iter().collect()),
            fm: saw_fi.then(|| frequencies.into_iter().collect()),
        }
    }
}

#[derive(Clone, Default)]
pub struct ServiceLinks {
    pub linked_pi: Option<Vec<u16>>,
    pub fm: Option<Vec<(u16, u32)>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn national_active_hard_link_and_fm_frequency_with_valid_bounds() {
        let mut fig = Signalling::default();
        fig.read(&[
            8, 6, 0xe0, 1, 0x22, 0x32, 1, 0x32, 2, 7, 0x15, 0, 4, 0x32, 2, 0x81, 45, 0xff,
        ]);
        let service = fig.services(0x3201);
        assert_eq!(service.linked_pi, Some(vec![0x3202]));
        assert_eq!(service.fm, Some(vec![(0x3202, 92000)]));
        fig.read(&[3, 6, 0x20, 1, 0xff]); // Deactivate this LSN.
        assert_eq!(fig.services(0x3201).linked_pi, Some(vec![]));
        fig.read(&[31, 6, 0xff]); // Truncated FIG.
        assert_eq!(fig.services(0x3201).linked_pi, Some(vec![]));
    }

    #[test]
    fn accepts_rds_pi_continuation_after_dab_key_service() {
        let mut fig = Signalling::default();
        fig.read(&[
            6, 6, 0xe0, 1, 0x01, 0x32, 1, 6, 0x86, 0xe0, 1, 0x21, 0x32, 2, 0xff,
        ]);
        assert_eq!(fig.services(0x3201).linked_pi, Some(vec![0x3202]));
        assert_eq!(fig.services(0x3202).linked_pi, None);
    }

    #[test]
    fn parses_fig_0_13_mot_slideshow_and_spi_signalling() {
        let mut fig = Signalling::default();
        // Programme service (P/D=0): SId=0x3209, SCIdS=0, NoApps=1, UAtype=0x0002 (MOT SLS),
        // len=2, X-PAD AppTy=12, DSCTy=60 (MOT).
        // Data service (P/D=1): SId=0xE0100001, SCIdS=0, NoApps=1, UAtype=0x0007 (SPI/EPG), len=0.
        fig.read(&[
            8, 0x0d, 0x32, 0x09, 0x01, 0x00, 0x42, 0x0c, 0x3c, // FIG 0/13 P/D=0
            8, 0x2d, 0xe0, 0x10, 0x00, 0x01, 0x01, 0x00, 0xe0, // FIG 0/13 P/D=1
            0xff,
        ]);
        let app = fig.user_app(0x3209);
        assert!(app.has_mot_slideshow);
        assert_eq!(app.xpad_app_ty, Some(12));
        assert!(!app.has_spi);
        assert_eq!(fig.spi_services(), vec![0xe010_0001]);
        assert!(fig.user_app(0xe010_0001).has_spi);
    }
}
