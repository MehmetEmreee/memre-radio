use rustfft::num_complex::Complex32;
use serde::Serialize;
use std::f32::consts::TAU;

const OFFSETS: [u32; 5] = [0x0fc, 0x198, 0x168, 0x1b4, 0x350];
// IEC 62106 RDS programme types (Europe), indexed by the five on-air bits.
const PTY: [&str; 32] = [
    "Tanımsız",
    "Haber",
    "Güncel",
    "Bilgi",
    "Spor",
    "Eğitim",
    "Drama",
    "Kültür",
    "Bilim",
    "Çeşitli",
    "Pop Müzik",
    "Rock Müzik",
    "Hafif Müzik",
    "Hafif Klasik",
    "Ciddi Klasik",
    "Diğer Müzik",
    "Hava Durumu",
    "Finans",
    "Çocuk",
    "Sosyal",
    "Din",
    "Telefon Bağlantısı",
    "Seyahat",
    "Hobi",
    "Caz",
    "Amerikan Kır Müziği",
    "Ulusal Müzik",
    "Nostalji",
    "Halk Müziği",
    "Belgesel",
    "Alarm Testi",
    "Alarm",
];

pub fn pty_label(code: u8) -> &'static str {
    PTY[usize::from(code)]
}

// IEC 62106-4 table 5, the RDS version of EBU Latin.
const EXTENDED: [&str; 8] = [
    "áàéèíìóòúùÑÇŞß¡Ĳ",
    "âäêëîïôöûüñçşğıĳ",
    "ªα©‰Ğěňőπ€£$←↑→↓",
    "º¹²³±İńűµ¿÷°¼½¾§",
    "ÁÀÉÈÍÌÓÒÚÙŘČŠŽÐĿ",
    "ÂÄÊËÎÏÔÖÛÜřčšžđŀ",
    "ÃÅÆŒŷÝÕØÞŊŔĆŚŹŦð",
    "ãåæœŵýõøþŋŕćśźŧ�",
];

fn character(code: u8) -> char {
    match code {
        10 => '\n',
        13 => '\r',
        0x24 => '¤',
        0x5e => '―',
        0x60 => '║',
        0x7e => '¯',
        0x20..=0x7d => code as char,
        0x80..=0xff => EXTENDED[(code as usize - 128) / 16]
            .chars()
            .nth(code as usize % 16)
            .unwrap(),
        _ => '�',
    }
}

fn encode_text(text: &str) -> impl Iterator<Item = u8> + '_ {
    text.chars().map(|ch| {
        let ch = match ch {
            '’' => '\'',
            '–' | '—' => '-',
            _ => ch,
        };
        (0..u8::MAX)
            .find(|&code| character(code) == ch)
            .unwrap_or(b'?')
    })
}

fn syndrome(mut word: u32) -> u32 {
    for bit in (10..26).rev() {
        if word & (1 << bit) != 0 {
            word ^= 0x5b9 << (bit - 10);
        }
    }
    word
}

fn block(data: u16, offset: usize) -> u32 {
    let word = u32::from(data) << 10;
    word | (syndrome(word) ^ OFFSETS[offset])
}

// A periodic, differentially encoded series of 0A and 2A groups.
pub struct Encoder {
    waveform: Vec<f32>,
}

const SHAPING_SAMPLES: usize = 32;
const SHAPING_RADIUS: i32 = 5;

