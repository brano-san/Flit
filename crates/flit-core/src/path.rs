use crate::i18n::{Lang, S};
use crate::name;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub enum PathKind {
    Computer,
    Drive,
    Unc,
    Verbatim,
    Unix,
    RecycleBin,
    Home,
    Shell,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct FsPath {
    s: Box<[u8]>,
    root: u16,
    kind: PathKind,
}

pub const COMPUTER_LABEL: &str = "This PC";
pub const RECYCLE_BIN_LABEL: &str = "Recycle Bin";
pub const RECYCLE_BIN_SHELL: &str = "shell:RecycleBinFolder";
pub const HOME_LABEL: &str = "Home";
pub const HOME_SHELL: &str = "shell:::{f874310e-b6b7-47dc-bc84-b9e6b38f5903}";
pub const SHELL_COMPUTER: &str = "shell:::{20D04FE0-3AEA-1069-A2D8-08002B30309D}";
pub const SHELL_NETWORK: &str = "shell:::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}";
pub const NETWORK_URI: &str = "network:///";
const UNIX_HOST: bool = cfg!(unix);

pub fn is_label(input: &[u8], label: S) -> bool {
    let Ok(text) = std::str::from_utf8(input) else { return false };
    let text = text.trim().to_lowercase();
    Lang::ALL.into_iter().chain((crate::i18n::lang() == Lang::Pseudo).then_some(Lang::Pseudo)).any(|l| label.in_lang(l).to_lowercase() == text)
}

impl FsPath {
    pub fn computer() -> Self {
        Self { s: Box::default(), root: 0, kind: PathKind::Computer }
    }

    pub fn unix_root() -> Self {
        Self { s: Box::new(*b"/"), root: 1, kind: PathKind::Unix }
    }

    pub fn recycle_bin() -> Self {
        Self { s: RECYCLE_BIN_SHELL.as_bytes().into(), root: RECYCLE_BIN_SHELL.len() as u16, kind: PathKind::RecycleBin }
    }

    pub fn home_page() -> Self {
        Self { s: HOME_SHELL.as_bytes().into(), root: HOME_SHELL.len() as u16, kind: PathKind::Home }
    }

    pub fn network() -> Self {
        Self::shell(SHELL_NETWORK.as_bytes(), b"").unwrap_or_else(Self::computer)
    }

    pub fn network_server(server: &[u8]) -> Option<Self> {
        Self::shell(SHELL_NETWORK.as_bytes(), server)
    }

    pub fn device(name: &[u8]) -> Option<Self> {
        Self::shell(SHELL_COMPUTER.as_bytes(), name)
    }

    fn shell(root: &[u8], rest: &[u8]) -> Option<Self> {
        let mut r = root.to_vec();
        r.push(b'\\');
        Some(Self::with_segments(r, PathKind::Shell, b'\\', rest)?.normalized())
    }

    pub fn shell_root(&self) -> Option<&[u8]> {
        (self.kind == PathKind::Shell).then(|| &self.s[..self.root as usize - 1])
    }

    fn shell_root_is(&self, root: &str) -> bool {
        self.shell_root().is_some_and(|r| r.eq_ignore_ascii_case(root.as_bytes()))
    }

    pub fn is_network(&self) -> bool {
        self.shell_root_is(SHELL_NETWORK)
    }

    pub fn is_device(&self) -> bool {
        self.shell_root_is(SHELL_COMPUTER)
    }

    pub fn is_ftp(&self) -> bool {
        self.shell_root().is_some_and(|root| root.starts_with(b"ftp://"))
    }

    pub fn ftp_uri(&self) -> Option<String> {
        let root = self.shell_root().filter(|root| root.starts_with(b"ftp://"))?;
        let mut uri = std::str::from_utf8(root).ok()?.to_owned();
        uri.push('/');
        for (i, segment) in self.components().enumerate() {
            if i > 0 {
                uri.push('/');
            }
            for &b in segment {
                if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                    uri.push(b as char);
                } else {
                    use std::fmt::Write as _;
                    let _ = write!(uri, "%{b:02X}");
                }
            }
        }
        Some(uri)
    }

    fn parse_ftp(input: &[u8]) -> Option<Self> {
        let raw = std::str::from_utf8(input.get(6..)?).ok()?;
        let delim = raw.find(['/', '\\']).unwrap_or(raw.len());
        let (authority, rest) = raw.split_at(delim);
        if authority.is_empty() || authority.chars().any(|c| c.is_whitespace() || c.is_control()) || authority.contains(['?', '#', '"', '<', '>']) {
            return None;
        }
        if let Some((user, host)) = authority.rsplit_once('@') {
            if user.contains([':', '@']) || host.is_empty() {
                return None;
            }
        }
        let base = format!("ftp://{authority}");
        if let Some(rest) = rest.strip_prefix('\\') {
            return Self::shell(base.as_bytes(), rest.as_bytes());
        }
        if rest.contains(['?', '#', '\\']) {
            return None;
        }
        let mut s = base.into_bytes();
        s.push(b'\\');
        let root = u16::try_from(s.len()).ok()?;
        for part in rest.split('/').filter(|part| !part.is_empty()) {
            let name = crate::name::percent_decode(part.as_bytes());
            if name.contains(&0) || name.contains(&b'/') || name.contains(&b'\\') {
                return None;
            }
            Self::add_segment(&mut s, root, b'\\', &name);
        }
        Some(Self { s: s.into_boxed_slice(), root, kind: PathKind::Shell })
    }

    fn normalized(self) -> Self {
        if self.is_device() && self.is_root() {
            return Self::computer();
        }
        if self.is_network() && self.components().count() >= 2 {
            let mut unc = br"\\".to_vec();
            unc.extend_from_slice(&self.s[self.root as usize..]);
            return Self::parse_on(&unc, false).unwrap_or(self);
        }
        self
    }

    pub fn parse(input: &str) -> Option<Self> {
        Self::parse_bytes(input.as_bytes())
    }

    pub fn from_utf16(w: &[u16]) -> Option<Self> {
        let mut b = Vec::with_capacity(w.len());
        name::push_utf16(&mut b, w);
        Self::parse_bytes(&b)
    }

    pub fn parse_bytes(input: &[u8]) -> Option<Self> {
        Self::parse_exact(trim(input))
    }

    pub fn parse_exact(input: &[u8]) -> Option<Self> {
        Self::parse_on(input, UNIX_HOST)
    }

    fn parse_on(input: &[u8], unix_host: bool) -> Option<Self> {
        if input.contains(&0) {
            return None;
        }
        if matches!(input, [b'/' | b'\\', ..]) || matches!(input, [drive, b':', ..] if drive.is_ascii_alphabetic()) {
            return Self::parse_filesystem(input, unix_host);
        }
        if input.is_empty() || is_label(input, S::PathComputer) {
            return Some(Self::computer());
        }
        if input.eq_ignore_ascii_case(RECYCLE_BIN_SHELL.as_bytes()) || is_label(input, S::PathRecycleBin) {
            return Some(Self::recycle_bin());
        }
        if input.eq_ignore_ascii_case(HOME_SHELL.as_bytes()) {
            return Some(Self::home_page());
        }
        if unix_host && input.eq_ignore_ascii_case(NETWORK_URI.as_bytes()) {
            return Some(Self::network());
        }
        if unix_host && input.len() >= SHELL_NETWORK.len() && input[..SHELL_NETWORK.len()].eq_ignore_ascii_case(SHELL_NETWORK.as_bytes()) {
            let rest = &input[SHELL_NETWORK.len()..];
            if rest.is_empty() || rest[0] == b'\\' {
                return Self::shell(SHELL_NETWORK.as_bytes(), rest.get(1..).unwrap_or_default());
            }
        }
        if !unix_host {
            if input.get(..6).is_some_and(|scheme| scheme.eq_ignore_ascii_case(b"ftp://")) {
                return Self::parse_ftp(input);
            }
            if input.len() > 9 && input[..9].eq_ignore_ascii_case(b"shell:::{") {
                let end = input.iter().position(|&c| c == b'}')? + 1;
                let rest = &input[end..];
                let rest = rest.strip_prefix(b"\\").or_else(|| rest.strip_prefix(b"/")).unwrap_or(rest);
                return Self::shell(&input[..end], rest);
            }
            let (head, rest) = input.iter().position(|&c| c == b'\\' || c == b'/').map_or((input, &b""[..]), |i| (&input[..i], &input[i + 1..]));
            if is_label(head, S::PathNetwork) {
                return Self::shell(SHELL_NETWORK.as_bytes(), rest);
            }
            if !rest.is_empty() && is_label(head, S::PathComputer) {
                return Self::shell(SHELL_COMPUTER.as_bytes(), rest);
            }
        }
        None
    }

    fn parse_filesystem(input: &[u8], unix_host: bool) -> Option<Self> {
        if input[0] == b'/' && (unix_host || input.get(1) != Some(&b'/')) {
            return Self::with_segments(b"/".to_vec(), PathKind::Unix, b'/', &input[1..]);
        }
        let win;
        let mut rest = if input.contains(&b'/') {
            win = input.iter().map(|&c| if c == b'/' { b'\\' } else { c }).collect::<Vec<_>>();
            win.as_slice()
        } else {
            input
        };
        let mut verbatim = false;
        if rest.starts_with(br"\\?\") || rest.starts_with(br"\\.\") {
            verbatim = true;
            rest = &rest[4..];
        }
        if rest.len() >= 2 && rest[0].is_ascii_alphabetic() && rest[1] == b':' {
            let root = vec![rest[0].to_ascii_uppercase(), b':', b'\\'];
            return Self::with_segments(root, PathKind::Drive, b'\\', &rest[2..]);
        }
        let unc_body = if verbatim { rest.strip_prefix(br"UNC\") } else { rest.strip_prefix(br"\\") };
        if let Some(body) = unc_body {
            let mut parts = body.splitn(3, |&c| c == b'\\');
            let server = parts.next().filter(|s| !s.is_empty())?;
            let Some(share) = parts.next().filter(|s| !s.is_empty()) else {
                return if verbatim || unix_host { None } else { Self::network_server(server) };
            };
            let mut root = br"\\".to_vec();
            root.extend_from_slice(server);
            root.push(b'\\');
            root.extend_from_slice(share);
            root.push(b'\\');
            return Self::with_segments(root, PathKind::Unc, b'\\', parts.next().unwrap_or(b""));
        }
        if verbatim {
            let mut parts = rest.splitn(2, |&c| c == b'\\');
            let first = parts.next().filter(|s| !s.is_empty())?;
            let mut root = br"\\?\".to_vec();
            root.extend_from_slice(first);
            root.push(b'\\');
            return Self::with_segments(root, PathKind::Verbatim, b'\\', parts.next().unwrap_or(b""));
        }
        None
    }

    fn with_segments(mut s: Vec<u8>, kind: PathKind, sep: u8, rest: &[u8]) -> Option<Self> {
        let root = u16::try_from(s.len()).ok()?;
        let rest = rest.strip_prefix(&[sep]).unwrap_or(rest);
        s.reserve_exact(rest.len());
        for seg in rest.split(|&c| c == sep) {
            Self::add_segment(&mut s, root, sep, seg);
        }
        Some(Self { root, s: s.into_boxed_slice(), kind })
    }

    fn add_segment(s: &mut Vec<u8>, root: u16, sep: u8, seg: &[u8]) {
        match seg {
            b"" | b"." => {}
            b".." => s.truncate(Self::parent_len(s, root, sep)),
            _ => {
                if s.len() > root as usize {
                    s.push(sep);
                }
                s.extend_from_slice(seg);
            }
        }
    }

    pub fn kind(&self) -> PathKind {
        self.kind
    }

    pub fn is_file_system(&self) -> bool {
        matches!(self.kind, PathKind::Drive | PathKind::Unc | PathKind::Verbatim | PathKind::Unix)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.s
    }

    pub fn root_bytes(&self) -> &[u8] {
        &self.s[..self.root as usize]
    }

    pub(crate) fn root_path(&self) -> Self {
        Self { s: self.root_bytes().into(), root: self.root, kind: self.kind }
    }

    pub fn is_root(&self) -> bool {
        self.s.len() == self.root as usize
    }

    pub fn case_sensitive(&self) -> bool {
        self.kind == PathKind::Unix
    }

    pub fn same(&self, other: &Self) -> bool {
        if self.case_sensitive() {
            self.s == other.s
        } else {
            self.s.eq_ignore_ascii_case(&other.s)
        }
    }

    pub fn same_in_any_case(&self, other: &Self) -> bool {
        self.same(other) || !self.case_sensitive() && self.beside(other) && name::folded(self.file_name()) == name::folded(other.file_name())
    }

    pub fn is_inside(&self, folder: &Self) -> bool {
        let (p, f) = (self.as_bytes(), folder.as_bytes());
        let head = p.get(..f.len()).filter(|_| p.len() > f.len());
        head.is_some_and(|h| if folder.case_sensitive() { h == f } else { h.eq_ignore_ascii_case(f) }) && (folder.is_root() || p[f.len()] == folder.sep())
    }

    pub fn sep(&self) -> u8 {
        if self.kind == PathKind::Unix {
            b'/'
        } else {
            b'\\'
        }
    }

    pub fn display(&self) -> Cow<'_, str> {
        match self.kind {
            PathKind::Computer => Cow::Borrowed(S::PathComputer.t()),
            PathKind::RecycleBin => Cow::Borrowed(S::PathRecycleBin.t()),
            PathKind::Home => Cow::Borrowed(S::PathHome.t()),
            PathKind::Shell if self.is_ftp() => {
                let mut shown = name::display(self.shell_root().unwrap_or_default()).into_owned();
                shown.push('/');
                for (i, segment) in self.components().enumerate() {
                    if i != 0 {
                        shown.push('/');
                    }
                    shown.push_str(&name::display(segment));
                }
                Cow::Owned(shown)
            }
            PathKind::Shell => {
                let mut b = self.root_label().to_vec();
                for c in self.components() {
                    b.push(b'\\');
                    b.extend_from_slice(c);
                }
                Cow::Owned(crate::redact::passwords(&name::display(&b)).into_owned())
            }
            _ => name::display(&self.s),
        }
    }

    pub fn join(&self, child: &[u8]) -> Self {
        if matches!(self.kind, PathKind::Computer | PathKind::RecycleBin | PathKind::Home) {
            let mut b = child.to_vec();
            if child.first() != Some(&b'/') {
                b.push(b'\\');
            }
            return Self::parse_bytes(&b).unwrap_or_else(Self::computer);
        }
        let mut s = Vec::with_capacity(self.s.len() + usize::from(!self.is_root()) + child.len());
        s.extend_from_slice(&self.s);
        if !self.is_root() {
            s.push(self.sep());
        }
        s.extend_from_slice(child);
        Self { s: s.into_boxed_slice(), root: self.root, kind: self.kind }.normalized()
    }

    fn parent_len(s: &[u8], root: u16, sep: u8) -> usize {
        s.iter().rposition(|&c| c == sep).unwrap_or(0).max(root as usize)
    }

    fn parent_in_root(&self) -> Option<Self> {
        if self.is_root() {
            return None;
        }
        let cut = Self::parent_len(&self.s, self.root, self.sep());
        Some(Self { s: self.s[..cut].into(), root: self.root, kind: self.kind })
    }

    pub(crate) fn beside(&self, other: &Self) -> bool {
        let folder = |p: &Self| Self::parent_len(&p.s, p.root, p.sep());
        self.kind == other.kind && !self.is_root() && !other.is_root() && self.s[..folder(self)] == other.s[..folder(other)]
    }

    pub fn parent(&self) -> Option<Self> {
        match self.kind {
            PathKind::Computer | PathKind::RecycleBin | PathKind::Home => None,
            PathKind::Unix => self.parent_in_root(),
            PathKind::Shell => self.parent_in_root().map(Self::normalized),
            PathKind::Unc if self.is_root() => self.unc_parts().and_then(|(server, ..)| Self::network_server(server)),
            _ => self.parent_in_root().or_else(|| Some(Self::computer())),
        }
    }

    pub fn file_name(&self) -> &[u8] {
        if self.is_root() {
            return self.root_label();
        }
        let sep = self.sep();
        let start = self.s.iter().rposition(|&c| c == sep).map_or(0, |p| p + 1).max(self.root as usize);
        &self.s[start..]
    }

    fn root_label(&self) -> &[u8] {
        match self.kind {
            PathKind::Computer => S::PathComputer.t().as_bytes(),
            PathKind::RecycleBin => S::PathRecycleBin.t().as_bytes(),
            PathKind::Home => S::PathHome.t().as_bytes(),
            PathKind::Unix => b"/",
            PathKind::Shell if self.is_network() => S::PathNetwork.t().as_bytes(),
            PathKind::Shell if self.is_device() => S::PathComputer.t().as_bytes(),
            _ => &self.s[..self.root as usize - 1],
        }
    }

    pub fn unc_parts(&self) -> Option<(&[u8], &[u8], &[u8])> {
        if self.kind != PathKind::Unc {
            return None;
        }
        let root = &self.s[2..self.root as usize - 1];
        let i = root.iter().position(|&c| c == b'\\')?;
        Some((&root[..i], &root[i + 1..], &self.s[self.root as usize..]))
    }

    pub fn components(&self) -> impl Iterator<Item = &[u8]> {
        let sep = self.sep();
        self.s[self.root as usize..].split(move |&c| c == sep).filter(|c| !c.is_empty())
    }

    pub fn crumbs(&self) -> Vec<(String, FsPath)> {
        let mut out = Vec::new();
        let mut p = Some(self.clone());
        while let Some(cur) = p {
            p = cur.parent();
            out.push((name::display(cur.file_name()).into_owned(), cur));
        }
        out.reverse();
        out
    }

    pub fn to_wide(&self, verbatim: bool) -> Vec<u16> {
        let mut w = Vec::with_capacity(self.s.len() + 9);
        match self.kind {
            PathKind::Drive if verbatim => w.extend(r"\\?\".encode_utf16()),
            PathKind::Unc if verbatim => {
                w.extend(r"\\?\UNC".encode_utf16());
                name::to_utf16(&self.s[1..], &mut w);
                w.push(0);
                return w;
            }
            _ => {}
        }
        name::to_utf16(&self.s, &mut w);
        w.push(0);
        w
    }
}

impl Serialize for FsPath {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.s.serialize(s)
    }
}

impl<'de> Deserialize<'de> for FsPath {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let b = Vec::<u8>::deserialize(d)?;
        FsPath::parse_exact(&b).ok_or_else(|| serde::de::Error::custom("invalid path"))
    }
}

