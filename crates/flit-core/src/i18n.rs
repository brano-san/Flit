use std::borrow::Cow;
use std::fmt::{self, Display, Write};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::OnceLock;

include!(concat!(env!("OUT_DIR"), "/strings.rs"));

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
#[repr(u8)]
pub enum Lang {
    #[default]
    En,
    Ru,
    De,
    Fr,
    Es,
    Uk,
    ZhCn,
    Pseudo,
}

impl Lang {
    pub const ALL: [Lang; 7] = [Lang::En, Lang::Ru, Lang::De, Lang::Fr, Lang::Es, Lang::Uk, Lang::ZhCn];

    pub fn code(self) -> &'static str {
        match self {
            Lang::En | Lang::Pseudo => "en",
            Lang::Ru => "ru",
            Lang::De => "de",
            Lang::Fr => "fr",
            Lang::Es => "es",
            Lang::Uk => "uk",
            Lang::ZhCn => "zh-CN",
        }
    }

    pub fn from_code(code: &str) -> Option<Lang> {
        let code = code.split(['.', '@']).next().unwrap_or_default().to_ascii_lowercase();
        let mut parts = code.split(['-', '_']);
        let primary = parts.next().unwrap_or_default();
        if primary == "zh" {
            return matches!(parts.next(), None | Some("cn" | "sg" | "hans")).then_some(Lang::ZhCn);
        }
        Lang::ALL.into_iter().find(|l| primary == l.code())
    }

    fn from_u8(v: u8) -> Lang {
        if v == Lang::Pseudo as u8 {
            return Lang::Pseudo;
        }
        Lang::ALL.get(usize::from(v)).copied().unwrap_or_default()
    }

    pub(crate) fn catalogue(self) -> Lang {
        match self {
            Lang::Pseudo => Lang::En,
            l => l,
        }
    }

    pub fn plural_forms(self) -> usize {
        match self {
            Lang::ZhCn => 1,
            Lang::En | Lang::De | Lang::Pseudo => 2,
            Lang::Ru | Lang::Uk | Lang::Fr | Lang::Es => 3,
        }
    }

    fn form(self, n: u64) -> usize {
        let million = n != 0 && n.is_multiple_of(1_000_000);
        match self {
            Lang::ZhCn => 0,
            Lang::En | Lang::De | Lang::Pseudo => usize::from(n != 1),
            Lang::Ru | Lang::Uk => match (n % 10, n % 100) {
                (1, r) if r != 11 => 0,
                (2..=4, r) if !(12..=14).contains(&r) => 1,
                _ => 2,
            },
            Lang::Fr if n <= 1 => 0,
            Lang::Es if n == 1 => 0,
            Lang::Fr | Lang::Es if million => 1,
            Lang::Fr | Lang::Es => 2,
        }
    }

    pub fn group_separator(self) -> &'static str {
        match self {
            Lang::En | Lang::ZhCn | Lang::Pseudo => ",",
            Lang::Ru | Lang::Uk => "\u{A0}",
            Lang::Fr => "\u{202F}",
            Lang::De | Lang::Es => ".",
        }
    }

    pub fn minimum_grouping_digits(self) -> usize {
        match self {
            Lang::Es => 2,
            _ => 1,
        }
    }

    pub fn decimal_separator(self) -> char {
        match self {
            Lang::En | Lang::ZhCn | Lang::Pseudo => '.',
            Lang::Ru | Lang::Uk | Lang::Fr | Lang::De | Lang::Es => ',',
        }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(Lang::En as u8);
static SYSTEM: AtomicU8 = AtomicU8::new(Lang::En as u8);
#[cfg(not(test))]
static PSEUDO: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    static LOCAL: std::cell::Cell<Lang> = const { std::cell::Cell::new(Lang::En) };
    static PSEUDO: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn set_pseudo(on: bool) {
    #[cfg(not(test))]
    PSEUDO.store(on, Ordering::Relaxed);
    #[cfg(test)]
    PSEUDO.set(on);
}

fn pseudo_enabled() -> bool {
    #[cfg(not(test))]
    {
        PSEUDO.load(Ordering::Relaxed)
    }
    #[cfg(test)]
    {
        PSEUDO.get()
    }
}

#[inline]
pub fn lang() -> Lang {
    if pseudo_enabled() {
        Lang::Pseudo
    } else {
        chosen_lang()
    }
}

#[cfg(not(test))]
#[inline]
fn chosen_lang() -> Lang {
    Lang::from_u8(CURRENT.load(Ordering::Relaxed))
}

#[cfg(test)]
#[inline]
fn chosen_lang() -> Lang {
    LOCAL.with(|l| l.get())
}

pub fn set_lang(l: Lang) -> bool {
    #[cfg(test)]
    LOCAL.with(|c| c.set(l));
    CURRENT.swap(l as u8, Ordering::Relaxed) != l as u8 && !pseudo_enabled()
}

pub fn search_langs() -> &'static [Lang] {
    match lang() {
        Lang::En => &[Lang::En],
        Lang::Ru => &[Lang::En, Lang::Ru],
        Lang::De => &[Lang::En, Lang::De],
        Lang::Fr => &[Lang::En, Lang::Fr],
        Lang::Es => &[Lang::En, Lang::Es],
        Lang::Uk => &[Lang::En, Lang::Uk],
        Lang::ZhCn => &[Lang::En, Lang::ZhCn],
        Lang::Pseudo => &[Lang::En, Lang::Pseudo],
    }
}