fn shape(symbols: &[f32]) -> Vec<f32> {
    let sinc = |x: f32| {
        let angle = std::f32::consts::PI * x;
        if angle.abs() < 1e-6 {
            1.0
        } else {
            angle.sin() / angle
        }
    };
    // Inverse transform of cos(pi*f/4) for |f| <= 2, with frequency
    // measured in bit rates. The opposite impulses are half a bit apart.
    let impulse = |t: f32| 2.0 * (sinc(4.0 * t - 0.5) + sinc(4.0 * t + 0.5));
    let kernel: Vec<_> = (0..SHAPING_SAMPLES)
        .map(|phase| {
            let phase = phase as f32 / SHAPING_SAMPLES as f32;
            (-SHAPING_RADIUS..=SHAPING_RADIUS)
                .map(|offset| {
                    let t = phase - offset as f32;
                    let taper = 0.5
                        + 0.5
                            * (std::f32::consts::PI * (t - 0.5) / (SHAPING_RADIUS + 1) as f32)
                                .cos();
                    (impulse(t - 0.25) - impulse(t - 0.75)) * taper
                })
                .collect::<Vec<_>>()
        })
        .collect();
    let mut waveform = Vec::with_capacity(symbols.len() * SHAPING_SAMPLES + 1);
    for bit in 0..symbols.len() {
        let neighbors: Vec<_> = (-SHAPING_RADIUS..=SHAPING_RADIUS)
            .map(|offset| symbols[(bit as i32 + offset).rem_euclid(symbols.len() as i32) as usize])
            .collect();
        waveform.extend(kernel.iter().map(|taps| {
            taps.iter()
                .zip(&neighbors)
                .map(|(tap, symbol)| tap * symbol)
                .sum::<f32>()
        }));
    }
    let peak = waveform.iter().map(|value| value.abs()).fold(1.0, f32::max);
    for value in &mut waveform {
        *value /= peak;
    }
    waveform.push(waveform[0]);
    waveform
}

impl Encoder {
    pub fn new(pi: u16, pty: u8, ps: &str, rt: &str) -> Self {
        let mut name = [b' '; 8];
        name.iter_mut()
            .zip(encode_text(ps))
            .for_each(|(dst, src)| *dst = src);
        let mut text = [b' '; 64];
        let len = encode_text(rt).take(64).count();
        text.iter_mut()
            .zip(encode_text(rt))
            .for_each(|(dst, src)| *dst = src);
        if len < 64 {
            text[len] = 13;
        }
        let pages = (len + 1).min(64).div_ceil(4);
        let flags = 0x400 | u16::from(pty) << 5;
        let mut bits = Vec::new();
        let mut group = |data: [u16; 4]| {
            for (i, word) in data.into_iter().enumerate() {
                let encoded = block(word, i);
                bits.extend((0..26).rev().map(|bit| (encoded >> bit) & 1 != 0));
            }
        };
        for first_page in (0..pages).step_by(2) {
            for segment in 0..4 {
                group([
                    pi,
                    flags | segment as u16,
                    0xe0e0,
                    u16::from_be_bytes([name[segment * 2], name[segment * 2 + 1]]),
                ]);
            }
            for page in first_page..(first_page + 2).min(pages) {
                let i = page * 4;
                group([
                    pi,
                    0x2000 | flags | page as u16,
                    u16::from_be_bytes([text[i], text[i + 1]]),
                    u16::from_be_bytes([text[i + 2], text[i + 3]]),
                ]);
            }
        }
        let mut polarity = 1.0;
        let mut symbols: Vec<_> = bits
            .iter()
            .map(|&bit| {
                if bit {
                    polarity = -polarity;
                }
                polarity
            })
            .collect();
        if polarity < 0.0 {
            // Preserve differential polarity across repetition of the message.
            symbols.extend_from_within(..);
            for symbol in &mut symbols[bits.len()..] {
                *symbol = -*symbol;
            }
        }
        Self {
            waveform: shape(&symbols),
        }
    }

