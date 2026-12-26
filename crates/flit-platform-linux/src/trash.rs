use crate::fs::{filetime, scan};
use flit_core::listing::{attr, Meta};
use flit_core::{FsPath, ListingBuilder};
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

const STICKY: u32 = 0o1000;
const MAX_INFO: u64 = 64 << 10;
const MAX_NAME: usize = 255;
const INFO_SUFFIX: &str = ".trashinfo";

pub struct Trash {
    home: PathBuf,
    uid: u32,
}

fn device(mut p: &Path) -> io::Result<u64> {
    loop {
        match fs::symlink_metadata(p) {
            Ok(m) => return Ok(m.dev()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => p = p.parent().ok_or(e)?,
            Err(e) => return Err(e),
        }
    }
}

fn mount_point(path: &Path, dev: u64) -> PathBuf {
    let mut top = path.parent().unwrap_or(Path::new("/"));
    while let Some(up) = top.parent() {
        if fs::symlink_metadata(up).map(|m| m.dev()).ok() != Some(dev) {
            break;
        }
        top = up;
    }
    top.to_path_buf()
}

fn private_dirs(p: &Path) -> io::Result<()> {
    if p.is_dir() {
        return Ok(());
    }
    DirBuilder::new().recursive(true).mode(0o700).create(p)
}

pub fn percent_encode(path: &[u8]) -> String {
    percent_encode_keeping(path, b"-_.~/")
}

pub fn percent_encode_keeping(path: &[u8], keep: &[u8]) -> String {
    const HEX: &[u8] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(path.len());
    for &byte in path {
        if byte.is_ascii_alphanumeric() || keep.contains(&byte) {
            encoded.push(byte as char);
        } else {
            encoded.push('%');
            encoded.push(HEX[(byte >> 4) as usize] as char);
            encoded.push(HEX[(byte & 15) as usize] as char);
        }
    }
    encoded
}

pub fn percent_decode(s: &[u8]) -> Vec<u8> {
    let hex = |b: Option<&u8>| b.and_then(|&b| (b as char).to_digit(16)).map(|d| d as u8);
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        match (s[i], hex(s.get(i + 1)), hex(s.get(i + 2))) {
            (b'%', Some(high), Some(low)) => {
                out.push(high << 4 | low);
                i += 3;
            }
            (b, ..) => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, what.to_owned())
}

pub fn local_time(secs: i64) -> String {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&secs, &mut tm) };
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
}

pub fn trash_time(s: &[u8]) -> Option<i64> {
    parse_local_time(s).map(|t| filetime(t, 0))
}

fn parse_local_time(s: &[u8]) -> Option<i64> {
    let s = std::str::from_utf8(s).ok()?;
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i32>().ok();
    if s.len() < 19 || s.as_bytes()[4] != b'-' || s.as_bytes()[10] != b'T' {
        return None;
    }
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = num(0..4)? - 1900;
    tm.tm_mon = num(5..7)? - 1;
    tm.tm_mday = num(8..10)?;
    tm.tm_hour = num(11..13)?;
    tm.tm_min = num(14..16)?;
    tm.tm_sec = num(17..19)?;
    tm.tm_isdst = -1;
    let t = unsafe { libc::mktime(&mut tm) };
    (t != -1).then_some(t)
}

fn remove_any(p: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(p)?.is_dir() {
        return fs::remove_file(p);
    }
    match fs::remove_dir_all(p) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => remove_forcing(p, rustix::process::getuid().as_raw()),
        done => done,
    }
}

fn remove_forcing(p: &Path, uid: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let meta = fs::symlink_metadata(p)?;
    if !meta.is_dir() {
        return fs::remove_file(p);
    }
    if meta.uid() == uid && meta.mode() & 0o700 != 0o700 {
        fs::set_permissions(p, fs::Permissions::from_mode((meta.mode() & 0o7777) | 0o700))?;
    }
    for entry in fs::read_dir(p)? {
        remove_forcing(&entry?.path(), uid)?;
    }
    fs::remove_dir(p)
}

fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn candidate(base: &OsStr, k: u32) -> OsString {
    let number = if k > 1 { format!(".{k}") } else { String::new() };
    let mut name = shortened(base.as_bytes(), MAX_NAME - INFO_SUFFIX.len() - number.len());
    name.extend_from_slice(number.as_bytes());
    OsString::from_vec(name)
}

fn shortened(name: &[u8], room: usize) -> Vec<u8> {
    if name.len() <= room {
        return name.to_vec();
    }
    let ext = flit_core::name::ext_len(name);
    let tail = if ext == 0 || ext + 1 > room / 2 { &b""[..] } else { &name[name.len() - ext - 1..] };
    let end = room - tail.len();
    let cut = (end.saturating_sub(3)..=end).rev().find(|&at| name[at] & 0xc0 != 0x80).unwrap_or(end);
    [&name[..cut], tail].concat()
}

fn resolved(path: &Path) -> PathBuf {
    let Some((mut above, name)) = path.parent().zip(path.file_name()) else { return path.to_path_buf() };
    let mut below = PathBuf::from(name);
    loop {
        if let Ok(real) = fs::canonicalize(above) {
            return real.join(below);
        }
        let Some((up, name)) = above.parent().zip(above.file_name()) else { return path.to_path_buf() };
        below = Path::new(name).join(below);
        above = up;
    }
}

pub fn same_origin(recorded: &Path, original: &Path) -> bool {
    recorded == original || recorded == resolved(original)
}

impl Trash {
    pub fn new(home: PathBuf, uid: u32) -> Self {
        Self { home, uid }
    }