pub fn system_lang() -> Lang {
    Lang::from_u8(SYSTEM.load(Ordering::Relaxed))
}

pub fn set_system_lang(l: Lang) {
    SYSTEM.store(l as u8, Ordering::Relaxed);
}

static UNIX_TERMS: AtomicBool = AtomicBool::new(false);

pub fn set_unix_terms(on: bool) {
    UNIX_TERMS.store(on, Ordering::Relaxed);
}

pub fn unix_term(s: &'static str, l: Lang) -> &'static str {
    let pairs: &[(&str, &str)] = match l {
        Lang::En | Lang::Pseudo => &[("Recycle Bin", "Trash"), ("This PC", "Computer")],
        Lang::Ru => &[("Этот компьютер", "Компьютер")],
        Lang::De => &[("Dieser PC", "Computer")],
        Lang::Fr => &[("Ce PC", "Ordinateur")],
        Lang::Es => &[("Papelera de reciclaje", "Papelera"), ("Este equipo", "Equipo")],
        Lang::Uk => &[("Кошик", "Смітник"), ("кошик", "смітник"), ("Цей ПК", "Комп'ютер")],
        Lang::ZhCn => &[("此电脑", "计算机")],
    };
    if !pairs.iter().any(|(from, _)| s.contains(from)) {
        return s;
    }
    let out = pairs.iter().fold(s.to_owned(), |acc, (from, to)| acc.replace(from, to));
    Box::leak(out.into_boxed_str())
}

const UNIX_WORDS: [(S, S); 22] = [
    (S::ActionsFileShortcut, S::ActionsFileLink),
    (S::ActionsFilePasteShortcut, S::ActionsFilePasteLink),
    (S::DescribeFileShortcut, S::DescribeFileLink),
    (S::DescribeFilePasteShortcut, S::DescribeFilePasteLink),
    (S::MenuShortcut, S::MenuLink),
    (S::MenuCreateShortcut, S::MenuCreateLink),
    (S::PalettePlaceholderShortcut, S::PalettePlaceholderLink),
    (S::PaletteEmptyShortcut, S::PaletteEmptyLink),
    (S::UiOpsSelectShortcut, S::UiOpsSelectLink),
    (S::UiOpsTargetHint, S::UiOpsLinkTargetHint),
    (S::SettingsTitleGeneralMenuShortcut, S::SettingsTitleGeneralMenuLink),
    (S::SettingsHelpGeneralMenuShortcut, S::SettingsHelpGeneralMenuLink),
    (S::MenuFieldUndo, S::ActionsTextUndo),
    (S::MenuFieldSelectAll, S::ActionsTextSelectAll),
    (S::SettingsHelpGeneralHomeRecent, S::SettingsHelpGeneralHomeRecentLinux),
    (S::SettingsHelpGeneralMenuTags, S::SettingsHelpGeneralMenuTagsLinux),
    (S::SettingsHelpFilesBuiltinArchives, S::SettingsHelpFilesBuiltinArchivesLinux),
    (S::SettingsHelpFilesArchivesAsFolders, S::SettingsHelpFilesArchivesAsFoldersLinux),
    (S::SettingsHelpAdvancedLogLevel, S::SettingsHelpAdvancedLogLevelLinux),
    (S::SettingsHelpAdvancedDefaultManager, S::SettingsHelpAdvancedDefaultManagerLinux),
    (S::SettingsChoiceUnitsBinary, S::SettingsChoiceUnitsBinaryLinux),
    (S::DescribeAppTerminalAdmin, S::DescribeAppTerminalAdminLinux),
];

pub fn unix_word(s: S) -> S {
    UNIX_WORDS.iter().find(|(windows, _)| *windows == s).map_or(s, |&(_, unix)| unix)
}

fn s_row(l: Lang) -> &'static [&'static str] {
    let unix = UNIX_TERMS.load(Ordering::Relaxed);
    if l == Lang::Pseudo {
        static PSEUDO: [OnceLock<Vec<&'static str>>; 2] = [const { OnceLock::new() }; 2];
        return PSEUDO[usize::from(unix)].get_or_init(|| s_row_for(Lang::En, unix).iter().map(|s| cache_pseudo(s)).collect());
    }
    s_row_for(l, unix)
}

fn s_row_for(l: Lang, unix: bool) -> &'static [&'static str] {
    static UNIX: OnceLock<Vec<Vec<&'static str>>> = OnceLock::new();
    if !unix {
        return &S_TABLE[l as usize];
    }
    &UNIX.get_or_init(|| Lang::ALL.iter().map(|&l| S::ALL.iter().map(|&s| unix_term(S_TABLE[l as usize][unix_word(s) as usize], l)).collect()).collect())[l as usize]
}

