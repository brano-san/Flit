use flit_core::listing::{attr, DirStats};
use flit_core::path::PathKind;
use flit_core::provider::Totals;
use flit_core::sort::ViewSpec;
use flit_core::tags::{FileKey, Tags};
use flit_core::{FsError, FsErrorKind, FsPath, ListingBuilder, Meta};
use flit_platform::{Fs, SpaceEntry};
use rustix::fs::{self, AtFlags, Mode, OFlags, StatxAttributes, StatxFlags, CWD};
use rustix::process;
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, OsStr};
use std::io::{self, Read};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

#[path = "dirent.rs"]
mod dirent;

pub(crate) const DENTS_BUFFER: usize = 64 << 10;
const BATCH: usize = 1024;
pub const DEEP_LIMIT: usize = 2_000_000;
const EPOCH_GAP_SECS: i64 = 11_644_473_600;
const DT_DIR: u8 = 4;
const DT_LNK: u8 = 10;
pub const HIDDEN_LIST: &CStr = c".hidden";
const HIDDEN_LIST_MAX: u64 = 1 << 20;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub sec: i64,
    pub nsec: u32,
}

impl Stamp {
    pub fn new(sec: i64, nsec: u32) -> Self {
        Self { sec, nsec }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Node {
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub dev: u64,
    pub ino: u64,
    pub atime: Stamp,
    pub mtime: Stamp,
    pub btime: i64,
    pub mount_root: Option<bool>,
    pub blocks: u64,
}

impl Node {
    pub fn kind(&self) -> u32 {
        self.mode & libc::S_IFMT
    }

    pub fn is_dir(&self) -> bool {
        self.kind() == libc::S_IFDIR
    }

    pub fn is_link(&self) -> bool {
        self.kind() == libc::S_IFLNK
    }

    pub fn allocated(&self) -> u64 {
        self.blocks.saturating_mul(512)
    }

    pub fn mounted_on(&self, parent_dev: u64) -> bool {
        self.mount_root.unwrap_or(self.dev != parent_dev)
    }

    pub fn meta(&self, name: &[u8]) -> Meta {
        to_meta(name, self, || false)
    }
}

static NO_STATX: AtomicBool = AtomicBool::new(false);

pub fn filetime(sec: i64, nsec: i64) -> i64 {
    (sec + EPOCH_GAP_SECS) * 10_000_000 + nsec / 100
}

pub fn host(p: &FsPath) -> Option<&Path> {
    (p.kind() == PathKind::Unix).then(|| Path::new(OsStr::from_bytes(p.as_bytes())))
}

pub fn rename_local_noreplace(from: &FsPath, to: &FsPath) -> io::Result<()> {
    let host_bytes = |path: &FsPath| cstring(host(path).ok_or(io::ErrorKind::InvalidInput)?.as_os_str().as_bytes());
    let (from, to) = (host_bytes(from)?, host_bytes(to)?);
    crate::ops::rename_free(CWD, &from, CWD, &to)
}

pub fn fs_error(e: &io::Error) -> FsError {
    let code = e.raw_os_error().unwrap_or(-1);
    let kind = match code {
        libc::ENOENT => FsErrorKind::NotFound,
        libc::EACCES | libc::EPERM => FsErrorKind::AccessDenied,
        libc::ENOTDIR => FsErrorKind::NotADirectory,
        _ => FsErrorKind::Other,
    };
    FsError { kind, code: code as i64 }
}

pub fn cstring(p: &[u8]) -> io::Result<CString> {
    CString::new(p).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))
}

pub(crate) fn statfs(probe: &CStr) -> Option<(u32, [i32; 2])> {
    let st = fs::statfs(probe).ok()?;
    let fsid: [i32; 2] = unsafe { std::mem::transmute(st.f_fsid) };
    Some((st.f_type as u32, fsid))
}

fn dev_of(major: u32, minor: u32) -> u64 {
    (major as u64) << 32 | minor as u64
}