fn trim(mut b: &[u8]) -> &[u8] {
    while let [first, rest @ ..] = b {
        if first.is_ascii_whitespace() || *first == b'"' {
            b = rest
        } else {
            break;
        }
    }
    while let [rest @ .., last] = b {
        if last.is_ascii_whitespace() || *last == b'"' {
            b = rest
        } else {
            break;
        }
    }
    b
}

pub fn outermost(paths: Vec<FsPath>) -> Vec<FsPath> {
    let folders: crate::hash::FxHashSet<&[u8]> = paths.iter().map(FsPath::as_bytes).collect();
    let mut last: Option<(&[u8], bool)> = None;
    let keep: Vec<bool> = paths
        .iter()
        .map(|path| {
            let (s, sep) = (path.as_bytes(), path.sep());
            let Some(parent) = s.iter().rposition(|&b| b == sep).map(|end| &s[..end]) else { return true };
            if last.is_none_or(|(known, _)| known != parent) {
                let covered = folders.contains(parent) || parent.iter().enumerate().any(|(end, &b)| b == sep && end > 0 && folders.contains(&parent[..end]));
                last = Some((parent, covered));
            }
            last.is_some_and(|(_, covered)| !covered)
        })
        .collect();
    if keep.iter().all(|&k| k) {
        return paths;
    }
    paths.into_iter().zip(keep).filter_map(|(path, keep)| keep.then_some(path)).collect()
}

#[cfg(test)]
#[path = "../test/path.rs"]
mod tests;