fn p_row(l: Lang) -> &'static [&'static [&'static str]] {
    let unix = UNIX_TERMS.load(Ordering::Relaxed);
    if l == Lang::Pseudo {
        static PSEUDO: [OnceLock<Vec<&'static [&'static str]>>; 2] = [const { OnceLock::new() }; 2];
        return PSEUDO[usize::from(unix)].get_or_init(|| p_row_for(Lang::En, unix).iter().map(|forms| &*Box::leak(forms.iter().map(|s| cache_pseudo(s)).collect::<Box<[_]>>())).collect());
    }
    p_row_for(l, unix)
}

fn p_row_for(l: Lang, unix: bool) -> &'static [&'static [&'static str]] {
    static UNIX: OnceLock<Vec<Vec<&'static [&'static str]>>> = OnceLock::new();
    if !unix {
        return &P_TABLE[l as usize];
    }
    let build = || Lang::ALL.iter().map(|&l| P_TABLE[l as usize].iter().map(|f| &*Box::leak(f.iter().map(|s| unix_term(s, l)).collect::<Box<[_]>>())).collect()).collect();
    &UNIX.get_or_init(build)[l as usize]
}

fn accent(c: char) -> char {
    const LOWER: [char; 26] = ['á', 'ƀ', 'ç', 'ð', 'é', 'ƒ', 'ĝ', 'ĥ', 'ı', 'ĵ', 'ķ', 'ļ', 'ɱ', 'ñ', 'ö', 'þ', 'ɋ', 'ř', 'š', 'ţ', 'ü', 'ṽ', 'ŵ', 'ẋ', 'ý', 'ž'];
    const UPPER: [char; 26] = ['Á', 'Ƀ', 'Ç', 'Ð', 'É', 'Ƒ', 'Ĝ', 'Ĥ', 'İ', 'Ĵ', 'Ķ', 'Ļ', 'Ɱ', 'Ñ', 'Ö', 'Þ', 'Ɋ', 'Ř', 'Ŝ', 'Ţ', 'Ü', 'Ṽ', 'Ŵ', 'Ẋ', 'Ý', 'Ž'];
    match c {
        'a'..='z' => LOWER[c as usize - 'a' as usize],
        'A'..='Z' => UPPER[c as usize - 'A' as usize],
        _ => c,
    }
}