pub(crate) fn device_numbers(dev: u64) -> (u32, u32) {
    ((dev >> 32) as u32, dev as u32)
}

pub fn node_at(dir: BorrowedFd<'_>, name: &CStr, follow: bool) -> io::Result<Node> {
    let nofollow = if follow { AtFlags::empty() } else { AtFlags::SYMLINK_NOFOLLOW };
    if !NO_STATX.load(Ordering::Relaxed) {
        match fs::statx(dir, name, nofollow | AtFlags::NO_AUTOMOUNT, StatxFlags::BASIC_STATS | StatxFlags::BTIME) {
            Ok(sx) => {
                let btime = if sx.stx_mask & StatxFlags::BTIME.bits() != 0 { filetime(sx.stx_btime.tv_sec, sx.stx_btime.tv_nsec as i64) } else { 0 };
                let mount_root = sx.stx_attributes_mask.contains(StatxAttributes::MOUNT_ROOT).then_some(sx.stx_attributes.contains(StatxAttributes::MOUNT_ROOT));
                return Ok(Node {
                    mode: sx.stx_mode as u32,
                    uid: sx.stx_uid,
                    gid: sx.stx_gid,
                    size: sx.stx_size,
                    dev: dev_of(sx.stx_dev_major, sx.stx_dev_minor),
                    ino: sx.stx_ino,
                    atime: Stamp::new(sx.stx_atime.tv_sec, sx.stx_atime.tv_nsec),
                    mtime: Stamp::new(sx.stx_mtime.tv_sec, sx.stx_mtime.tv_nsec),
                    btime,
                    mount_root,
                    blocks: sx.stx_blocks,
                });
            }
            Err(rustix::io::Errno::NOSYS) => NO_STATX.store(true, Ordering::Relaxed),
            Err(error) => return Err(error.into()),
        }
    }
    let st = fs::statat(dir, name, nofollow)?;
    Ok(Node {
        mode: st.st_mode,
        uid: st.st_uid,
        gid: st.st_gid,
        size: st.st_size as u64,
        dev: dev_of(libc::major(st.st_dev), libc::minor(st.st_dev)),
        ino: st.st_ino,
        atime: Stamp::new(st.st_atime, st.st_atime_nsec as u32),
        mtime: Stamp::new(st.st_mtime, st.st_mtime_nsec as u32),
        btime: 0,
        mount_root: None,
        blocks: st.st_blocks as u64,
    })
}

struct Identity {
    uid: u32,
    groups: Vec<u32>,
}

impl Identity {
    fn current() -> &'static Self {
        static IDENTITY: std::sync::OnceLock<Identity> = std::sync::OnceLock::new();
        IDENTITY.get_or_init(|| {
            let mut groups = process::getgroups().unwrap_or_default();
            groups.push(process::getegid());
            Identity { uid: process::geteuid().as_raw(), groups: groups.into_iter().map(|g| g.as_raw()).collect() }
        })
    }

    fn readable(&self, node: &Node) -> bool {
        if self.uid == 0 || node.is_link() {
            return true;
        }
        let bit = if self.uid == node.uid {
            0o400
        } else if self.groups.contains(&node.gid) {
            0o040
        } else {
            0o004
        };
        node.mode & bit != 0
    }
}

fn to_meta(name: &[u8], node: &Node, target_dir: impl FnOnce() -> bool) -> Meta {
    let mut attrs = 0;
    if node.is_link() {
        attrs |= attr::LINK;
        if target_dir() {
            attrs |= attr::DIR;
        }
    } else if node.is_dir() {
        attrs |= attr::DIR;
    } else if node.kind() == libc::S_IFREG && node.mode & 0o111 != 0 {
        attrs |= attr::EXEC;
    }
    if name.first() == Some(&b'.') {
        attrs |= attr::HIDDEN;
    }
    if node.mode & 0o222 == 0 {
        attrs |= attr::READONLY;
    }
    if matches!(node.kind(), libc::S_IFREG | libc::S_IFDIR) && !Identity::current().readable(node) {
        attrs |= attr::UNREADABLE;
    }
    Meta { size: node.size, modified: filetime(node.mtime.sec, node.mtime.nsec as i64), created: node.btime, attrs }
}