    pub fn from_env() -> Option<Self> {
        let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
        let data = data.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))?;
        Some(Self::new(data.join("Trash"), rustix::process::getuid().as_raw()))
    }

    fn place(&self, path: &Path, dev: u64) -> io::Result<(PathBuf, Vec<u8>)> {
        if device(&self.home)? == dev {
            return Ok((self.home.clone(), path.as_os_str().as_bytes().to_vec()));
        }
        let path = resolved(path);
        let top = mount_point(&path, dev);
        let relative = path.strip_prefix(&top).unwrap_or(&path).as_os_str().as_bytes().to_vec();
        Ok((self.top_trash(&top), relative))
    }

    fn top_trash(&self, top: &Path) -> PathBuf {
        let shared = top.join(".Trash");
        let usable = fs::symlink_metadata(&shared).is_ok_and(|m| m.is_dir() && m.mode() & STICKY != 0);
        let per_user = shared.join(self.uid.to_string());
        if usable && private_dirs(&per_user).is_ok() {
            return per_user;
        }
        top.join(format!(".Trash-{}", self.uid))
    }

    fn base_of(&self, dir: &Path) -> Option<PathBuf> {
        if dir == self.home {
            return self.home.parent().map(Path::to_path_buf);
        }
        let name = dir.file_name()?.as_bytes();
        let uid = self.uid.to_string();
        let parent = dir.parent()?;
        if name == format!(".Trash-{uid}").as_bytes() {
            return Some(parent.to_path_buf());
        }
        if name == uid.as_bytes() && parent.file_name()? == ".Trash" {
            return parent.parent().map(Path::to_path_buf);
        }
        None
    }

    pub fn entry(&self, trashed: &Path) -> io::Result<(PathBuf, PathBuf)> {
        self.record(trashed).map(|(info, original, _)| (info, original))
    }

    pub fn volume_dirs(&self, top: &Path) -> [PathBuf; 2] {
        [top.join(".Trash").join(self.uid.to_string()), top.join(format!(".Trash-{}", self.uid))]
    }

    pub fn dirs(&self, tops: &[PathBuf]) -> Vec<PathBuf> {
        let mut out = vec![self.home.clone()];
        for top in tops {
            for dir in self.volume_dirs(top) {
                if !out.contains(&dir) && fs::symlink_metadata(dir.join("files")).is_ok_and(|m| m.is_dir()) {
                    out.push(dir);
                }
            }
        }
        out
    }

    pub fn list(&self, dirs: &[PathBuf], out: &mut ListingBuilder<'_>) {
        for dir in dirs {
            let files = dir.join("files");
            let mut found = Vec::new();
            let _ = scan(&files, |name, meta| {
                found.push((name.to_vec(), meta));
                true
            });
            for (name, meta) in found {
                let trashed = files.join(OsStr::from_bytes(&name));
                let Ok((_, original, deleted)) = self.record(&trashed) else { continue };
                let (Some(recycled), Some(origin), Some(shown)) = (FsPath::parse_exact(trashed.as_os_str().as_bytes()), original.parent().and_then(|p| FsPath::parse_exact(p.as_os_str().as_bytes())), original.file_name()) else { continue };
                let folder = meta.attrs & attr::DIR != 0;
                let attrs = meta.attrs & !attr::HIDDEN | if folder { 0 } else { attr::SIZE_KNOWN };
                out.push(shown.as_bytes(), Meta { size: if folder { 0 } else { meta.size }, modified: deleted, created: deleted, attrs });
                let names = &mut out.listing.names;
                names.extend_from_slice(recycled.as_bytes());
                names.push(0);
                names.extend_from_slice(origin.as_bytes());
            }
            if !out.batch_done() {
                return;
            }
        }
    }

    pub fn purge(&self, trashed: &Path) -> io::Result<()> {
        let (info, _) = self.entry(trashed)?;
        remove_any(trashed)?;
        fs::remove_file(info)
    }

    pub fn empty(&self, dirs: &[PathBuf]) -> (Vec<PathBuf>, Option<io::Error>) {
        let job = flit_platform::Job::detached(flit_core::provider::Resolve::Skip);
        let result = self.empty_with(dirs, &job);
        (result.items.iter().filter_map(|(path, _)| crate::fs::host(path).map(Path::to_owned)).collect(), result.error.map(|e| io::Error::other(e.message)))
    }

    pub fn empty_with(&self, dirs: &[PathBuf], job: &flit_platform::Job) -> flit_platform::OpOutcome {
        let mut items = Vec::new();
        let mut error = None;
        for dir in dirs {
            if job.cancelled() {
                break;
            }
            let files = dir.join("files");
            let entries = match fs::read_dir(&files) {
                Ok(list) => list,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => {
                    error = Some(e);
                    continue;
                }
            };
            for entry in entries {
                if job.cancelled() {
                    break;
                }
                match entry {
                    Ok(entry) => {
                        if let Some(path) = FsPath::parse_exact(entry.path().as_os_str().as_bytes()) {
                            items.push(path);
                        }
                    }
                    Err(e) => error = Some(e),
                }
            }
        }
        let mut out = crate::ops::delete_payloads(items, job);
        for dir in dirs {
            if job.cancelled() {
                break;
            }
            let files = dir.join("files");
            let entries = match fs::read_dir(dir.join("info")) {
                Ok(list) => list,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => {
                    error = Some(e);
                    continue;
                }
            };
            for entry in entries {
                if job.cancelled() {
                    break;
                }
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(e) => {
                        error = Some(e);
                        continue;
                    }
                };
                let name = entry.file_name();
                let payload = name.as_bytes().strip_suffix(INFO_SUFFIX.as_bytes()).map(|n| files.join(OsStr::from_bytes(n)));
                if payload.is_some_and(|p| fs::symlink_metadata(p).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)) {
                    if let Err(e) = fs::remove_file(entry.path()) {
                        error = Some(e);
                    }
                }
            }
            if !job.cancelled() {
                let _ = fs::remove_file(dir.join("directorysizes"));
            }
        }
        if job.cancelled() && out.error.is_none() {
            out.error = Some(flit_platform::PlatformError::cancelled(libc::ECANCELED as i64, flit_platform::CANCELLED));
        }
        if out.error.is_none() {
            out.error = error.map(|e| flit_platform::PlatformError::from_io(&e, e.to_string()));
        }
        out
    }

    fn record(&self, trashed: &Path) -> io::Result<(PathBuf, PathBuf, i64)> {
        let not_trashed = || invalid("the item is not in a Trash folder Flit knows");
        let name = trashed.file_name().ok_or_else(not_trashed)?;
        let files = trashed.parent().filter(|f| f.file_name() == Some(OsStr::new("files"))).ok_or_else(not_trashed)?;
        let dir = files.parent().ok_or_else(not_trashed)?;
        let base = self.base_of(dir).ok_or_else(not_trashed)?;
        let mut info_name = name.to_os_string();
        info_name.push(INFO_SUFFIX);
        let info = dir.join("info").join(info_name);
        let mut text = Vec::new();
        File::open(&info)?.take(MAX_INFO).read_to_end(&mut text)?;
        let path = text.split(|&b| b == b'\n').find_map(|l| l.strip_prefix(b"Path=")).ok_or_else(|| invalid("the Trash entry has no Path line"))?;
        let original = PathBuf::from(OsString::from_vec(percent_decode(path.trim_ascii_end())));
        let deleted = text.split(|&b| b == b'\n').find_map(|l| l.strip_prefix(b"DeletionDate=")).and_then(|d| trash_time(d.trim_ascii())).unwrap_or(0);
        Ok((info, if original.is_absolute() { original } else { base.join(original) }, deleted))
    }

    pub fn trash(&self, path: &Path) -> io::Result<PathBuf> {
        self.trash_with(path, path, false)
    }

    pub fn trash_from(&self, path: &Path, original: &Path) -> io::Result<PathBuf> {
        self.trash_with(path, original, false)
    }

    pub(crate) fn trash_checked(&self, path: &Path) -> io::Result<PathBuf> {
        self.trash_with(path, path, true)
    }

    fn trash_with(&self, path: &Path, original: &Path, checked: bool) -> io::Result<PathBuf> {
        let base = original.file_name().ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
        let dev = fs::symlink_metadata(path)?.dev();
        let (dir, original) = self.place(original, dev)?;
        let (files, info) = (dir.join("files"), dir.join("info"));
        private_dirs(&files)?;
        private_dirs(&info)?;
        let record = format!("[Trash Info]\nPath={}\nDeletionDate={}\n", percent_encode(&original), local_time(now_secs()));
        for k in 1.. {
            let name = candidate(base, k);
            let mut info_name = name.clone().into_vec();
            info_name.extend_from_slice(INFO_SUFFIX.as_bytes());
            let info_path = info.join(OsStr::from_bytes(&info_name));
            let mut file = match OpenOptions::new().write(true).create_new(true).open(&info_path) {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            };
            let target = files.join(&name);
            if fs::symlink_metadata(&target).is_ok() {
                let _ = fs::remove_file(&info_path);
                continue;
            }
            let moved = file.write_all(record.as_bytes()).and_then(|()| {
                if !checked {
                    return fs::rename(path, &target);
                }
                file.sync_data()?;
                let from = crate::fs::cstring(path.as_os_str().as_bytes())?;
                let to = crate::fs::cstring(target.as_os_str().as_bytes())?;
                crate::ops::rename_exact(rustix::fs::CWD, &from, rustix::fs::CWD, &to)
            });
            if let Err(e) = moved {
                let _ = fs::remove_file(&info_path);
                if e.kind() == io::ErrorKind::AlreadyExists {
                    continue;
                }
                return Err(e);
            }
            return Ok(target);
        }
        unreachable!()
    }
}

#[cfg(test)]
#[path = "../test/trash.rs"]
mod tests;