fn cache_pseudo(template: &str) -> &'static str {
    let mut out = String::with_capacity(template.len());
    out.push('«');
    let mut literals = 0;
    let mut rest = template;
    while let Some((prefix, tail)) = rest.split_once('{') {
        let Some((name, suffix)) = tail.split_once('}') else {
            break;
        };
        out.extend(prefix.chars().map(accent));
        literals += prefix.chars().filter(|c| !c.is_control()).count();
        let _ = write!(out, "{{{name}}}");
        rest = suffix;
    }
    out.extend(rest.chars().map(accent));
    literals += rest.chars().filter(|c| !c.is_control()).count();
    let padding = (literals * 3 + 5) / 10;
    if padding > 0 {
        out.push(' ');
        out.extend(std::iter::repeat_n('·', padding));
    }
    out.push('»');
    Box::leak(out.into_boxed_str())
}

impl S {
    #[inline]
    pub fn t(self) -> &'static str {
        s_row(lang())[self as usize]
    }

    #[inline]
    pub fn en(self) -> &'static str {
        s_row(Lang::En)[self as usize]
    }

    #[inline]
    pub fn in_lang(self, l: Lang) -> &'static str {
        s_row(l)[self as usize]
    }

    pub(crate) fn on_either_system(self, l: Lang) -> [&'static str; 2] {
        [false, true].map(|unix| s_row_for(l, unix)[self as usize])
    }

    pub fn key(self) -> &'static str {
        S_KEYS[self as usize]
    }
}

impl Display for S {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.t())
    }
}

impl P {
    #[inline]
    pub fn pick(self, n: u64) -> &'static str {
        self.pick_in(lang(), n)
    }

    pub fn pick_in(self, l: Lang, n: u64) -> &'static str {
        let forms = p_row(l)[self as usize];
        forms[l.form(n).min(forms.len() - 1)]
    }

    pub fn forms(self, l: Lang) -> &'static [&'static str] {
        p_row(l)[self as usize]
    }

    pub fn key(self) -> &'static str {
        P_KEYS[self as usize]
    }
}

pub struct Num(pub u64);

impl Display for Num {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut buf = [0u8; 20];
        let mut i = buf.len();
        let mut n = self.0;
        loop {
            i -= 1;
            buf[i] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        let digits = &buf[i..];
        let l = lang();
        let sep = l.group_separator();
        let grouped = digits.len() >= 3 + l.minimum_grouping_digits();
        for (k, d) in digits.iter().enumerate() {
            if grouped && k > 0 && (digits.len() - k) % 3 == 0 {
                f.write_str(sep)?;
            }
            f.write_char(*d as char)?;
        }
        Ok(())
    }
}

pub fn num(n: u64) -> Num {
    Num(n)
}

pub fn decimal(out: &mut impl Write, v: f64, digits: usize) {
    let sep = lang().decimal_separator();
    if sep == '.' {
        let _ = write!(out, "{v:.digits$}");
        return;
    }
    let mut buf = Stack::default();
    let _ = write!(buf, "{v:.digits$}");
    for c in buf.as_str().chars() {
        let _ = out.write_char(if c == '.' { sep } else { c });
    }
}

