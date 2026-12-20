use flit_core::hash::FxHashMap;
use flit_core::ui::Bitmap;
use std::collections::hash_map::Entry;
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, IoSlice, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const HEAD: u64 = 16;
const MAX_SIDE: u32 = 512;
const _: () = assert!(MAX_SIDE <= u16::MAX as u32);
const SEGMENTS: u64 = 8;
const MIN_SEGMENT: u64 = 1 << 20;

#[derive(Clone, Copy)]
struct Rec {
    seg: u32,
    at: u64,
    w: u16,
    h: u16,
}

#[derive(Clone, Copy)]
struct Segment {
    n: u32,
    len: u64,
    complete: bool,
}

struct Writer {
    file: File,
    path: PathBuf,
}

pub struct ThumbCache {
    dir: PathBuf,
    limit: u64,
    index: FxHashMap<u64, Rec>,
    segs: VecDeque<Segment>,
    out: Option<Writer>,
    readers: FxHashMap<u32, File>,
    loaded: bool,
    write_disabled: bool,
}

fn segment_number(name: &std::ffi::OsStr) -> Option<u32> {
    let digits = name.to_str()?.strip_suffix(".thumbs")?;
    if !(8..=10).contains(&digits.len()) || digits.starts_with('+') || (digits.len() > 8 && digits.starts_with('0')) {
        return None;
    }
    digits.parse().ok()
}

fn seg_path(dir: &Path, n: u32) -> PathBuf {
    dir.join(format!("{n:08}.thumbs"))
}

fn header(key: u64, w: u32, h: u32) -> [u8; HEAD as usize] {
    let mut head = [0u8; HEAD as usize];
    head[..8].copy_from_slice(&key.to_le_bytes());
    head[8..12].copy_from_slice(&w.to_le_bytes());
    head[12..].copy_from_slice(&h.to_le_bytes());
    head
}

#[cfg(windows)]
fn open_shared(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE};
    OpenOptions::new().read(true).share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0).open(path)
}

#[cfg(not(windows))]
fn open_shared(path: &Path) -> std::io::Result<File> {
    File::open(path)
}

#[cfg(target_os = "linux")]
fn lock_segment(file: &File) -> io::Result<()> {
    #[cfg(test)]
    if tests::REFUSE_LOCK.get() {
        return Err(io::Error::from_raw_os_error(libc::EOPNOTSUPP));
    }
    file.try_lock().map_err(io::Error::from)
}

#[cfg(target_os = "linux")]
fn same_segment(file: &File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    file.metadata().and_then(|a| path.symlink_metadata().map(|b| (a.dev(), a.ino()) == (b.dev(), b.ino()))).unwrap_or(false)
}

#[cfg(windows)]
fn same_segment(file: &File, path: &Path) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
    let identity = |file: &File| {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }.ok()?;
        Some((info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow))
    };
    let Some(id) = identity(file) else { return false };
    open_shared(path).is_ok_and(|current| identity(&current) == Some(id))
}

fn sane(w: u32, h: u32) -> bool {
    (1..=MAX_SIDE).contains(&w) && (1..=MAX_SIDE).contains(&h)
}