    pub fn baseband(&self, bit_time: f64) -> f32 {
        let time = bit_time * SHAPING_SAMPLES as f64;
        let index = time as usize % (self.waveform.len() - 1);
        let fraction = time.fract() as f32;
        let first = self.waveform[index];
        first + (self.waveform[index + 1] - first) * fraction
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct RdsState {
    pub freq_khz: u32,
    pub pi: Option<String>,
    pub ps: Option<String>,
    pub rt: Option<String>,
    pub rt_complete: bool,
    pub rt_group: Option<&'static str>,
    pub pty: Option<u8>,
    pub pty_label: Option<&'static str>,
    pub tp: bool,
    pub ta: bool,
    pub locked: bool,
}

pub(crate) fn valid_ps(ps: &str) -> bool {
    ps.chars().count() == 8 && !ps.trim().is_empty() && !ps.contains(['\r', '\n', '�'])
}

#[derive(Default)]
struct Blocks {
    reg: u32,
    count: u8,
    next: usize,
    words: [u16; 4],
    synchronized: bool,
    bad_blocks: u8,
    group_valid: bool,
}

impl Blocks {
    fn push(&mut self, bit: bool) -> Option<[u16; 4]> {
        self.reg = ((self.reg << 1) | u32::from(bit)) & 0x3ff_ffff;
        self.count = self.count.saturating_add(1);
        if self.count < 26 {
            return None;
        }
        let offset = if self.next == 2 && self.words[1] & 0x800 != 0 {
            4
        } else {
            self.next
        };
        let error = syndrome(self.reg) ^ OFFSETS[offset];
        let mut word = self.reg;
        if self.next == 0 {
            self.group_valid = true;
        }
        if error != 0 {
            let correction = self
                .synchronized
                .then(|| {
                    (0..26)
                        .map(|i| 1 << i)
                        .find(|&mask| syndrome(mask) == error)
                })
                .flatten();
            if let Some(mask) = correction {
                word ^= mask;
            } else {
                self.bad_blocks += 1;
                if !self.synchronized || self.bad_blocks >= 2 {
                    self.next = 0;
                    self.synchronized = false;
                    self.bad_blocks = 0;
                    return None;
                }
                self.group_valid = false;
                self.next = (self.next + 1) % 4;
                self.count = 0;
                return None;
            }
        }
        self.bad_blocks = 0;
        self.words[self.next] = (word >> 10) as u16;
        self.next = (self.next + 1) % 4;
        self.count = 0;
        if self.next == 0 && self.group_valid {
            self.synchronized = true;
            Some(self.words)
        } else {
            None
        }
    }
}

struct Timing {
    phase: f32,
    sum: Complex32,
    previous: Complex32,
    blocks: Blocks,
    quality: f32,
    carrier: Complex32,
    early: Complex32,
    late: Complex32,
}

impl Timing {
    fn new(phase: f32) -> Self {
        Self {
            phase,
            sum: Complex32::default(),
            previous: Complex32::default(),
            blocks: Blocks::default(),
            quality: 0.0,
            carrier: Complex32::default(),
            early: Complex32::default(),
            late: Complex32::default(),
        }
    }

    fn push(&mut self, baseband: Complex32, increment: f32) -> Option<[u16; 4]> {
        let (weight, slope) = (TAU * self.phase).sin_cos();
        self.sum += baseband * weight;
        self.early += baseband * (weight + 0.25 * slope);
        self.late += baseband * (weight - 0.25 * slope);
        self.phase += increment;
        if self.phase < 1.0 {
            return None;
        }
        self.phase -= 1.0;
        let power = self.sum.norm_sqr();
        self.quality += 0.02 * (power - self.quality);
        // Squaring removes BPSK polarity. The filtered double phase is the fine
        // Costas reference, while differential decisions tolerate phase ambiguity.
        self.carrier += (self.sum * self.sum - self.carrier) * 0.08;
        let phase = self.carrier.arg() * -0.5;
        let axis = Complex32::from_polar(1.0, phase);
        let bit = (self.sum * axis).re * (self.previous * axis).re < 0.0;
        if self.blocks.synchronized {
            let error = (self.early.norm_sqr() - self.late.norm_sqr()) / (power + 0.1);
            self.phase = (self.phase + (error * 0.005).clamp(-0.002, 0.002)).max(0.0);
        }
        self.previous = self.sum;
        self.sum = Complex32::default();
        self.early = Complex32::default();
        self.late = Complex32::default();
        self.blocks.push(bit)
    }
}

pub struct Decoder {
    frequency: u32,
    sample_rate: f32,
    state: RdsState,
    timing: [Timing; 8],
    selected: Option<usize>,
    oscillator: f32,
    filtered: [Complex32; 3],
    since_group: usize,
    ps: [[u8; 2]; 4],
    ps_count: [u8; 4],
    text: [u8; 64],
    text_mask: u16,
    text_mode: Option<(bool, bool)>,
}

impl Decoder {
    pub fn new(frequency: u32) -> Self {
        Self::with_sample_rate(frequency, 240_000.0)
    }

    pub fn with_sample_rate(frequency: u32, sample_rate: f32) -> Self {
        Self {
            frequency,
            sample_rate,
            state: RdsState {
                freq_khz: frequency,
                ..Default::default()
            },
            timing: std::array::from_fn(|i| Timing::new(i as f32 / 8.0)),
            selected: None,
            oscillator: 0.0,
            filtered: Default::default(),
            since_group: 0,
            ps: [[0; 2]; 4],
            ps_count: [0; 4],
            text: [0; 64],
            text_mask: 0,
            text_mode: None,
        }
    }

    pub fn state(&self) -> &RdsState {
        &self.state
    }

    pub fn push(&mut self, mpx: f32, pilot: Option<(f32, f32)>) {
        let mpx_rate = self.sample_rate;
        // Keep the RDS oscillator continuous across stereo pilot lock changes.
        let step = pilot.map_or(TAU * 19_000.0 / mpx_rate, |(_, step)| step);
        let rate = step / (TAU * 16.0);
        let lpf_alpha = (0.15 * (240_000.0 / mpx_rate)).min(0.45);
        let mut value = Complex32::from_polar(mpx, -self.oscillator);
        self.oscillator = (self.oscillator + 3.0 * step).rem_euclid(TAU);
        for section in &mut self.filtered {
            *section += (value - *section) * lpf_alpha;
            value = *section;
        }
        self.since_group += 1;
        if self.since_group == 2 * mpx_rate as usize / 5 {
            self.timing = std::array::from_fn(|i| Timing::new(i as f32 / 8.0));
            self.selected = None;
            self.ps_count = [0; 4];
        }
        if self.since_group == 2 * mpx_rate as usize {
            self.state.locked = false;
        }
        let strongest = self
            .timing
            .iter()
            .map(|timing| timing.quality)
            .fold(0.0_f32, f32::max);
        let mut candidate = None;
        for (i, timing) in self.timing.iter_mut().enumerate() {
            if self.selected.is_some_and(|selected| selected != i) {
                continue;
            }
            if let Some(group) = timing.push(value, rate) {
                if group[0] != 0 && timing.quality > 0.015 && timing.quality >= strongest * 0.82 {
                    candidate = Some((i, group));
                }
            }
        }
        if let Some((i, group)) = candidate {
            self.selected = Some(i);
            self.since_group = 0;
            self.group(group);
        }
    }

    fn group(&mut self, [a, b, c, d]: [u16; 4]) {
        let pi = format!("{a:04X}");
        if self.state.pi.as_ref().is_some_and(|old| old != &pi) {
            self.ps_count = [0; 4];
            self.text_mask = 0;
            self.text_mode = None;
            self.state = RdsState {
                freq_khz: self.frequency,
                ..Default::default()
            };
        }
        let pty = ((b >> 5) & 31) as u8;
        self.state.pi = Some(pi);
        self.state.pty = Some(pty);
        self.state.pty_label = Some(pty_label(pty));
        self.state.tp = b & 0x400 != 0;
        self.state.locked = true;
        match b >> 12 {
            0 => {
                self.state.ta = b & 0x10 != 0;
                let segment = (b & 3) as usize;
                let pair = d.to_be_bytes();
                if self.ps[segment] == pair {
                    self.ps_count[segment] = self.ps_count[segment].saturating_add(1);
                } else {
                    if self.ps_count[segment] != 0 {
                        self.ps_count = [0; 4];
                    }
                    self.ps[segment] = pair;
                    self.ps_count[segment] = 1;
                }
                if self.ps_count.iter().all(|&count| count >= 2) {
                    let ps: String = self.ps.iter().flatten().copied().map(character).collect();
                    if valid_ps(&ps) {
                        self.state.ps = Some(ps);
                    }
                }
            }
            2 => {
                let mode = (b & 0x10 != 0, b & 0x800 != 0);
                if self.text_mode != Some(mode) {
                    self.text_mask = 0;
                    self.text = [0; 64];
                    self.state.rt = None;
                    self.state.rt_complete = false;
                    self.state.rt_group = None;
                    self.text_mode = Some(mode);
                }
                let segment = (b & 15) as usize;
                tracing::debug!(
                    freq_khz = self.frequency,
                    group = if mode.1 { "2B" } else { "2A" },
                    ab = mode.0,
                    segment,
                    "RDS RadioText bölümü"
                );
                let width = if mode.1 { 2 } else { 4 };
                let index = segment * width;
                if width == 4 {
                    self.text[index..index + 2].copy_from_slice(&c.to_be_bytes());
                }
                self.text[index + width - 2..index + width].copy_from_slice(&d.to_be_bytes());
                self.text_mask |= 1 << segment;
                let prefix = self.text_mask.trailing_ones() as usize * width;
                let text = &self.text[..prefix];
                let terminator = text.iter().position(|&ch| ch == 13);
                let end = terminator.unwrap_or(prefix);
                let text: String = text[..end].iter().copied().map(character).collect();
                let text = text.trim_end();
                self.state.rt = (!text.is_empty()).then(|| text.to_owned());
                self.state.rt_complete = terminator.is_some() || prefix == 16 * width;
                self.state.rt_group = self
                    .state
                    .rt
                    .as_ref()
                    .map(|_| if mode.1 { "2B" } else { "2A" });
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn european_pty_decodes_the_five_transmitted_bits() {
        let mut decoder = Decoder::new(92000);
        for (code, label) in [
            (0, "Tanımsız"),
            (1, "Haber"),
            (8, "Bilim"),
            (10, "Pop Müzik"),
            (11, "Rock Müzik"),
            (12, "Hafif Müzik"),
            (25, "Amerikan Kır Müziği"),
            (30, "Alarm Testi"),
            (31, "Alarm"),
        ] {
            decoder.group([0x3230, 0x0403 | (code << 5), 0, 0]);
            assert_eq!(decoder.state().pty, Some(code as u8));
            assert_eq!(decoder.state().pty_label, Some(label));
        }
    }

    #[test]
    fn ps_requires_all_segments_to_be_verified_again_after_a_change() {
        let mut decoder = Decoder::new(92000);
        let send = |decoder: &mut Decoder, segment: u16, pair| {
            decoder.group([0x3230, segment, 0, u16::from_be_bytes(pair)]);
        };
        for _ in 0..2 {
            for (segment, pair) in [*b"KR", *b"AL", *b" F", *b"M "].into_iter().enumerate() {
                send(&mut decoder, segment as u16, pair);
            }
        }
        for _ in 0..2 {
            send(&mut decoder, 0, *b"YE");
        }
        assert_eq!(decoder.state().ps.as_deref(), Some("KRAL FM "));
        for _ in 0..2 {
            for (segment, pair) in [*b"NI", *b" F", *b"M "].into_iter().enumerate() {
                send(&mut decoder, segment as u16 + 1, pair);
            }
        }
        assert_eq!(decoder.state().ps.as_deref(), Some("YENI FM "));
        for _ in 0..2 {
            for segment in 0..4 {
                send(&mut decoder, segment, *b"  ");
            }
        }
        assert_eq!(decoder.state().ps.as_deref(), Some("YENI FM "));
    }

    #[test]
    fn turkish_rds_waveform_roundtrip() {
        let encoder = Encoder::new(0x3201, 10, "ŞĞİÖÜÇ  ", "ŞĞİÖÜÇ şğıöüç");
        let mut decoder = Decoder::new(88400);
        for n in 0..360_000 {
            let t = n as f64 / 240_000.0 + 0.023456;
            let carrier = (std::f64::consts::TAU * 57_000.0 * t + 0.9).cos() as f32;
            decoder.push(0.045 * carrier * encoder.baseband(t * 1187.5), None);
        }
        assert_eq!(decoder.state.pi.as_deref(), Some("3201"));
        assert_eq!(decoder.state.ps.as_deref(), Some("ŞĞİÖÜÇ  "));
        assert_eq!(decoder.state.rt.as_deref(), Some("ŞĞİÖÜÇ şğıöüç"));
    }

    #[test]
    fn radiotext_only_exposes_contiguous_segments_and_resets_on_ab_or_width_change() {
        let mut decoder = Decoder::new(102400);
        let group = |decoder: &mut Decoder, flags: u16, c, d| {
            decoder.group([
                0x321c,
                0x2000 | flags,
                u16::from_be_bytes(c),
                u16::from_be_bytes(d),
            ]);
        };
        group(&mut decoder, 2, *b"\r ", *b"  ");
        assert_eq!(decoder.state().rt, None);
        group(&mut decoder, 0, *b"AB", *b"CD");
        assert_eq!(decoder.state().rt.as_deref(), Some("ABCD"));
        assert!(!decoder.state().rt_complete);
        group(&mut decoder, 1, *b"EF", *b"GH");
        assert_eq!(decoder.state().rt.as_deref(), Some("ABCDEFGH"));
        assert!(decoder.state().rt_complete);
        assert_eq!(decoder.state().rt_group, Some("2A"));

        group(&mut decoder, 0x10 | 1, *b"LA", *b"TE");
        assert_eq!(decoder.state().rt, None);
        assert!(!decoder.state().rt_complete);
        group(&mut decoder, 0x800 | 0x10, *b"PI", *b"OK");
        assert_eq!(decoder.state().rt.as_deref(), Some("OK"));
        assert!(!decoder.state().rt_complete);
        group(&mut decoder, 0x800 | 0x10 | 1, *b"PI", *b"!\r");
        assert_eq!(decoder.state().rt.as_deref(), Some("OK!"));
        assert!(decoder.state().rt_complete);
        assert_eq!(decoder.state().rt_group, Some("2B"));
    }

    #[test]
    fn radiotext_2b_waveform_with_c_prime() {
        let pi = 0x321c;
        let mut polarity = 1.0;
        let mut symbols = Vec::new();
        for (segment, pair) in b"2B TEST\r".chunks_exact(2).enumerate() {
            let words = [
                pi,
                0x2800 | segment as u16,
                pi,
                u16::from_be_bytes([pair[0], pair[1]]),
            ];
            for (word, offset) in words.into_iter().zip([0, 1, 4, 3]) {
                let encoded = block(word, offset);
                for index in (0..26).rev() {
                    if encoded & (1 << index) != 0 {
                        polarity = -polarity;
                    }
                    symbols.push(polarity);
                }
            }
        }
        if polarity < 0.0 {
            let inverse: Vec<_> = symbols.iter().map(|symbol| -*symbol).collect();
            symbols.extend(inverse);
        }
        let encoder = Encoder {
            waveform: shape(&symbols),
        };
        let mut decoder = Decoder::new(102400);
        for n in 0..240_000 {
            let t = n as f64 / 240_000.0;
            let carrier = (std::f64::consts::TAU * 57_000.0 * t).cos() as f32;
            decoder.push(0.045 * carrier * encoder.baseband(t * 1187.5), None);
        }
        assert_eq!(decoder.state().rt.as_deref(), Some("2B TEST"));
        assert_eq!(decoder.state().rt_group, Some("2B"));
        assert!(decoder.state().rt_complete);
    }

    #[test]
    fn synchronized_crc_corrects_single_bit_and_accepts_c_prime() {
        let mut decoder = Blocks::default();
        for damage in [0, 1 << 17] {
            let mut result = None;
            for (i, value) in [0x3201, 0x0800, 0x3201, 0xabcd].into_iter().enumerate() {
                let word =
                    block(value, if i == 2 { 4 } else { i }) ^ if i == 3 { damage } else { 0 };
                for bit in (0..26).rev() {
                    result = decoder.push(word & (1 << bit) != 0);
                }
            }
            assert_eq!(result, Some([0x3201, 0x0800, 0x3201, 0xabcd]));
        }
    }
}