fn entry_meta(dir: BorrowedFd<'_>, name: &CStr, d_type: u8) -> Meta {
    entry_at(dir, name, d_type).0
}

fn entry_at(dir: BorrowedFd<'_>, name: &CStr, d_type: u8) -> (Meta, i64, Option<Node>) {
    let bytes = name.to_bytes();
    match node_at(dir, name, false) {
        Ok(node) => (to_meta(bytes, &node, || node_at(dir, name, true).is_ok_and(|t| t.is_dir())), filetime(node.atime.sec, node.atime.nsec as i64), Some(node)),
        Err(_) => {
            let attrs = match d_type {
                DT_DIR => attr::DIR,
                DT_LNK => attr::LINK,
                _ => 0,
            };
            (Meta { attrs: attrs | if bytes.first() == Some(&b'.') { attr::HIDDEN } else { 0 }, ..Default::default() }, 0, None)
        }
    }
}

pub fn stat_path(path: &Path) -> io::Result<Meta> {
    let c = cstring(path.as_os_str().as_bytes())?;
    let node = node_at(CWD, &c, false)?;
    let name = path.file_name().map_or(&b""[..], |n| n.as_bytes());
    Ok(to_meta(name, &node, || node_at(CWD, &c, true).is_ok_and(|t| t.is_dir())))
}

pub fn open_dir(path: &Path) -> io::Result<OwnedFd> {
    let c = cstring(path.as_os_str().as_bytes())?;
    Ok(fs::open(&c, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?)
}

pub fn open_dir_at(dir: BorrowedFd<'_>, name: &CStr) -> io::Result<OwnedFd> {
    open_at(dir, name, OFlags::RDONLY | OFlags::DIRECTORY, 0)
}

pub fn open_at(dir: BorrowedFd<'_>, name: &CStr, flags: OFlags, mode: u32) -> io::Result<OwnedFd> {
    Ok(fs::openat(dir, name, flags | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::from_raw_mode(mode))?)
}

pub fn dents(fd: BorrowedFd<'_>, mut each: impl FnMut(&CStr, u8) -> bool) -> io::Result<()> {
    dents_ino(fd, |name, d_type, _| each(name, d_type))
}

pub fn dents_ino(fd: BorrowedFd<'_>, each: impl FnMut(&CStr, u8, u64) -> bool) -> io::Result<()> {
    thread_local! {
        static BUFFER: std::cell::Cell<Vec<u8>> = const { std::cell::Cell::new(Vec::new()) };
    }
    let mut buf = BUFFER.take();
    buf.resize(DENTS_BUFFER, 0);
    let result = read_dents(fd.as_raw_fd(), &mut buf, each);
    BUFFER.set(buf);
    result
}

fn read_dents(fd: libc::c_int, buf: &mut [u8], mut each: impl FnMut(&CStr, u8, u64) -> bool) -> io::Result<()> {
    loop {
        let n = unsafe { libc::syscall(libc::SYS_getdents64, fd, buf.as_mut_ptr(), buf.len()) };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        if n == 0 {
            return Ok(());
        }
        match dirent::for_each(&buf[..n as usize], &mut each) {
            Some(std::ops::ControlFlow::Continue(())) => {}
            Some(std::ops::ControlFlow::Break(())) => return Ok(()),
            None => return Err(io::Error::from_raw_os_error(libc::EIO)),
        }
    }
}

pub fn names(fd: BorrowedFd<'_>) -> io::Result<Vec<CString>> {
    let mut out = Vec::new();
    dents(fd, |name, _| {
        out.push(name.to_owned());
        true
    })?;
    Ok(out)
}

pub fn parse_hidden_list(text: &[u8]) -> HashSet<Vec<u8>> {
    text.split(|&b| b == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l)).filter(|l| !l.is_empty()).map(<[u8]>::to_vec).collect()
}

