use rayon::prelude::*;
use crate::hash::FxHasher;
use crate::listing::{attr, Entry, Listing, PropKey};
use crate::{fmt, name, recycle};
use std::cmp::Ordering;
use std::hash::Hasher;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash, serde::Serialize, serde::Deserialize)]
pub enum SortField {
    #[default]
    Name,
    Modified,
    Type,
    Size,
    Origin,
    Created,
    Tag,
    Accessed,
    Items,
    Free,
    FileSystem,
    Percent,
    Volume,
    FolderUsage,
    Folders,
    Files,
    Attributes,
    Dimensions,
    Duration,
    Artist,
    Version,
    GitHash,
}

impl SortField {
    pub const ALL: [SortField; 22] = [
        Self::Name,
        Self::Modified,
        Self::Type,
        Self::Size,
        Self::Origin,
        Self::Created,
        Self::Tag,
        Self::Accessed,
        Self::Items,
        Self::Free,
        Self::FileSystem,
        Self::Percent,
        Self::Volume,
        Self::FolderUsage,
        Self::Folders,
        Self::Files,
        Self::Attributes,
        Self::Dimensions,
        Self::Duration,
        Self::Artist,
        Self::Version,
        Self::GitHash,
    ];

    pub fn is_shell(self) -> bool {
        matches!(self, Self::Dimensions | Self::Duration | Self::Artist | Self::Version)
    }

    pub fn is_newer_than_0_7(self) -> bool {
        self.is_shell() || self == Self::GitHash
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash, serde::Serialize, serde::Deserialize)]
pub enum Folders {
    #[default]
    First,
    Last,
    Mixed,
    HiddenLast,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash, serde::Serialize, serde::Deserialize)]
pub struct SortSpec {
    pub field: SortField,
    pub descending: bool,
    pub folders: Folders,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash, serde::Serialize, serde::Deserialize)]
pub enum GroupField {
    #[default]
    None,
    Name,
    Type,
    Size,
    Modified,
    Created,
    Origin,
    Tag,
    Accessed,
    Items,
    Free,
    FileSystem,
    Percent,
    Volume,
    FolderUsage,
    Dimensions,
    Duration,
    Artist,
    Version,
}

impl GroupField {
    pub const ALL: [GroupField; 19] = [
        Self::None,
        Self::Name,
        Self::Type,
        Self::Size,
        Self::Modified,
        Self::Created,
        Self::Origin,
        Self::Tag,
        Self::Accessed,
        Self::Items,
        Self::Free,
        Self::FileSystem,
        Self::Percent,
        Self::Volume,
        Self::FolderUsage,
        Self::Dimensions,
        Self::Duration,
        Self::Artist,
        Self::Version,
    ];

    pub fn is_date(self) -> bool {
        matches!(self, Self::Modified | Self::Created | Self::Accessed)
    }

    pub fn is_shell(self) -> bool {
        matches!(self, Self::Dimensions | Self::Duration | Self::Artist | Self::Version)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash, serde::Serialize, serde::Deserialize)]
pub enum DateUnit {
    Year,
    #[default]
    Month,
    Day,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash, serde::Serialize, serde::Deserialize)]