struct Stack {
    bytes: [u8; 48],
    len: usize,
}

impl Default for Stack {
    fn default() -> Self {
        Self { bytes: [0; 48], len: 0 }
    }
}

impl Stack {
    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.len]).unwrap_or_default()
    }
}

impl Write for Stack {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = self.len + s.len();
        if end > self.bytes.len() {
            return Err(fmt::Error);
        }
        self.bytes[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

pub fn fill_into(out: &mut impl Write, template: &str, args: &[(&str, &dyn Display)]) {
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let _ = out.write_str(&rest[..open]);
        let tail = &rest[open + 1..];
        match tail.find('}') {
            Some(close) => {
                let name = &tail[..close];
                match args.iter().find(|(n, _)| *n == name) {
                    Some((_, v)) => {
                        let _ = write!(out, "{v}");
                    }
                    None => {
                        let _ = write!(out, "{{{name}}}");
                    }
                }
                rest = &tail[close + 1..];
            }
            None => {
                let _ = out.write_str(&rest[open..]);
                rest = "";
            }
        }
    }
    let _ = out.write_str(rest);
}

pub fn fill(template: &str, args: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    fill_into(&mut out, template, args);
    out
}

pub fn placeholders(template: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let tail = &rest[open + 1..];
        let Some(close) = tail.find('}') else { break };
        out.push(&tail[..close]);
        rest = &tail[close + 1..];
    }
    out.sort_unstable();
    out.dedup();
    out
}

pub(crate) fn captures<'a>(template: &'static str, msg: &'a str) -> Option<Vec<(&'static str, &'a str)>> {
    let mut pieces = Vec::new();
    let mut names = Vec::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let tail = &rest[open + 1..];
        let close = tail.find('}')?;
        pieces.push(&rest[..open]);
        names.push(&tail[..close]);
        rest = &tail[close + 1..];
    }
    pieces.push(rest);
    if names.is_empty() {
        return (msg == template).then(Vec::new);
    }
    let mut at = msg.strip_prefix(pieces[0])?;
    let mut out = Vec::with_capacity(names.len());
    for (k, name) in names.iter().enumerate() {
        let next = pieces[k + 1];
        let end = if k + 1 == names.len() {
            if !at.ends_with(next) {
                return None;
            }
            at.len() - next.len()
        } else {
            if next.is_empty() {
                return None;
            }
            at.find(next)?
        };
        if end == 0 {
            return None;
        }
        out.push((*name, &at[..end]));
        at = &at[end + next.len()..];
    }
    Some(out)
}

pub fn localize(msg: &str) -> Cow<'_, str> {
    let l = lang();
    if l == Lang::En || msg.is_empty() {
        return Cow::Borrowed(msg);
    }
    for &k in errors() {
        let en = k.en();
        if let Some(args) = captures(en, msg) {
            let localized: Vec<(&str, String)> = args.iter().map(|&(n, v)| (n, if carries_catalogue_text(n) || n == "what" { localize(v).into_owned() } else { v.to_owned() })).collect();
            let refs: Vec<(&str, &dyn Display)> = localized.iter().map(|(n, v)| (*n, v as &dyn Display)).collect();
            return Cow::Owned(fill(k.in_lang(l), &refs));
        }
    }
    for &(_, k) in LINUX_ERRNO.iter().chain(WINDOWS_ERRORS.iter().filter(|_| cfg!(windows))) {
        if let Some(head) = msg.strip_suffix(k.en()).filter(|h| h.ends_with(": ")) {
            return Cow::Owned(format!("{head}{}", k.in_lang(l)));
        }
    }
    Cow::Borrowed(msg)
}