pub fn hidden_list(dir: BorrowedFd<'_>) -> HashSet<Vec<u8>> {
    let Ok(fd) = open_at(dir, HIDDEN_LIST, OFlags::RDONLY | OFlags::NONBLOCK, 0) else { return HashSet::new() };
    let file = std::fs::File::from(fd);
    let mut text = Vec::new();
    match file.metadata().is_ok_and(|m| m.is_file()) && file.take(HIDDEN_LIST_MAX).read_to_end(&mut text).is_ok() {
        true => parse_hidden_list(&text),
        false => HashSet::new(),
    }
}

pub fn hidden_list_in(dir: &Path) -> HashSet<Vec<u8>> {
    open_dir(dir).map(|fd| hidden_list(fd.as_fd())).unwrap_or_default()
}

pub fn mark_listed_hidden(meta: &mut Meta, name: &[u8], hidden: &HashSet<Vec<u8>>) {
    if flit_platform::pending::is_delete_name(name) {
        meta.attrs &= !attr::HIDDEN;
    }
    if !hidden.is_empty() && hidden.contains(name) {
        meta.attrs |= attr::HIDDEN;
    }
}

pub fn scan(dir: &Path, each: impl FnMut(&[u8], Meta) -> bool) -> io::Result<()> {
    scan_with_mounts(dir, &crate::mounts::read_remote_points(), true, each)
}

fn mount_meta(name: &[u8]) -> Meta {
    Meta { attrs: attr::DIR | if name.starts_with(b".") { attr::HIDDEN } else { 0 }, ..Default::default() }
}

fn scan_with_mounts(dir: &Path, points: &[PathBuf], mark_hidden: bool, mut each: impl FnMut(&[u8], Meta) -> bool) -> io::Result<()> {
    let children = crate::mounts::remote_children(dir, points);
    let fd = open_dir(dir)?;
    let hidden = mark_hidden.then(|| hidden_list(fd.as_fd()));
    dents(fd.as_fd(), |name, d_type| {
        if flit_platform::pending::is_stage_name(name.to_bytes()) {
            return true;
        }
        let mut meta = if children.contains(&name.to_bytes()) { mount_meta(name.to_bytes()) } else { entry_meta(fd.as_fd(), name, d_type) };
        if let Some(hidden) = &hidden {
            mark_listed_hidden(&mut meta, name.to_bytes(), hidden);
        }
        each(name.to_bytes(), meta)
    })
}

fn tree_size(root: &Path, points: &[PathBuf], keep_going: &dyn Fn() -> bool) -> DirStats {
    let _idle = crate::io_priority::IdleIo::enter();
    let mut s = DirStats::default();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if !keep_going() {
            break;
        }
        if points.contains(&dir) {
            s.partial = true;
            continue;
        }
        let read = scan_with_mounts(&dir, points, false, |name, m| {
            if m.attrs & attr::DIR != 0 {
                s.folders = s.folders.saturating_add(1);
                if m.attrs & attr::LINK == 0 {
                    stack.push(dir.join(OsStr::from_bytes(name)));
                }
            } else {
                s.add(DirStats { size: m.size, files: 1, ..Default::default() });
            }
            !s.items().is_multiple_of(BATCH as u64) || keep_going()
        });
        s.partial |= read.is_err();
    }
    s
}