fn write_record(out: &mut File, head: &[u8], rgba: &[u8]) -> io::Result<()> {
    let mut chunks = [IoSlice::new(head), IoSlice::new(rgba)];
    let mut rest = chunks.as_mut_slice();
    while !rest.is_empty() {
        match out.write_vectored(rest) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(written) => IoSlice::advance_slices(&mut rest, written),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

impl ThumbCache {
    pub fn new(dir: PathBuf, limit_mb: u32) -> Self {
        Self { dir, limit: (limit_mb as u64) << 20, index: FxHashMap::default(), segs: VecDeque::new(), out: None, readers: FxHashMap::default(), loaded: false, write_disabled: false }
    }

    fn load(&mut self) {
        if std::mem::replace(&mut self.loaded, true) {
            return;
        }
        let mut nums: Vec<u32> = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let n = segment_number(&e.file_name())?;
                e.file_type().ok()?.is_file().then_some(n)
            })
            .collect();
        nums.sort_unstable();
        for n in nums {
            if let Some(segment) = self.scan(n) {
                self.segs.push_back(segment);
            }
        }
        self.trim();
    }

    fn scan(&mut self, n: u32) -> Option<Segment> {
        let f = open_shared(&seg_path(&self.dir, n)).ok()?;
        let total = f.metadata().ok()?.len();
        let mut r = BufReader::new(f);
        let mut direct = false;
        let (mut at, mut head) = (0u64, [0u8; HEAD as usize]);
        while at + HEAD <= total {
            let result = if direct { r.get_mut().read_exact(&mut head) } else { r.read_exact(&mut head) };
            if result.is_err() {
                break;
            }
            let Some((key, dimensions)) = head.split_first_chunk() else { break };
            let (Some(w), Some(h)) = (dimensions.first_chunk(), dimensions.last_chunk()) else { break };
            let (key, w, h) = (u64::from_le_bytes(*key), u32::from_le_bytes(*w), u32::from_le_bytes(*h));
            if !sane(w, h) {
                break;
            }
            let len = w as u64 * h as u64 * 4;
            if at + HEAD + len > total || r.seek_relative(len as i64).is_err() {
                break;
            }
            direct = len >= r.capacity() as u64;
            self.index.insert(key, Rec { seg: n, at, w: w as u16, h: h as u16 });
            at += HEAD + len;
        }
        Some(Segment { n, len: total, complete: at == total })
    }

    pub fn get(&mut self, key: u64) -> Option<Bitmap> {
        self.load();
        let rec = *self.index.get(&key)?;
        let (width, height) = (u32::from(rec.w), u32::from(rec.h));
        let read = |readers: &mut FxHashMap<u32, File>| -> std::io::Result<Vec<u8>> {
            if readers.len() >= SEGMENTS as usize && !readers.contains_key(&rec.seg) {
                if let Some(oldest) = readers.keys().min().copied() {
                    readers.remove(&oldest);
                }
            }
            let f = match readers.entry(rec.seg) {
                Entry::Occupied(e) => e.into_mut(),
                Entry::Vacant(e) => e.insert(open_shared(&seg_path(&self.dir, rec.seg))?),
            };
            f.seek(SeekFrom::Start(rec.at))?;
            let mut head = [0u8; HEAD as usize];
            f.read_exact(&mut head)?;
            if head != header(key, width, height) {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            let mut rgba = vec![0; (width * height * 4) as usize];
            f.read_exact(&mut rgba)?;
            Ok(rgba)
        };
        match read(&mut self.readers) {
            Ok(rgba) => Some(Bitmap { width, height, rgba }),
            Err(_) => {
                self.readers.remove(&rec.seg);
                self.index.remove(&key);
                None
            }
        }
    }

    fn writer(&mut self) -> io::Result<(u32, u64)> {
        let seg_limit = (self.limit / SEGMENTS).max(MIN_SEGMENT);
        let last = self.segs.back().copied();
        if let Some(Segment { n, len, .. }) = last.filter(|s| s.complete && s.len < seg_limit) {
            if self.out.is_some() || self.open(n, Some(len)).is_ok() {
                return Ok((n, len));
            }
        }
        if self.write_disabled {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let n = last.map_or(Some(1), |s| s.n.checked_add(1)).ok_or(io::ErrorKind::InvalidData)?;
        self.open(n, None)?;
        self.segs.push_back(Segment { n, len: 0, complete: true });
        Ok((n, 0))
    }

    fn exclusive(&mut self, path: &Path, create: bool) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(create);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};
            options.share_mode((FILE_SHARE_READ | FILE_SHARE_DELETE).0);
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let f = options.open(path)?;
        #[cfg(target_os = "linux")]
        if let Err(error) = lock_segment(&f) {
            if error.kind() == io::ErrorKind::Unsupported || matches!(error.raw_os_error(), Some(libc::EOPNOTSUPP | libc::ENOSYS | libc::EINVAL)) {
                self.write_disabled = true;
                if create && f.metadata().is_ok_and(|m| m.len() == 0) && same_segment(&f, path) {
                    let _ = fs::remove_file(path);
                }
            }
            return Err(error);
        }
        Ok(f)
    }

    fn open(&mut self, n: u32, existing: Option<u64>) -> io::Result<()> {
        let path = seg_path(&self.dir, n);
        let mut f = self.exclusive(&path, existing.is_none())?;
        if f.seek(SeekFrom::End(0))? != existing.unwrap_or(0) || !same_segment(&f, &path) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.out = Some(Writer { file: f, path });
        Ok(())
    }

    pub fn put(&mut self, key: u64, b: &Bitmap) {
        if self.out.as_ref().is_some_and(|writer| !same_segment(&writer.file, &writer.path)) {
            self.release();
        }
        self.load();
        if !sane(b.width, b.height) || b.rgba.len() != (b.width * b.height * 4) as usize || self.index.contains_key(&key) {
            return;
        }
        if self.write_disabled || (self.out.is_none() && fs::create_dir_all(&self.dir).is_err()) {
            return;
        }
        let (n, at) = match self.writer() {
            Ok(slot) => slot,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                self.release();
                self.load();
                if self.index.contains_key(&key) {
                    return;
                }
                let Ok(slot) = self.writer() else { return };
                slot
            }
            Err(_) => return,
        };
        if self.out.as_mut().is_none_or(|writer| write_record(&mut writer.file, &header(key, b.width, b.height), &b.rgba).is_err()) {
            self.out = None;
            return;
        }
        self.index.insert(key, Rec { seg: n, at, w: b.width as u16, h: b.height as u16 });
        if let Some(s) = self.segs.back_mut() {
            s.len += HEAD + b.rgba.len() as u64;
        }
        self.trim();
    }

    fn evict(&mut self, segment: Segment) -> bool {
        let path = seg_path(&self.dir, segment.n);
        let file = match self.exclusive(&path, false) {
            Ok(file) => file,
            Err(error) => return error.kind() == io::ErrorKind::NotFound,
        };
        if !file.metadata().is_ok_and(|m| m.len() == segment.len) || !same_segment(&file, &path) {
            return false;
        }
        fs::remove_file(path).is_ok()
    }

    fn trim(&mut self) {
        let mut i = 0;
        while !self.write_disabled && self.disk_bytes() > self.limit {
            let Some(&segment) = self.segs.get(i) else { break };
            if i + 1 == self.segs.len() && segment.complete {
                break;
            }
            if !self.evict(segment) {
                i += 1;
                continue;
            }
            self.segs.remove(i);
            self.readers.remove(&segment.n);
            self.index.retain(|_, r| r.seg != segment.n);
        }
    }

    pub fn used(&mut self) -> u64 {
        self.load();
        self.disk_bytes()
    }

    fn disk_bytes(&self) -> u64 {
        self.segs.iter().map(|s| s.len).fold(0, u64::saturating_add)
    }

    pub fn set_limit(&mut self, limit_mb: u32) {
        self.limit = (limit_mb as u64) << 20;
        if self.loaded {
            self.trim();
        }
    }

    pub fn release(&mut self) {
        *self = Self::new(self.dir.clone(), (self.limit >> 20) as u32);
    }

    pub fn clear(&mut self) -> io::Result<()> {
        self.release();
        let entries = match fs::read_dir(&self.dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            other => other?,
        };
        let mut failure = None;
        for entry in entries {
            let result = entry.and_then(|e| {
                if segment_number(&e.file_name()).is_some() && e.file_type()?.is_file() {
                    fs::remove_file(e.path())?;
                }
                Ok(())
            });
            if let Err(e) = result {
                if e.kind() != io::ErrorKind::NotFound {
                    failure.get_or_insert(e);
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

#[cfg(test)]
#[path = "../test/thumbs.rs"]
mod tests;