pub const LINUX_ERRNO: [(i32, S); 23] = [
    (1, S::ErrorsOsNotPermitted),
    (2, S::ErrorsOsNotFound),
    (5, S::ErrorsOsIo),
    (13, S::ErrorsOsPermissionDenied),
    (16, S::ErrorsOsBusy),
    (17, S::ErrorsOsExists),
    (18, S::ErrorsOsCrossDevice),
    (19, S::ErrorsOsNoDevice),
    (20, S::ErrorsOsNotADirectory),
    (21, S::ErrorsOsIsADirectory),
    (22, S::ErrorsOsInvalid),
    (26, S::ErrorsOsTextBusy),
    (27, S::ErrorsOsTooLarge),
    (28, S::ErrorsOsNoSpace),
    (30, S::ErrorsOsReadOnly),
    (36, S::ErrorsOsNameTooLong),
    (39, S::ErrorsOsNotEmpty),
    (40, S::ErrorsOsLoop),
    (95, S::ErrorsOsNotSupported),
    (110, S::ErrorsOsTimedOut),
    (111, S::ErrorsOsRefused),
    (113, S::ErrorsOsHostUnreachable),
    (122, S::ErrorsOsQuota),
];

pub fn linux_errno(code: i32) -> Option<S> {
    LINUX_ERRNO.iter().find(|e| e.0 == code).map(|e| e.1)
}

pub const WINDOWS_ERRORS: [(i32, S); 22] = [
    (2, S::ErrorsOsNotFound),
    (3, S::ErrorsOsNotFound),
    (5, S::ErrorsOsPermissionDenied),
    (19, S::ErrorsOsReadOnly),
    (21, S::ErrorsOsNotReady),
    (32, S::ErrorsOsBusy),
    (33, S::ErrorsOsBusy),
    (39, S::ErrorsOsNoSpace),
    (50, S::ErrorsOsNotSupported),
    (53, S::ErrorsOsNetworkNotFound),
    (64, S::ErrorsOsNetworkUnavailable),
    (67, S::ErrorsOsNetworkNotFound),
    (80, S::ErrorsOsExists),
    (112, S::ErrorsOsNoSpace),
    (123, S::ErrorsOsInvalidName),
    (145, S::ErrorsOsNotEmpty),
    (183, S::ErrorsOsExists),
    (206, S::ErrorsOsNameTooLong),
    (740, S::ErrorsOsElevationRequired),
    (1223, S::ErrorsOsCancelled),
    (1314, S::ErrorsOsPrivilegeRequired),
    (1392, S::ErrorsOsCorrupt),
];

pub fn os_error(code: i32) -> Option<S> {
    if cfg!(target_os = "linux") {
        linux_errno(code)
    } else if cfg!(windows) {
        let code = if (code >> 16) & 0x1FFF == 7 { code & 0xFFFF } else { code };
        WINDOWS_ERRORS.iter().find(|e| e.0 == code).map(|e| e.1)
    } else {
        None
    }
}

pub fn relocalize(msg: &str, from: Lang) -> Cow<'_, str> {
    relocalize_as(msg, from, false)
}

const CATALOGUE_ARGS: [&str; 4] = ["error", "why", "message", "command"];

fn carries_catalogue_text(arg: &str) -> bool {
    CATALOGUE_ARGS.contains(&arg)
}

fn relocalize_as(msg: &str, from: Lang, structured_only: bool) -> Cow<'_, str> {
    let to = lang();
    if to == from || msg.is_empty() {
        return Cow::Borrowed(msg);
    }
    for t in templates(from) {
        if structured_only && !t.text.contains('{') {
            continue;
        }
        let Some(args) = captures(t.text, msg) else { continue };
        let n = args.iter().find(|(name, _)| *name == "n").map_or(0, |(_, v)| v.chars().filter(char::is_ascii_digit).collect::<String>().parse::<u64>().unwrap_or(0));
        let target = match t.key {
            Key::S(s) => s.in_lang(to),
            Key::P(p) => p.pick_in(to, n),
        };
        let moved: Vec<(&str, String)> = args.iter().map(|&(name, v)| (name, if name == "n" { num(n).to_string() } else { relocalize_as(v, from, !carries_catalogue_text(name)).into_owned() })).collect();
        let refs: Vec<(&str, &dyn Display)> = moved.iter().map(|(name, v)| (*name, v as &dyn Display)).collect();
        return Cow::Owned(fill(target, &refs));
    }
    Cow::Borrowed(msg)
}