pub(crate) fn grown(limit: u64, query: impl Fn() -> rustix::io::Result<usize>, mut read: impl FnMut(&mut [u8]) -> rustix::io::Result<usize>) -> io::Result<Vec<u8>> {
    for _ in 0..3 {
        let size = query()?;
        if size as u64 > limit {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = vec![0u8; size.max(1)];
        match read(&mut bytes) {
            Ok(count) if count <= bytes.len() => {
                bytes.truncate(count);
                return Ok(bytes);
            }
            Ok(_) | Err(rustix::io::Errno::RANGE) => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(io::Error::other(flit_core::i18n::S::PortableMetaChanged.en()))
}

pub(crate) fn file_xattr(fd: BorrowedFd<'_>, name: &CStr, limit: u64) -> io::Result<Vec<u8>> {
    grown(limit, || fs::fgetxattr_query(fd, name), |buf| fs::fgetxattr(fd, name, buf))
}

pub fn xattr(path: &Path, name: &str) -> Option<Vec<u8>> {
    let (p, n) = (cstring(path.as_os_str().as_bytes()).ok()?, CString::new(name).ok()?);
    grown(65536, || fs::lgetxattr_query(&p, &n), |buf| fs::lgetxattr(&p, &n, buf)).ok()
}

pub fn xattr_names(path: &Path) -> Vec<String> {
    let Ok(p) = cstring(path.as_os_str().as_bytes()) else { return Vec::new() };
    let list = grown(65536, || fs::llistxattr_query(&p), |buf| fs::llistxattr(&p, buf)).unwrap_or_default();
    list.split(|&b| b == 0).filter(|n| !n.is_empty()).map(|n| String::from_utf8_lossy(n).into_owned()).collect()
}

const MEASURE_REPORT_EVERY: std::time::Duration = std::time::Duration::from_millis(200);

pub fn measure(items: &[(FsPath, Option<u64>)], keep_going: &dyn Fn() -> bool, report: &mut dyn FnMut(&Totals)) -> Totals {
    let stat = |p: &[u8], follow: bool| cstring(p).and_then(|c| node_at(CWD, &c, follow)).ok();
    let accessed = items.first().and_then(|(p, _)| stat(p.as_bytes(), true)).map_or(0, |n| filetime(n.atime.sec, n.atime.nsec as i64));
    let mut t = Totals { accessed, ..Totals::default() };
    let mut last = std::time::Instant::now();
    for (root, size) in items {
        let Some(path) = host(root) else { continue };
        let node = stat(path.as_os_str().as_bytes(), false);
        if let Some(size) = size {
            t.size = t.size.saturating_add(*size);
            t.on_disk = t.on_disk.saturating_add(node.map_or(0, |n| n.allocated()));
            continue;
        }
        let Some(node) = node else { continue };
        if !node.is_dir() {
            t.size = t.size.saturating_add(node.size);
            t.on_disk = t.on_disk.saturating_add(node.allocated());
            continue;
        }
        let mut stack = vec![path.as_os_str().as_bytes().to_vec()];
        while let Some(dir) = stack.pop() {
            if !keep_going() {
                return t;
            }
            let Ok(c) = cstring(&dir) else { continue };
            let Ok(fd) = open_dir_at(CWD, &c) else { continue };
            let _ = dents(fd.as_fd(), |name, _| {
                let Ok(n) = node_at(fd.as_fd(), name, false) else { return true };
                if n.is_dir() {
                    t.folders += 1;
                    stack.push(joined(&dir, name.to_bytes()));
                } else if n.is_link() && node_at(fd.as_fd(), name, true).is_ok_and(|target| target.is_dir()) {
                    t.folders += 1;
                } else {
                    t.files += 1;
                    t.size = t.size.saturating_add(n.size);
                    t.on_disk = t.on_disk.saturating_add(n.allocated());
                }
                keep_going()
            });
            if last.elapsed() >= MEASURE_REPORT_EVERY {
                last = std::time::Instant::now();
                report(&t);
            }
        }
    }
    t
}

pub fn dir_sizes(dir: &Path, items: &[(u32, PathBuf)], keep_going: &(dyn Fn() -> bool + Sync), report: &(dyn Fn(u32, DirStats) + Sync)) {
    let points = crate::mounts::read_remote_points();
    let next = AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).min(items.len());
    let work = || {
        while let Some((idx, name)) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
            if !keep_going() {
                return;
            }
            let stats = tree_size(&dir.join(name), &points, keep_going);
            if keep_going() {
                report(*idx, stats);
            }
        }
    };
    std::thread::scope(|s| {
        for _ in 0..workers {
            if std::thread::Builder::new().spawn_scoped(s, work).is_err() {
                work();
                break;
            }
        }
    });
}

fn identity(fd: BorrowedFd<'_>) -> Option<(u64, u64)> {
    fs::fstat(fd).ok().map(|st| (st.st_dev, st.st_ino))
}

fn joined(dir: &[u8], name: &[u8]) -> Vec<u8> {
    let mut out = dir.to_vec();
    if !out.ends_with(b"/") {
        out.push(b'/');
    }
    out.extend_from_slice(name);
    out
}

pub fn walls(mounts: &[crate::mounts::Mount]) -> HashMap<Vec<u8>, bool> {
    mounts.iter().map(|m| (m.point.clone(), !m.is_storage() || m.fstype.starts_with("fuse."))).collect()
}

fn walled(root: &[u8], walls: &HashMap<Vec<u8>, bool>) -> bool {
    let inside = |p: &[u8]| root.starts_with(p) && (p == b"/" || root.len() == p.len() || root[p.len()] == b'/');
    walls.iter().filter(|(p, _)| inside(p)).max_by_key(|(p, _)| p.len()).is_some_and(|(_, &w)| w)
}

struct Tagging {
    dev: u64,
    tags: Arc<Tags>,
    volume: u32,
}

impl Tagging {
    fn of(out: &mut ListingBuilder<'_>, fd: BorrowedFd<'_>, dir: &Path) -> Option<Self> {
        let (dev, volume) = out.wants_ids().then(|| crate::tags::dir_volume(fd, dir)).flatten()?;
        out.set_volume(volume);
        let (tags, volume) = out.tagging()?;
        Some(Self { dev, tags, volume })
    }

    fn id_of(&self, dir: BorrowedFd<'_>, name: &CStr, node: Node) -> Option<u64> {
        (self.dev == node.dev && self.tags.may_tag(self.volume, node.ino as u32)).then(|| crate::tags::entry_id(dir, name, &node))
    }
}

pub fn read_deep(root: &Path, b: &mut ListingBuilder<'_>, view: &ViewSpec, walls: &HashMap<Vec<u8>, bool>, limit: usize, keep_going: &dyn Fn() -> bool) {
    let base = root.as_os_str().as_bytes();
    if walled(base, walls) {
        return;
    }
    let Some(top) = open_dir(root).ok().and_then(|fd| identity(fd.as_fd())) else { return };
    let mut seen = HashSet::from([top]);
    let mut stack = flit_platform::folders_to_read(&b.listing, view);
    while let Some(rel) = stack.pop() {
        if !keep_going() || b.listing.len() >= limit {
            return;
        }
        let abs = joined(base, &rel);
        if walls.get(&abs) == Some(&true) {
            continue;
        }
        let Ok(fd) = open_dir(Path::new(OsStr::from_bytes(&abs))) else { continue };
        if !identity(fd.as_fd()).is_some_and(|id| seen.insert(id)) {
            continue;
        }
        let tagging = Tagging::of(b, fd.as_fd(), Path::new(OsStr::from_bytes(&abs)));
        let mut n = 0usize;
        let hidden = hidden_list(fd.as_fd());
        let _ = dents(fd.as_fd(), |name, d_type| {
            if b.listing.len() >= limit {
                return false;
            }
            if flit_platform::pending::is_stage_name(name.to_bytes()) {
                return true;
            }
            let (mut meta, accessed, node) = if matches!(d_type, DT_DIR | 0) && walls.get(&joined(&abs, name.to_bytes())) == Some(&true) { (mount_meta(name.to_bytes()), 0, None) } else { entry_at(fd.as_fd(), name, d_type) };
            mark_listed_hidden(&mut meta, name.to_bytes(), &hidden);
            let i = b.push_nested(name.to_bytes(), meta, accessed, &rel);
            if let Some((tagging, id)) = tagging.as_ref().and_then(|t| Some((t, t.id_of(fd.as_fd(), name, node?)?))) {
                b.listing.set_tags(i, tagging.tags.mask(FileKey { volume: tagging.volume, id }));
            }
            if flit_platform::descends(meta.attrs, name.to_bytes(), view) {
                stack.push(joined(&rel, name.to_bytes()));
            }
            n += 1;
            !n.is_multiple_of(BATCH) || keep_going()
        });
        if !b.batch_done() {
            return;
        }
    }
}

pub struct LinuxFs;

impl Fs for LinuxFs {
    fn read_dir(&self, dir: &FsPath, out: &mut ListingBuilder<'_>) -> Result<(), FsError> {
        let path = host(dir).ok_or(FsError { kind: FsErrorKind::Unavailable, code: 0 })?;
        let mut n = 0usize;
        let fd = open_dir(path).map_err(|e| fs_error(&e))?;
        let tagging = Tagging::of(out, fd.as_fd(), path);
        let hidden = hidden_list(fd.as_fd());
        let points = crate::mounts::read_remote_points();
        let children = crate::mounts::remote_children(path, &points);
        let launchers = out.wants_labels().then(|| (crate::desktop::data_dirs(), flit_core::i18n::lang().code(), std::env::var("LANG").unwrap_or_default()));
        dents(fd.as_fd(), |name, d_type| {
            if flit_platform::pending::is_stage_name(name.to_bytes()) {
                return true;
            }
            let (mut meta, accessed, node) = if children.contains(&name.to_bytes()) { (mount_meta(name.to_bytes()), 0, None) } else { entry_at(fd.as_fd(), name, d_type) };
            mark_listed_hidden(&mut meta, name.to_bytes(), &hidden);
            match tagging.as_ref().and_then(|t| t.id_of(fd.as_fd(), name, node?)) {
                Some(id) => out.push_id(name.to_bytes(), meta, id),
                None => out.push(name.to_bytes(), meta),
            }
            out.set_accessed(accessed);
            if let Some((data, lang, system)) = launchers.as_ref().filter(|_| name.to_bytes().ends_with(b".desktop") && meta.attrs & attr::DIR == 0) {
                if let Some(label) = crate::desktop::label(&path.join(OsStr::from_bytes(name.to_bytes())), data, lang, system) {
                    out.listing.set_label(out.listing.len() as u32 - 1, &label);
                    out.keys.relabel_last(label.as_bytes());
                }
            }
            n += 1;
            !n.is_multiple_of(BATCH) || out.batch_done()
        })
        .map_err(|e| fs_error(&e))?;
        out.batch_done();
        Ok(())
    }

    fn seek_penalty(&self, path: &FsPath) -> Option<bool> {
        use std::os::unix::fs::MetadataExt;
        let path = host(path)?;
        let dev = std::fs::metadata(path).ok()?.dev();
        let mut media = crate::walk::media(Path::new("/sys/dev/block"), (libc::major(dev), libc::minor(dev)));
        if media == flit_platform::walk::Media::Unknown {
            if let Some(mount) = crate::mounts::read().ok()?.iter().filter(|m| path.starts_with(m.path())).max_by_key(|m| m.point.len()) {
                if mount.source.starts_with(b"/dev/") {
                    if let Ok(meta) = std::fs::metadata(OsStr::from_bytes(&mount.source)) {
                        media = crate::walk::media(Path::new("/sys/dev/block"), (libc::major(meta.rdev()), libc::minor(meta.rdev())));
                    }
                }
            }
        }
        match media {
            flit_platform::walk::Media::Spinning => Some(true),
            flit_platform::walk::Media::Solid => Some(false),
            _ => None,
        }
    }

    fn hash(&self, file: &FsPath, kinds: &[flit_core::digest::HashKind], job: &flit_platform::Job) -> Result<Vec<String>, flit_platform::PlatformError> {
        let _idle = crate::io_priority::IdleIo::enter();
        flit_platform::hash_file(file, kinds, job)
    }

    fn operation_meta(&self, path: &FsPath) -> Option<Meta> {
        let name = cstring(host(path)?.as_os_str().as_bytes()).ok()?;
        node_at(CWD, &name, false).ok().map(|n| n.meta(path.file_name()))
    }

    fn read_background_dir(&self, dir: &FsPath, out: &mut ListingBuilder<'_>) -> Result<(), FsError> {
        let _idle = crate::io_priority::IdleIo::enter();
        self.read_dir(dir, out)
    }

    fn server_key(&self, path: &FsPath) -> Option<Vec<u8>> {
        crate::mounts::server_key(host(path)?, &crate::mounts::read().ok()?)
    }

    fn volume_key(&self, path: &FsPath) -> Vec<u8> {
        host(path).and_then(|path| crate::mounts::volume_key(path, &crate::mounts::read().ok()?)).unwrap_or_else(|| path.root_bytes().to_vec())
    }

    fn same_volume(&self, dir: &FsPath, child: &FsPath) -> bool {
        use std::os::unix::fs::MetadataExt;
        let dev = |p: &FsPath| host(p).and_then(|p| std::fs::metadata(p).ok()).map(|m| m.dev());
        dev(dir).is_some_and(|d| dev(child) == Some(d))
    }

    fn remote(&self, path: &FsPath) -> bool {
        let Some(path) = host(path) else { return false };
        crate::mounts::remote_path(path, &crate::mounts::read().unwrap_or_default())
    }

    fn read_deep(&self, root: &FsPath, out: &mut ListingBuilder<'_>, view: &ViewSpec, keep_going: &dyn Fn() -> bool) {
        if let Some(path) = host(root) {
            read_deep(path, out, view, &walls(&crate::mounts::read().unwrap_or_default()), DEEP_LIMIT, keep_going);
        }
    }

    fn dir_sizes(&self, dir: &FsPath, items: &[(u32, Vec<u8>)], keep_going: &(dyn Fn() -> bool + Sync), report: &(dyn Fn(u32, DirStats) + Sync)) {
        let Some(path) = host(dir) else { return };
        let items: Vec<(u32, PathBuf)> = items.iter().map(|(i, n)| (*i, PathBuf::from(OsStr::from_bytes(n)))).collect();
        dir_sizes(path, &items, keep_going, report);
    }

    fn volume_size(&self, path: &FsPath) -> u64 {
        host(path).and_then(crate::mounts::space).map_or(0, |s| s.0)
    }

    fn cluster_size(&self, path: &FsPath) -> u64 {
        host(path).and_then(crate::mounts::block_size).unwrap_or(0)
    }

    fn measure(&self, items: &[(FsPath, Option<u64>)], keep_going: &dyn Fn() -> bool, report: &mut dyn FnMut(&Totals)) -> Totals {
        measure(items, keep_going, report)
    }

    fn file_system(&self, path: &FsPath) -> Option<String> {
        let path = host(path)?;
        crate::mounts::read().ok()?.into_iter().filter(|m| path.starts_with(m.path())).max_by_key(|m| m.point.len()).map(|m| m.fstype)
    }
}

#[cfg(test)]
#[path = "../test/fs.rs"]
mod tests;

pub fn space_entries(dir: &FsPath, mut visit: impl FnMut(SpaceEntry<'_>) -> bool) -> io::Result<bool> {
    let path = host(dir).ok_or(io::ErrorKind::InvalidInput)?;
    let fd = open_dir_at(CWD, &cstring(path.as_os_str().as_bytes())?)?;
    let fd = fd.as_fd();
    let dev = node_at(fd, c".", false)?.dev;
    let mut complete = true;
    dents(fd, |name, ty| {
        if ty == libc::DT_LNK || flit_platform::pending::is_stage_name(name.to_bytes()) {
            return true;
        }
        let Ok(node) = node_at(fd, name, false) else {
            complete = false;
            return true;
        };
        if node.dev != dev || node.mounted_on(dev) || !(node.is_dir() || node.kind() == libc::S_IFREG) {
            return true;
        }
        visit(SpaceEntry { name: name.to_bytes(), directory: node.is_dir(), bytes: node.size, disk: node.allocated(), id: node.ino })
    })?;
    Ok(complete)
}