pub struct GroupSpec {
    pub field: GroupField,
    pub descending: bool,
    pub unit: DateUnit,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub struct ViewSpec {
    pub sort: SortSpec,
    pub group: GroupSpec,
    pub show_hidden: bool,
    pub show_system: bool,
    pub hide_dotfiles: bool,
    pub show_streams: bool,
    pub utc_offset_min: i32,
    pub today: i64,
    pub deep: bool,
    pub tree: bool,
    pub hide_dirs: bool,
    pub hide_files: bool,
    pub hide_companions: bool,
}

impl ViewSpec {
    pub fn needs_props(&self) -> bool {
        self.sort.field.is_shell() || self.group.field.is_shell()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum CaseMode {
    #[default]
    Insensitive,
    Sensitive,
}

const SYMBOLS: u8 = 0x02;
const DIGITS: u8 = 0x48;
const LETTERS: u8 = 0x50;
const SIZE_LIMITS: [u64; 6] = [1, 16 << 10, 1 << 20, 128 << 20, 1 << 30, 4 << 30];
pub const UNSPECIFIED: u64 = u64::MAX;
const PARALLEL_SORT: usize = 1 << 15;
const CHECKS_PER_THREAD: usize = 1 << 14;

#[derive(Clone, Debug)]
pub struct SortKeys {
    case: CaseMode,
    blob: Vec<u8>,
    offs: Vec<u32>,
    prefix: Vec<u64>,
}

impl SortKeys {
    pub fn new(case: CaseMode) -> Self {
        Self { case, blob: Vec::new(), offs: vec![0], prefix: Vec::new() }
    }

    pub fn case(&self) -> CaseMode {
        self.case
    }

    pub fn len(&self) -> usize {
        self.prefix.len()
    }

    pub fn is_empty(&self) -> bool {
        self.prefix.is_empty()
    }

    pub fn push(&mut self, name: &[u8]) {
        let start = self.blob.len();
        encode_key(name, self.case, &mut self.blob);
        self.offs.push(self.blob.len() as u32);
        let k = &self.blob[start..];
        let mut p = [0u8; 8];
        let n = k.len().min(8);
        p[..n].copy_from_slice(&k[..n]);
        self.prefix.push(u64::from_be_bytes(p));
    }

    pub(crate) fn push_change(&mut self, name: &[u8]) {
        use crate::listing::reserve_change;
        reserve_change(&mut self.blob, name.len().saturating_mul(3));
        reserve_change(&mut self.offs, 1);
        reserve_change(&mut self.prefix, 1);
        self.push(name);
    }

    pub fn relabel_last(&mut self, name: &[u8]) {
        if self.prefix.pop().is_some() {
            self.offs.pop();
            self.blob.truncate(self.offs.last().copied().unwrap_or(0) as usize);
            self.push(name);
        }
    }

    pub fn append(&mut self, part: SortKeys) {
        let base = self.blob.len() as u32;
        self.blob.extend_from_slice(&part.blob);
        self.offs.extend(part.offs[1..].iter().map(|o| o + base));
        self.prefix.extend_from_slice(&part.prefix);
    }

    pub fn rebuild(&mut self, l: &Listing) {
        self.blob.clear();
        self.offs.truncate(1);
        self.prefix.clear();
        self.offs.reserve_exact(l.len());
        self.prefix.reserve_exact(l.len());
        for i in 0..l.len() as u32 {
            self.push_change(l.label(i));
        }
    }

    pub fn relabel(&mut self, l: &Listing) {
        if !l.labels.is_empty() {
            self.rebuild(l);
        }
    }

    pub fn shrink(&mut self) {
        self.blob.shrink_to_fit();
        self.offs.shrink_to_fit();
        self.prefix.shrink_to_fit();
    }

    #[inline]
    pub fn key(&self, i: u32) -> &[u8] {
        &self.blob[self.offs[i as usize] as usize..self.offs[i as usize + 1] as usize]
    }

    #[inline]
    fn cmp(&self, a: u32, b: u32) -> Ordering {
        self.prefix[a as usize].cmp(&self.prefix[b as usize]).then_with(|| self.key(a).cmp(self.key(b)))
    }
}

#[inline]
fn symbol_rank(b: u8) -> u8 {
    match b {
        0..=0x2F => b,
        0x3A..=0x40 => b - 0x3A + 48,
        0x5B..=0x60 => b - 0x5B + 55,
        _ => b - 0x7B + 61,
    }
}

pub fn encode_key(name: &[u8], case: CaseMode, out: &mut Vec<u8>) {
    let sensitive = case == CaseMode::Sensitive;
    let mut i = 0;
    while i < name.len() {
        let b = name[i];
        if b.is_ascii_digit() {
            let start = i;
            while i < name.len() && name[i].is_ascii_digit() {
                i += 1;
            }
            let run = &name[start..i];
            let sig = &run[run.iter().position(|&d| d != b'0').unwrap_or(run.len())..];
            out.push(DIGITS);
            out.push(sig.len().min(255) as u8);
            out.extend_from_slice(sig);
        } else if b < 0x80 {
            i += 1;
            let lower = b.to_ascii_lowercase();
            out.push(if lower.is_ascii_lowercase() {
                if sensitive {
                    LETTERS + 2 * (lower - b'a') + b.is_ascii_uppercase() as u8
                } else {
                    LETTERS + (lower - b'a')
                }
            } else {
                SYMBOLS + symbol_rank(b)
            });
        } else {
            let (cp, n) = name::decode(&name[i..]);
            i += n;
            push_letter(out, cp, sensitive);
        }
    }
}

const LATIN1_BASE: &[u8] = b"aaaaaa*ceeeeiiiidnooooo-ouuuuy-y";
const LATIN_A_BASE: &[u8] = concat!("aaaaaaccccccccdd", "ddeeeeeeeeeegggg", "gggghhhhiiiiiiii", "ii**jjkkklllllll", "lllnnnnnnnnnoooo", "oo**rrrrrrssssss", "ssttttttuuuuuuuu", "uuuuwwyyyzzzzzzs",).as_bytes();
const CYRILLIC: [char; 46] = ['а', 'б', 'в', 'г', 'ґ', 'д', 'ђ', 'ѓ', 'е', 'є', 'ж', 'з', 'ѕ', 'и', 'і', 'ї', 'й', 'ј', 'к', 'л', 'љ', 'м', 'н', 'њ', 'о', 'п', 'р', 'с', 'т', 'ћ', 'ќ', 'у', 'ў', 'ф', 'х', 'ц', 'ч', 'џ', 'ш', 'щ', 'ъ', 'ы', 'ь', 'э', 'ю', 'я'];
const GREEK: [char; 24] = ['α', 'β', 'γ', 'δ', 'ε', 'ζ', 'η', 'θ', 'ι', 'κ', 'λ', 'μ', 'ν', 'ξ', 'ο', 'π', 'ρ', 'σ', 'τ', 'υ', 'φ', 'χ', 'ψ', 'ω'];
const GREEK_LEAD: u8 = 0xCE;
const CYRILLIC_LEAD: u8 = 0xD0;

enum Letter {
    Latin(&'static [u8]),
    Script(u8, u8),
    Mark,
    Other(char),
}

fn table_base(table: &'static [u8], at: usize) -> Option<&'static [u8]> {
    table.get(at..at + 1).filter(|b| b[0].is_ascii_lowercase())
}

fn latin_base(c: char) -> Option<&'static [u8]> {
    match c {
        'æ' => Some(b"ae"),
        'ß' => Some(b"ss"),
        'ĳ' => Some(b"ij"),
        'œ' => Some(b"oe"),
        '\u{E0}'..='\u{FF}' => table_base(LATIN1_BASE, c as usize - 0xE0),
        '\u{100}'..='\u{17F}' => table_base(LATIN_A_BASE, c as usize - 0x100),
        'ǎ' | 'ȁ' | 'ȃ' => Some(b"a"),
        'ǐ' | 'ȉ' | 'ȋ' => Some(b"i"),
        'ǒ' | 'ơ' | 'ȍ' | 'ȏ' => Some(b"o"),
        'ǔ' | 'ư' | 'ǖ' | 'ǘ' | 'ǚ' | 'ǜ' | 'ȕ' | 'ȗ' => Some(b"u"),
        'ș' => Some(b"s"),
        'ț' => Some(b"t"),
        '\u{1EA1}'..='\u{1EB7}' => Some(b"a"),
        '\u{1EB9}'..='\u{1EC7}' => Some(b"e"),
        '\u{1EC9}'..='\u{1ECB}' => Some(b"i"),
        '\u{1ECD}'..='\u{1EE3}' => Some(b"o"),
        '\u{1EE5}'..='\u{1EF1}' => Some(b"u"),
        '\u{1EF3}'..='\u{1EF9}' => Some(b"y"),
        _ => None,
    }
}

const fn ranks<const N: usize>(alphabet: &[char], first: char) -> [u8; N] {
    let mut table = [u8::MAX; N];
    let mut i = 0;
    while i < alphabet.len() {
        table[alphabet[i] as usize - first as usize] = i as u8;
        i += 1;
    }
    table
}

const CYRILLIC_RANKS: [u8; 'ґ' as usize - 'а' as usize + 1] = ranks(&CYRILLIC, 'а');

fn script_rank(c: char) -> Option<(u8, u8)> {
    const GREEK_RANKS: [u8; 'ω' as usize - 'α' as usize + 1] = ranks(&GREEK, 'α');
    let base = match c {
        'ё' | 'ѐ' => 'е',
        'ѝ' => 'и',
        'ά' => 'α',
        'έ' => 'ε',
        'ή' => 'η',
        'ί' | 'ϊ' | 'ΐ' => 'ι',
        'ό' => 'ο',
        'ύ' | 'ϋ' | 'ΰ' => 'υ',
        'ώ' => 'ω',
        'ς' => 'σ',
        c => c,
    };
    let (lead, rank) = match base {
        'а'..='ґ' => (CYRILLIC_LEAD, CYRILLIC_RANKS[base as usize - 'а' as usize]),
        'α'..='ω' => (GREEK_LEAD, GREEK_RANKS[base as usize - 'α' as usize]),
        _ => return None,
    };
    (rank != u8::MAX).then_some((lead, rank))
}

fn letter(c: char) -> Letter {
    if ('\u{300}'..='\u{36F}').contains(&c) {
        return Letter::Mark;
    }
    if let Some(base) = latin_base(c) {
        return Letter::Latin(base);
    }
    match script_rank(c) {
        Some((lead, rank)) => Letter::Script(lead, rank),
        None => Letter::Other(c),
    }
}

#[inline]
fn push_letter(out: &mut Vec<u8>, cp: u32, sensitive: bool) {
    let Some(c) = char::from_u32(cp) else { return name::push_cp(out, cp) };
    let (weight, upper) = match c {
        'А'..='Я' => (Letter::Script(CYRILLIC_LEAD, CYRILLIC_RANKS[c as usize - 'А' as usize]), 1),
        'а'..='я' => (Letter::Script(CYRILLIC_LEAD, CYRILLIC_RANKS[c as usize - 'а' as usize]), 0),
        _ => {
            let lower = c.to_lowercase().next().unwrap_or(c);
            (letter(lower), u8::from(lower != c))
        }
    };
    match weight {
        Letter::Latin(base) if sensitive => out.extend(base.iter().map(|b| LETTERS + 2 * (b - b'a') + upper)),
        Letter::Latin(base) => out.extend(base.iter().map(|b| LETTERS + (b - b'a'))),
        Letter::Script(lead, rank) if sensitive => out.extend_from_slice(&[lead, 2 * rank + upper]),
        Letter::Script(lead, rank) => out.extend_from_slice(&[lead, rank]),
        Letter::Mark => {}
        Letter::Other(_) if sensitive => name::push_cp(out, cp),
        Letter::Other(l) => name::push_cp(out, l as u32),
    }
}

pub fn natural_cmp(a: &[u8], b: &[u8], case: CaseMode) -> Ordering {
    let (mut ka, mut kb) = (Vec::new(), Vec::new());
    encode_key(a, case, &mut ka);
    encode_key(b, case, &mut kb);
    ka.cmp(&kb).then_with(|| a.cmp(b))
}

#[inline]
fn ext_cmp(a: &[u8], b: &[u8]) -> Ordering {
    a.iter().map(u8::to_ascii_lowercase).cmp(b.iter().map(u8::to_ascii_lowercase))
}

#[inline]
pub fn concealed(attrs: u32, name: &[u8], v: &ViewSpec) -> bool {
    (attrs & attr::HIDDEN != 0 && !(v.show_hidden && (v.show_system || attrs & attr::SYSTEM == 0))) || (v.hide_dotfiles && name.first() == Some(&b'.'))
}

pub fn reveals_more(now: &ViewSpec, before: &ViewSpec) -> bool {
    (now.show_hidden && !before.show_hidden) || (now.show_system && !before.show_system) || (!now.hide_dotfiles && before.hide_dotfiles)
}

#[inline]
pub fn visible(l: &Listing, i: u32, v: &ViewSpec) -> bool {
    let a = l.entries[i as usize].attrs;
    a & attr::DELETED == 0 && !concealed(a, l.name(i), v) && (a & attr::STREAM == 0 || v.show_streams) && (a & attr::NESTED == 0 || v.deep || v.tree) && !(if a & attr::DIR != 0 { v.hide_dirs } else { v.hide_files })
}

pub fn initial(name: &[u8]) -> u64 {
    match name.first().map(u8::to_ascii_lowercase) {
        Some(b'a'..=b'h') => 0,
        Some(b'i'..=b'p') => 1,
        Some(b'q'..=b'z') => 2,
        _ => 3,
    }
}

pub fn bytes_bucket(n: u64) -> u64 {
    (SIZE_LIMITS.len() - SIZE_LIMITS.iter().position(|&lim| n < lim).unwrap_or(SIZE_LIMITS.len())) as u64
}

pub fn size_bucket(e: &Entry) -> u64 {
    if e.is_dir() && e.attrs & attr::SIZE_KNOWN == 0 {
        return UNSPECIFIED;
    }
    bytes_bucket(e.size)
}

pub fn date_bucket(ticks: i64, v: &ViewSpec) -> u64 {
    if ticks <= 0 {
        return UNSPECIFIED;
    }
    match v.today - fmt::local_days(ticks, v.utc_offset_min) {
        ..=0 => 0,
        1 => 1,
        2..=7 => 2,
        8..=31 => 3,
        32..=365 => 4,
        _ => 5,
    }
}

pub fn items_bucket(l: &Listing, i: u32) -> u64 {
    let Some(n) = l.stats(i).filter(|_| l.entries[i as usize].is_dir()).map(|s| s.items()) else { return UNSPECIFIED };
    match n {
        1000.. => 0,
        100.. => 1,
        10.. => 2,
        1.. => 3,
        0 => 4,
    }
}

pub fn percent_bucket(part: u64, whole: u64) -> u64 {
    if whole == 0 {
        return UNSPECIFIED;
    }
    9 - (part as u128 * 10 / whole as u128).min(9) as u64
}

pub fn known_size(e: &Entry) -> Option<u64> {
    (!e.is_dir() || e.attrs & attr::SIZE_KNOWN != 0).then_some(e.size)
}

pub fn used_permille(l: &Listing, i: u32) -> Option<u64> {
    let total = l.entries[i as usize].size;
    let (free, _) = l.drive(i)?;
    (total > 0).then(|| (total.saturating_sub(free) as u128 * 1000 / total as u128) as u64)
}

pub fn file_system(l: &Listing, i: u32) -> &[u8] {
    l.drive(i).map_or(&[], |d| d.1)
}

pub fn first_tag(mask: u32) -> u64 {
    if mask == 0 {
        32
    } else {
        mask.trailing_zeros() as u64
    }
}

#[inline]
fn tag_key(mask: u32) -> u64 {
    (!mask).reverse_bits() as u64
}

const MINUTE: u64 = 600_000_000;
const PIXEL_LIMITS: [u64; 3] = [640 * 480, 1920 * 1080, 4000 * 3000];
const DURATION_LIMITS: [u64; 2] = [5 * MINUTE, 30 * MINUTE];

#[inline]
fn prop(l: &Listing, i: u32) -> Option<&PropKey> {
    if l.props.is_empty() {
        None
    } else {
        l.props.get(&i)
    }
}

pub fn pixels(l: &Listing, i: u32) -> Option<(u64, u32)> {
    prop(l, i).and_then(|p| p.pixels)
}

pub fn duration(l: &Listing, i: u32) -> Option<u64> {
    prop(l, i).and_then(|p| p.duration)
}

pub fn artist(l: &Listing, i: u32) -> Option<&str> {
    prop(l, i).and_then(|p| p.artist.as_ref()).map(|a| &*a.0)
}

fn artist_key(l: &Listing, i: u32) -> &[u8] {
    prop(l, i).and_then(|p| p.artist.as_ref()).map_or(&[], |a| &*a.1)
}

pub fn version(l: &Listing, i: u32) -> Option<u64> {
    prop(l, i).and_then(|p| p.version)
}

fn limit_bucket(n: u64, limits: &[u64]) -> u64 {
    (limits.len() - limits.iter().position(|&lim| n < lim).unwrap_or(limits.len())) as u64
}

#[inline]
fn absent(l: &Listing, field: SortField, i: u32) -> bool {
    match field {
        SortField::Dimensions => pixels(l, i).is_none(),
        SortField::Duration => duration(l, i).is_none(),
        SortField::Artist => artist(l, i).is_none(),
        SortField::Version => version(l, i).is_none(),
        _ => false,
    }
}

pub fn group_key(l: &Listing, i: u32, v: &ViewSpec) -> (u64, bool) {
    if l.saved_servers != 0 {
        return (u64::from(i >= l.saved_servers), true);
    }
    let e = &l.entries[i as usize];
    match v.group.field {
        GroupField::None => (0, true),
        GroupField::Name => (initial(l.label(i)), true),
        GroupField::Type if e.is_dir() => (0, true),
        GroupField::Type => (ext_prefix(l.ext(i)).saturating_add(1), l.ext(i).len() <= 8),
        GroupField::Size => (size_bucket(e), true),
        GroupField::Modified => (date_bucket(e.modified, v), true),
        GroupField::Created => (date_bucket(e.created, v), true),
        GroupField::Accessed => (date_bucket(e.accessed, v), true),
        GroupField::Origin => (ext_prefix(recycle::origin(l, i)), recycle::origin(l, i).len() <= 8),
        GroupField::Tag => (first_tag(e.tags), true),
        GroupField::Items => (items_bucket(l, i), true),
        GroupField::Free => (l.drive(i).map_or(UNSPECIFIED, |d| bytes_bucket(d.0)), true),
        GroupField::FileSystem => match file_system(l, i) {
            [] => (UNSPECIFIED, true),
            fs => (ext_prefix(fs).min(UNSPECIFIED - 1), fs.len() <= 8),
        },
        GroupField::Percent => (used_permille(l, i).map_or(UNSPECIFIED, |p| percent_bucket(p, 1000)), true),
        GroupField::Volume => (known_size(e).map_or(UNSPECIFIED, |s| percent_bucket(s, l.volume)), true),
        GroupField::FolderUsage => (known_size(e).map_or(UNSPECIFIED, |s| percent_bucket(s, l.total)), true),
        GroupField::Dimensions => (pixels(l, i).map_or(UNSPECIFIED, |p| limit_bucket(p.0, &PIXEL_LIMITS)), true),
        GroupField::Duration => (duration(l, i).map_or(UNSPECIFIED, |d| limit_bucket(d, &DURATION_LIMITS)), true),
        GroupField::Artist => match artist(l, i) {
            None => (UNSPECIFIED, true),
            Some(a) => (ext_prefix(a.as_bytes()).min(UNSPECIFIED - 1), a.len() <= 8),
        },
        GroupField::Version => (version(l, i).map_or(UNSPECIFIED, |v| v >> 48), true),
    }
}

pub fn group_bytes(l: &Listing, i: u32, f: GroupField) -> &[u8] {
    if l.saved_servers != 0 {
        return &[];
    }
    match f {
        GroupField::Type => l.ext(i),
        GroupField::Origin => recycle::origin(l, i),
        GroupField::FileSystem => file_system(l, i),
        GroupField::Artist => artist(l, i).map_or(&[], str::as_bytes),
        _ => &[],
    }
}

pub fn group_cmp(l: &Listing, v: &ViewSpec, a: u32, b: u32) -> Ordering {
    if v.group.field == GroupField::None && l.saved_servers == 0 {
        return Ordering::Equal;
    }
    group_key(l, a, v).0.cmp(&group_key(l, b, v).0).then_with(|| group_tail_cmp(l, v, a, b))
}

#[inline]
fn group_tail_cmp(l: &Listing, v: &ViewSpec, a: u32, b: u32) -> Ordering {
    let f = v.group.field;
    ext_cmp(group_bytes(l, a, f), group_bytes(l, b, f))
}

pub const ATTRIBUTE_LETTERS: [(u32, char); 6] = [(attr::READONLY, 'R'), (attr::HIDDEN, 'H'), (attr::SYSTEM, 'S'), (attr::ARCHIVE_MARK, 'A'), (attr::COMPRESSED, 'C'), (attr::ENCRYPTED, 'E')];

fn attribute_key(attrs: u32) -> u64 {
    let mut key = [0u8; 8];
    let letters = ATTRIBUTE_LETTERS.iter().filter(|(bit, _)| attrs & bit != 0).map(|&(_, c)| c as u8);
    for (slot, letter) in key.iter_mut().zip(letters) {
        *slot = letter;
    }
    u64::from_be_bytes(key)
}

pub fn incremental(v: &ViewSpec) -> bool {
    v.group.field != GroupField::FolderUsage
}

pub fn group_id(l: &Listing, i: u32, v: &ViewSpec) -> u64 {
    let mut h = FxHasher::default();
    h.write_u64(group_key(l, i, v).0);
    for b in group_bytes(l, i, v.group.field) {
        h.write_u8(b.to_ascii_lowercase());
    }
    h.finish()
}

#[inline]
pub fn cmp(l: &Listing, k: &SortKeys, v: &ViewSpec, a: u32, b: u32) -> Ordering {
    group_cmp(l, v, a, b).then_with(|| item_cmp(l, k, v.sort, a, b))
}

#[inline]
fn item_cmp(l: &Listing, k: &SortKeys, spec: SortSpec, a: u32, b: u32) -> Ordering {
    let (ea, eb) = (&l.entries[a as usize], &l.entries[b as usize]);
    let dirs = folder_rank(spec.folders, ea).cmp(&folder_rank(spec.folders, eb));
    if dirs != Ordering::Equal {
        return dirs;
    }
    let missing = absent(l, spec.field, a).cmp(&absent(l, spec.field, b));
    if missing != Ordering::Equal {
        return missing;
    }
    let o = match spec.field {
        SortField::Name => Ordering::Equal,
        SortField::Size => ea.size.cmp(&eb.size),
        SortField::Modified => ea.modified.cmp(&eb.modified),
        SortField::Created => ea.created.cmp(&eb.created),
        SortField::Type => ext_cmp(l.ext(a), l.ext(b)),
        SortField::Origin => ext_cmp(recycle::origin(l, a), recycle::origin(l, b)),
        SortField::Tag => tag_key(ea.tags).cmp(&tag_key(eb.tags)),
        SortField::Accessed => ea.accessed.cmp(&eb.accessed),
        SortField::Volume | SortField::FolderUsage => ea.size.cmp(&eb.size),
        SortField::Items | SortField::Folders | SortField::Files | SortField::Free | SortField::Percent => primary(l, spec.field, a).cmp(&primary(l, spec.field, b)),
        SortField::FileSystem => ext_cmp(file_system(l, a), file_system(l, b)),
        SortField::Attributes => attribute_key(ea.attrs).cmp(&attribute_key(eb.attrs)),
        SortField::Dimensions => pixels(l, a).cmp(&pixels(l, b)),
        SortField::Duration => duration(l, a).cmp(&duration(l, b)),
        SortField::Artist => artist_key(l, a).cmp(artist_key(l, b)),
        SortField::Version => version(l, a).cmp(&version(l, b)),
        SortField::GitHash => l.git_hash(a).cmp(l.git_hash(b)),
    }
    .then_with(|| k.cmp(a, b))
    .then_with(|| l.name(a).cmp(l.name(b)));
    let o = if spec.descending { o.reverse() } else { o };
    o.then(a.cmp(&b))
}

#[inline]
fn folder_rank(folders: Folders, e: &Entry) -> u16 {
    match folders {
        Folders::First => !e.is_dir() as u16,
        Folders::Last => e.is_dir() as u16,
        Folders::Mixed => 0,
        Folders::HiddenLast => !e.is_dir() as u16 | (u16::from(e.attrs & attr::HIDDEN != 0) << 1),
    }
}

#[derive(Clone, Copy)]
struct Item<G> {
    gkey: G,
    primary: u64,
    name: u64,
    name2: u64,
    idx: u32,
    group: u16,
    exact: bool,
    gexact: bool,
}

#[inline]
fn key_word(key: &[u8], from: usize) -> u64 {
    let mut p = [0u8; 8];
    if let Some(rest) = key.get(from..) {
        let n = rest.len().min(8);
        p[..n].copy_from_slice(&rest[..n]);
    }
    u64::from_be_bytes(p)
}

fn ext_prefix(ext: &[u8]) -> u64 {
    let mut p = [0u8; 8];
    for (d, s) in p.iter_mut().zip(ext) {
        *d = s.to_ascii_lowercase();
    }
    u64::from_be_bytes(p)
}

fn primary(l: &Listing, field: SortField, i: u32) -> u64 {
    let e = &l.entries[i as usize];
    match field {
        SortField::Name => 0,
        SortField::Size | SortField::Volume | SortField::FolderUsage => e.size,
        SortField::Modified => e.modified as u64 ^ (1 << 63),
        SortField::Created => e.created as u64 ^ (1 << 63),
        SortField::Accessed => e.accessed as u64 ^ (1 << 63),
        SortField::Type => ext_prefix(l.ext(i)),
        SortField::Origin => ext_prefix(recycle::origin(l, i)),
        SortField::Tag => tag_key(e.tags),
        SortField::Items => l.stats(i).filter(|_| e.is_dir()).map_or(0, |s| s.items() + 1),
        SortField::Folders => l.stats(i).filter(|_| e.is_dir()).map_or(0, |s| u64::from(s.folders) + 1),
        SortField::Files => l.stats(i).filter(|_| e.is_dir()).map_or(0, |s| u64::from(s.files) + 1),
        SortField::Free => l.drive(i).map_or(0, |d| d.0),
        SortField::FileSystem => ext_prefix(file_system(l, i)),
        SortField::Percent => used_permille(l, i).map_or(0, |p| p + 1),
        SortField::Attributes => attribute_key(e.attrs),
        SortField::Dimensions => pixels(l, i).map_or(0, |p| p.0),
        SortField::Duration => duration(l, i).unwrap_or(0),
        SortField::Artist => key_word(artist_key(l, i), 0),
        SortField::Version => version(l, i).unwrap_or(0),
        SortField::GitHash => ext_prefix(l.git_hash(i).as_bytes()),
    }
}

#[derive(Clone, Copy)]
struct NameItem<const N: usize> {
    head: u64,
    tail: [u8; N],
    idx: u32,
}

struct NamePrefixes {
    at: usize,
    skip: [usize; 256],
}

impl NamePrefixes {
    fn split<'a>(&self, key: &'a [u8]) -> (u8, &'a [u8]) {
        let bucket = key.get(self.at).copied().unwrap_or(0);
        (bucket, &key[self.skip[bucket as usize]..])
    }
}

fn common_prefix_lengths(k: &SortKeys, indices: &[u32]) -> NamePrefixes {
    #[cfg(test)]
    tests::PREFIX_TABLES.set(tests::PREFIX_TABLES.get() + 1);
    let first = k.prefix[indices[0] as usize];
    let mut differences = 0;
    for &i in &indices[1..] {
        differences |= first ^ k.prefix[i as usize];
        if differences >> 56 != 0 {
            break;
        }
    }
    let at = differences.leading_zeros() as usize / 8;
    let mut prefixes: [Option<&[u8]>; 256] = [None; 256];
    for &i in indices {
        let key = k.key(i);
        let head = key.get(at).copied().unwrap_or(0);
        let prefix = prefixes[head as usize].get_or_insert(key);
        if (prefix.len() > at + 1 || prefix.len() > key.len()) && !key.starts_with(prefix) {
            let len = prefix.iter().zip(key).take_while(|(a, b)| a == b).count();
            *prefix = &prefix[..len];
        }
    }
    NamePrefixes { at, skip: prefixes.map(|p| p.map_or(0, <[u8]>::len)) }
}

fn visible_indices(l: &Listing, view: &ViewSpec, out: &mut Vec<u32>) {
    let shown = |&i: &u32| visible(l, i, view);
    out.clear();
    let indices = 0..l.len() as u32;
    if l.len() < PARALLEL_SORT {
        out.extend(indices.filter(shown));
    } else {
        out.par_extend(indices.into_par_iter().filter(shown));
    }
}

fn needs_long_prefix(k: &SortKeys, indices: &[u32], prefixes: &NamePrefixes) -> bool {
    const SHORT: usize = 6 + 4;
    const LONG: usize = 6 + 12;
    let mut previous: [Option<&[u8]>; 64] = [None; 64];
    let stride = indices.len().div_ceil(128);
    let threshold = indices.len().div_ceil(stride).div_ceil(8);
    let mut collisions = 0;
    for &i in indices.iter().step_by(stride) {
        let (first, rest) = prefixes.split(k.key(i));
        if rest.len() <= SHORT {
            continue;
        }
        let sample = &rest[..rest.len().min(LONG)];
        let slot = (first ^ rest[0]) as usize % previous.len();
        if let Some(other) = previous[slot].replace(sample) {
            if other[..SHORT] == sample[..SHORT] && other[SHORT..] != sample[SHORT..] {
                collisions += 1;
                if collisions >= threshold {
                    return true;
                }
            }
        }
    }
    false
}

fn sort_names(l: &Listing, k: &SortKeys, view: &ViewSpec, out: &mut Vec<u32>) {
    visible_indices(l, view, out);
    if out.len() < 2 {
        return;
    }
    if out.len() <= 16 {
        return sort_name_items::<12>(l, k, view.sort, out, None);
    }
    let skip = common_prefix_lengths(k, out);
    if needs_long_prefix(k, out, &skip) {
        sort_name_items::<12>(l, k, view.sort, out, Some(&skip));
    } else {
        sort_name_items::<4>(l, k, view.sort, out, Some(&skip));
    }
}

fn sort_name_items<const N: usize>(l: &Listing, k: &SortKeys, spec: SortSpec, out: &mut Vec<u32>, prefixes: Option<&NamePrefixes>) {
    let item = |i: u32| {
        let key = k.key(i);
        let (first, rest) = prefixes.map_or((0, key), |p| p.split(key));
        let mut bytes = [0; 8];
        bytes[1] = first;
        let mut tail = [0; N];
        if let Some((head, suffix)) = rest.split_first_chunk::<6>() {
            bytes[2..].copy_from_slice(head);
            if let Some(chunk) = suffix.first_chunk::<N>() {
                tail = *chunk;
            } else {
                tail[..suffix.len()].copy_from_slice(suffix);
            }
        } else {
            bytes[2..2 + rest.len()].copy_from_slice(rest);
        }
        let mut head = u64::from_be_bytes(bytes);
        if spec.descending {
            head ^= u64::MAX >> 8;
            tail = tail.map(|byte| !byte);
        }
        head |= u64::from(folder_rank(spec.folders, &l.entries[i as usize])) << 56;
        NameItem { head, tail, idx: i }
    };
    let cmp = |a: &NameItem<N>, b: &NameItem<N>| {
        a.head.cmp(&b.head).then_with(|| a.tail.cmp(&b.tail)).then_with(|| {
            #[cfg(test)]
            tests::FULL_COMPARISONS.set(tests::FULL_COMPARISONS.get() + 1);
            let order = k.key(a.idx).cmp(k.key(b.idx)).then_with(|| l.name(a.idx).cmp(l.name(b.idx)));
            let order = if spec.descending { order.reverse() } else { order };
            order.then(a.idx.cmp(&b.idx))
        })
    };
    let mut items: Vec<NameItem<N>>;
    if out.len() < PARALLEL_SORT {
        items = out.iter().copied().map(item).collect();
        items.sort_unstable_by(cmp);
    } else {
        items = out.par_iter().copied().map(item).collect();
        items.par_sort_unstable_by(cmp);
    }
    out.clear();
    out.extend(items.into_iter().map(|item| item.idx));
}

pub fn sort(l: &Listing, k: &SortKeys, view: ViewSpec, out: &mut Vec<u32>) {
    let _s = tracing::trace_span!("sort", n = l.len()).entered();
    if view.group.field != GroupField::None || l.saved_servers != 0 {
        sort_items(l, k, view, out, |i| group_key(l, i, &view));
    } else if view.sort.field == SortField::Name {
        sort_names(l, k, &view, out);
    } else {
        sort_items(l, k, view, out, |_| ((), true));
    }
}

fn sort_items<G: Ord + Send>(l: &Listing, k: &SortKeys, view: ViewSpec, out: &mut Vec<u32>, group_key: impl Fn(u32) -> (G, bool) + Sync) {
    let spec = view.sort;
    let inv = |x: u64| if spec.descending { !x } else { x };
    let item = |i: u32| {
        let e = &l.entries[i as usize];
        let primary = primary(l, spec.field, i);
        let exact = match spec.field {
            SortField::Type => l.ext(i).len() <= 8,
            SortField::Origin => recycle::origin(l, i).len() <= 8,
            SortField::FileSystem => file_system(l, i).len() <= 8,
            SortField::Dimensions => false,
            SortField::Artist => artist_key(l, i).len() <= 8,
            _ => true,
        };
        let group = folder_rank(spec.folders, e) << 1 | u16::from(absent(l, spec.field, i));
        let (gkey, gexact) = group_key(i);
        let name2 = inv(key_word(k.key(i), 8));
        Item { gkey, primary: inv(primary), name: inv(k.prefix[i as usize]), name2, idx: i, group, exact, gexact }
    };
    let cmp = |a: &Item<G>, b: &Item<G>| {
        a.gkey
            .cmp(&b.gkey)
            .then_with(|| if a.gexact && b.gexact { Ordering::Equal } else { group_tail_cmp(l, &view, a.idx, b.idx) })
            .then_with(|| (a.group, a.primary).cmp(&(b.group, b.primary)))
            .then_with(|| if a.exact && b.exact { (a.name, a.name2).cmp(&(b.name, b.name2)) } else { Ordering::Equal })
            .then_with(|| item_cmp(l, k, spec, a.idx, b.idx))
    };
    visible_indices(l, &view, out);
    let mut items: Vec<Item<G>>;
    if out.len() < PARALLEL_SORT {
        items = out.iter().copied().map(item).collect();
        items.sort_unstable_by(cmp);
    } else {
        items = out.par_iter().copied().map(item).collect();
        items.par_sort_unstable_by(cmp);
    }
    out.clear();
    out.extend(items.iter().map(|it| it.idx));
}

pub(crate) fn own_pool() -> Option<&'static rayon::ThreadPool> {
    static POOL: std::sync::OnceLock<Option<rayon::ThreadPool>> = std::sync::OnceLock::new();
    POOL.get_or_init(|| rayon::ThreadPoolBuilder::new().thread_name(|k| format!("flit-ui-sort-{k}")).build().ok()).as_ref()
}

pub fn sort_apart(l: &Listing, k: &SortKeys, view: ViewSpec, out: &mut Vec<u32>) {
    match own_pool().filter(|_| l.len() >= PARALLEL_SORT) {
        Some(pool) => pool.install(|| sort(l, k, view, out)),
        None => sort(l, k, view, out),
    }
}

pub fn is_sorted(l: &Listing, k: &SortKeys, v: &ViewSpec, order: &[u32]) -> bool {
    let ordered = |part: &[u32]| part.windows(2).all(|w| cmp(l, k, v, w[0], w[1]).is_lt());
    match own_pool().filter(|_| order.len() >= PARALLEL_SORT) {
        Some(pool) => pool.install(|| order.par_windows(2).with_min_len(CHECKS_PER_THREAD).all(|w| cmp(l, k, v, w[0], w[1]).is_lt())),
        None => ordered(order),
    }
}

pub fn insert_pos(l: &Listing, k: &SortKeys, v: &ViewSpec, order: &[u32], i: u32) -> usize {
    order.partition_point(|&p| cmp(l, k, v, p, i) == Ordering::Less)
}

pub fn find_row(l: &Listing, k: &SortKeys, v: &ViewSpec, order: &[u32], i: u32) -> Option<usize> {
    order.binary_search_by(|&p| cmp(l, k, v, p, i)).ok()
}

#[cfg(test)]
#[path = "../test/sort.rs"]
mod tests;