pub fn relocalize_static(msg: &'static str, from: Lang) -> &'static str {
    S::ALL.into_iter().find(|s| s.in_lang(from) == msg).map_or(msg, |s| s.t())
}

#[derive(Clone, Copy)]
enum Key {
    S(S),
    P(P),
}

struct Template {
    key: Key,
    text: &'static str,
}

fn templates(l: Lang) -> &'static [Template] {
    static ALL: [OnceLock<Vec<Template>>; Lang::ALL.len() + 1] = [const { OnceLock::new() }; Lang::ALL.len() + 1];
    ALL[l as usize].get_or_init(|| {
        let plain = S::ALL.into_iter().map(|s| Template { key: Key::S(s), text: s.in_lang(l) });
        let plural = P::ALL.into_iter().flat_map(|p| p.forms(l).iter().map(move |&text| Template { key: Key::P(p), text }));
        let mut v: Vec<Template> = plain.chain(plural).filter(|t| literal_len(t.text) > 0).collect();
        v.sort_by_key(|t| std::cmp::Reverse(literal_len(t.text)));
        v
    })
}

fn errors() -> &'static [S] {
    static ERRORS: std::sync::OnceLock<Vec<S>> = std::sync::OnceLock::new();
    ERRORS.get_or_init(|| {
        let mut v: Vec<S> = S::ALL.into_iter().filter(|s| s.key().starts_with("errors")).collect();
        v.sort_by_key(|s| std::cmp::Reverse(literal_len(s.en())));
        v
    })
}

fn literal_len(template: &str) -> usize {
    template.len() - placeholders(template).iter().map(|p| p.len() + 2).sum::<usize>()
}

#[macro_export]
macro_rules! tr {
    ($k:expr $(, $name:ident = $v:expr)* $(,)?) => {
        $crate::i18n::fill($k.t(), &[$((stringify!($name), &$v as &dyn ::std::fmt::Display)),*])
    };
}

#[macro_export]
macro_rules! tr_en {
    ($k:expr $(, $name:ident = $v:expr)* $(,)?) => {
        $crate::i18n::fill($k.en(), &[$((stringify!($name), &$v as &dyn ::std::fmt::Display)),*])
    };
}

#[macro_export]
macro_rules! trn {
    ($k:expr, $n:expr $(, $name:ident = $v:expr)* $(,)?) => {{
        let n: u64 = $n as u64;
        $crate::i18n::fill($k.pick(n), &[("n", &$crate::i18n::num(n) as &dyn ::std::fmt::Display) $(, (stringify!($name), &$v as &dyn ::std::fmt::Display))*])
    }};
}

#[macro_export]
macro_rules! trn_into {
    ($out:expr, $k:expr, $n:expr $(, $name:ident = $v:expr)* $(,)?) => {{
        let n: u64 = $n as u64;
        $crate::i18n::fill_into($out, $k.pick(n), &[("n", &$crate::i18n::num(n) as &dyn ::std::fmt::Display) $(, (stringify!($name), &$v as &dyn ::std::fmt::Display))*])
    }};
}

#[macro_export]
macro_rules! tr_into {
    ($out:expr, $k:expr $(, $name:ident = $v:expr)* $(,)?) => {
        $crate::i18n::fill_into($out, $k.t(), &[$((stringify!($name), &$v as &dyn ::std::fmt::Display)),*])
    };
}

#[cfg(test)]
#[path = "../test/i18n.rs"]
mod tests;
