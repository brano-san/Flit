use crate::fs::{cstring, device_numbers, host, names, node_at, open_at, open_dir, open_dir_at, Node};
use crate::mounts::Mount;
use crate::trash::Trash;
use flit_core::i18n::{Lang, S};
use flit_core::limits::{self, BadName};
use flit_core::path::PathKind;
use flit_core::provider::{Conflict, Failure, FileOp, Recover, Resolve, Stage, Template};
use flit_core::FsPath;
use flit_platform::transfer::{Children, Mode, Outcome as Res, Pairs};
use flit_platform::{Fs, Job, OpOutcome, PlatformError, CANCELLED};
use flit_proto::listing::check_name;
use rustix::fs::{self, AtFlags, Mode as FileMode, OFlags, SeekFrom, Timestamps, XattrFlags};
use rustix::io::Errno;
use rustix::process::{self, Gid, Uid};
use std::cell::{OnceCell, RefCell};
use std::ffi::{CStr, CString};
use std::io::{self, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, IntoRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::rc::Rc;
use std::time::Instant;

mod access;
mod writeback;

const CHUNK: usize = 8 << 20;
const BUFFER: usize = 1 << 20;
const HELD_PARENTS: usize = 32;
const NOT_LINUX: &str = "The operation names a path that is not a Linux path";

struct Pump<'a> {
    base: u64,
    kernel: bool,
    deferred: bool,
    buf: &'a mut Vec<u8>,
    ranges: Option<writeback::Ranges>,
}

#[derive(Default)]
struct Tally {
    entries: u64,
    bytes: u64,
}

struct Parent {
    dir: OwnedFd,
    id: OnceCell<(u64, u64)>,
    ancestors: OnceCell<Vec<(u64, u64)>>,
}

impl AsFd for Parent {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.dir.as_fd()
    }
}

impl Parent {
    fn new(dir: OwnedFd) -> Self {
        Self { dir, id: OnceCell::new(), ancestors: OnceCell::new() }
    }

    fn identity(&self) -> io::Result<(u64, u64)> {
        if let Some(&id) = self.id.get() {
            return Ok(id);
        }
        let node = node_at(self.as_fd(), c".", false)?;
        Ok(*self.id.get_or_init(|| (node.dev, node.ino)))
    }

    fn device(&self) -> io::Result<u64> {
        self.identity().map(|(dev, _)| dev)
    }

    fn within(&self, folder: &Node) -> bool {
        folder.ino != 0 && self.ancestors.get_or_init(|| ancestors(self.as_fd())).contains(&(folder.dev, folder.ino))
    }
}

fn ancestors(dir: BorrowedFd<'_>) -> Vec<(u64, u64)> {
    let mut found = Vec::new();
    let mut above: Option<OwnedFd> = None;
    loop {
        let at = above.as_ref().map_or(dir, |fd| fd.as_fd());
        let Ok(node) = node_at(at, c".", false) else { return found };
        if found.last() == Some(&(node.dev, node.ino)) {
            return found;
        }
        found.push((node.dev, node.ino));
        let Ok(up) = open_at(at, c"..", OFlags::PATH | OFlags::DIRECTORY, 0) else { return found };
        above = Some(up);
    }
}

enum Refusal {
    Failed(io::Error),
    SameItem,
    LeftAside(String),
}

impl From<io::Error> for Refusal {
    fn from(error: io::Error) -> Self {
        Self::Failed(error)
    }
}

type LastParent = Option<(FsPath, Rc<Parent>)>;

struct Top {
    dir: Rc<Parent>,
    name: CString,
    node: Node,
    parent_dev: u64,
}

struct Place {
    id: (u64, u64),
    held: Option<Rc<Parent>>,
}

impl Place {
    fn open(&self, item: &FsPath, last: &mut LastParent) -> io::Result<Rc<Parent>> {
        if let Some(dir) = &self.held {
            return Ok(dir.clone());
        }
        let dir = batch_parent(item, false, last)?;
        if dir.identity()? != self.id {
            *last = None;
            return Err(errno(libc::ENOENT));
        }
        Ok(dir)
    }
}

struct Item {
    place: Place,
    name: CString,
    node: Node,
}

impl Item {
    fn mount_point(&self) -> bool {
        self.node.mounted_on(self.place.id.0)
    }
}

fn errno(code: i32) -> io::Error {
    io::Error::from_raw_os_error(code)
}

fn unlink_at(dir: BorrowedFd<'_>, name: &CStr, folder: bool) -> io::Result<()> {
    Ok(fs::unlinkat(dir, name, if folder { AtFlags::REMOVEDIR } else { AtFlags::empty() })?)
}

fn close(file: OwnedFd) -> io::Result<()> {
    #[cfg(test)]
    if tests::REFUSED.get() == tests::Refused::Close {
        return Err(Errno::DQUOT.into());
    }
    if unsafe { libc::close(file.into_raw_fd()) } == 0 {
        return Ok(());
    }
    Err(io::Error::last_os_error())
}

fn no_exclusive_rename() -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, S::ErrorsOpsNoExclusiveRename.en())
}

fn lacks_exclusive_rename(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::Unsupported
}

fn rename_noreplace(sdir: BorrowedFd<'_>, sname: &CStr, ddir: BorrowedFd<'_>, dname: &CStr) -> rustix::io::Result<()> {
    #[cfg(test)]
    if let Some(error) = tests::REFUSED.get().rename_error(sname, dname) {
        return Err(error);
    }
    fs::renameat_with(sdir, sname, ddir, dname, fs::RenameFlags::NOREPLACE)
}

fn link_at(sdir: BorrowedFd<'_>, sname: &CStr, ddir: BorrowedFd<'_>, dname: &CStr) -> rustix::io::Result<()> {
    #[cfg(test)]
    if tests::REFUSED.get() == tests::Refused::RenameAndLink {
        return Err(Errno::PERM);
    }
    fs::linkat(sdir, sname, ddir, dname, AtFlags::empty())
}

pub(crate) fn rename_exact(sdir: BorrowedFd<'_>, sname: &CStr, ddir: BorrowedFd<'_>, dname: &CStr) -> io::Result<()> {
    match rename_noreplace(sdir, sname, ddir, dname) {
        Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => rename_by_link(sdir, sname, ddir, dname),
        result => Ok(result?),
    }
}

fn rename_by_link(sdir: BorrowedFd<'_>, sname: &CStr, ddir: BorrowedFd<'_>, dname: &CStr) -> io::Result<()> {
    let source = node_at(sdir, sname, false)?;
    if source.is_dir() {
        return Err(no_exclusive_rename());
    }
    match link_at(sdir, sname, ddir, dname) {
        Err(Errno::PERM | Errno::OPNOTSUPP | Errno::NOSYS | Errno::INVAL | Errno::MLINK) => return Err(no_exclusive_rename()),
        result => result?,
    }
    if !node_at(sdir, sname, false).is_ok_and(|now| (now.dev, now.ino) == (source.dev, source.ino)) {
        return Ok(());
    }
    match unlink_at(sdir, sname, false) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            let _ = unlink_at(ddir, dname, false);
            Err(e)
        }
        _ => Ok(()),
    }
}

pub(crate) fn rename_free(sdir: BorrowedFd<'_>, sname: &CStr, ddir: BorrowedFd<'_>, dname: &CStr) -> io::Result<()> {
    match rename_exact(sdir, sname, ddir, dname) {
        Err(e) if lacks_exclusive_rename(&e) => {}
        result => return result,
    }
    match node_at(ddir, dname, false) {
        Ok(_) => Err(errno(libc::EEXIST)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(fs::renameat(sdir, sname, ddir, dname)?),
        Err(e) => Err(e),
    }
}

fn sparse(st: &fs::Stat) -> bool {
    (st.st_blocks as u64).saturating_mul(512) < st.st_size as u64
}

fn times(node: &Node) -> Timestamps {
    let ts = |s: crate::fs::Stamp| fs::Timespec { tv_sec: s.sec, tv_nsec: s.nsec.into() };
    Timestamps { last_access: ts(node.atime), last_modification: ts(node.mtime) }
}

fn copied_xattr(name: &[u8], move_labels: bool) -> bool {
    !name.is_empty() && (move_labels || name != b"security.selinux")
}

fn xattr_names(fd: BorrowedFd<'_>) -> Vec<u8> {
    crate::fs::grown(65536, || fs::flistxattr_query(fd), |buf| fs::flistxattr(fd, buf)).unwrap_or_default()
}

fn xattr_value(fd: BorrowedFd<'_>, name: &CStr) -> Option<Vec<u8>> {
    crate::fs::file_xattr(fd, name, 65536).ok()
}

fn keep_xattrs(from: BorrowedFd<'_>, to: BorrowedFd<'_>, move_labels: bool) {
    let names = xattr_names(from);
    for name in names.split(|&b| b == 0).filter(|n| copied_xattr(n, move_labels)) {
        let Ok(name) = CString::new(name) else { continue };
        if let Some(value) = xattr_value(from, &name) {
            let _ = fs::fsetxattr(to, &name, &value, XattrFlags::empty());
        }
    }
}

fn owner(uid: u32) -> Option<Uid> {
    (uid != u32::MAX).then(|| Uid::from_raw(uid))
}

fn group(gid: u32) -> Option<Gid> {
    (gid != u32::MAX).then(|| Gid::from_raw(gid))
}

fn keep_meta(from: BorrowedFd<'_>, fd: BorrowedFd<'_>, node: &Node, mode: Mode) {
    let owned = fs::fchown(fd, owner(node.uid), group(node.gid)).is_ok();
    keep_xattrs(from, fd, mode != Mode::Copy);
    let mode = if owned { node.mode & 0o7777 } else { node.mode & 0o1777 };
    let _ = fs::fchmod(fd, FileMode::from_raw_mode(mode));
    let _ = fs::futimens(fd, &times(node));
}

fn keep_link_meta(dir: BorrowedFd<'_>, name: &CStr, node: &Node) {
    let _ = fs::chownat(dir, name, owner(node.uid), group(node.gid), AtFlags::SYMLINK_NOFOLLOW);
    let _ = fs::utimensat(dir, name, &times(node), AtFlags::SYMLINK_NOFOLLOW);
}

fn read_link(dir: BorrowedFd<'_>, name: &CStr, hint: u64) -> io::Result<CString> {
    Ok(fs::readlinkat(dir, name, Vec::with_capacity((hint as usize).max(255) + 1))?)
}

fn sees_stage(dir: BorrowedFd<'_>, name: &CStr) -> bool {
    #[cfg(test)]
    if matches!(tests::REFUSED.get(), tests::Refused::Probe | tests::Refused::ProbeAndSource | tests::Refused::ProbeAndIdentity) {
        return false;
    }
    node_at(dir, name, false).is_ok()
}

fn source_remains(dir: BorrowedFd<'_>, name: &CStr, node: &Node) -> bool {
    #[cfg(test)]
    if tests::REFUSED.get() == tests::Refused::ProbeAndSource {
        return true;
    }
    match node.kind() {
        libc::S_IFREG => open_at(dir, name, OFlags::RDONLY | OFlags::NONBLOCK, 0).is_ok(),
        _ => node_at(dir, name, false).is_ok(),
    }
}

fn is_object(dir: BorrowedFd<'_>, name: &CStr, object: &Node) -> bool {
    #[cfg(test)]
    if tests::REFUSED.get() == tests::Refused::ProbeAndIdentity {
        return false;
    }
    node_at(dir, name, false).is_ok_and(|now| (now.dev, now.ino) == (object.dev, object.ino))
}

fn same_folder(source: BorrowedFd<'_>, target: &Parent, mode: Mode) -> bool {
    let (Ok(from), Ok(to)) = (node_at(source, c".", false), target.identity()) else { return true };
    if from.ino != 0 && from.dev == to.0 {
        return from.ino == to.1;
    }
    mode == Mode::Across
        && reserve_stage(target.as_fd()).is_ok_and(|(name, _)| {
            let shared = sees_stage(source, &name);
            let _ = unlink_at(target.as_fd(), &name, true);
            shared
        })
}

fn exists_at(dir: BorrowedFd<'_>, name: &[u8]) -> bool {
    match cstring(name) {
        Ok(c) => node_at(dir, &c, false).is_ok(),
        Err(_) => true,
    }
}

fn numbered(dir: BorrowedFd<'_>, name: &[u8], folder: bool, suffix: &[u8], plain: bool) -> Vec<u8> {
    let ext = if folder { 0 } else { flit_core::name::ext_len(name) };
    let (stem, ext) = if ext == 0 || ext + 1 >= name.len() { (name, &b""[..]) } else { name.split_at(name.len() - ext - 1) };
    (1u32..)
        .filter(|&k| k > 1 || plain)
        .map(|k| {
            let mut n = [stem, suffix].concat();
            if k > 1 {
                n.extend_from_slice(format!(" ({k})").as_bytes());
            }
            n.extend_from_slice(ext);
            n
        })
        .find(|n| !exists_at(dir, n))
        .unwrap_or_default()
}

fn sibling(path: &FsPath, name: &[u8]) -> FsPath {
    path.parent().unwrap_or_else(|| path.clone()).join(name)
}

fn inside(path: &FsPath, folder: &FsPath) -> bool {
    let (p, f) = (path.as_bytes(), folder.as_bytes());
    p.len() > f.len() && p.starts_with(f) && (folder.is_root() || p[f.len()] == b'/')
}

fn fs_path(p: &Path) -> Option<FsPath> {
    FsPath::parse_exact(p.as_os_str().as_bytes()).filter(|p| p.kind() == PathKind::Unix)
}

pub fn undo_fs() -> flit_platform::replay::FileSystem {
    flit_platform::replay::FileSystem { stamp: undo_stamp, children: undo_children, mounted: |path, _| is_mount_point(path) }
}

fn is_mount_point(path: &FsPath) -> io::Result<bool> {
    top(path).map(|item| item.node.mounted_on(item.parent_dev))
}

fn undo_stamp(path: &FsPath) -> io::Result<(flit_core::undo::Stamp, bool)> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(host(path).ok_or_else(|| errno(libc::EINVAL))?)?;
    if meta.ino() == 0 {
        return Err(io::Error::from(io::ErrorKind::Unsupported));
    }
    let stamp = flit_core::undo::Stamp {
        size: meta.size(),
        modified: i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec()),
        device: meta.dev(),
        file: meta.ino(),
        access: Some(flit_core::provider::Access { mode: meta.mode(), uid: meta.uid(), gid: meta.gid() }),
    };
    Ok((stamp, meta.is_dir()))
}

fn undo_children(dir: &FsPath) -> io::Result<Vec<FsPath>> {
    std::fs::read_dir(host(dir).ok_or_else(|| errno(libc::EINVAL))?)?.map(|e| Ok(dir.join(e?.file_name().as_bytes()))).collect()
}

fn reserve_stage(dir: BorrowedFd<'_>) -> io::Result<(CString, OwnedFd)> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = CString::new(format!(".flit-stage-{}-{id}.flit-partial", std::process::id())).map_err(|_| errno(libc::EINVAL))?;
        match fs::mkdirat(dir, &name, FileMode::RWXU).map_err(io::Error::from) {
            Ok(()) => return open_dir_at(dir, &name).map(|fd| (name, fd)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
}

fn on_windows_volume(path: &FsPath) -> bool {
    crate::fs::LinuxFs.file_system(path).is_some_and(|fs| matches!(fs.as_str(), "ntfs" | "ntfs3" | "fuseblk"))
}

fn in_use(path: &FsPath, e: &io::Error) -> Option<String> {
    let busy = matches!(e.raw_os_error(), Some(libc::EBUSY | libc::ETXTBSY));
    busy.then(|| host(path)).flatten().and_then(|h| flit_core::fmt::in_use(&flit_core::fmt::io_reason(e), &crate::busy::holders(h)))
}

fn reason(path: &FsPath, e: &io::Error) -> String {
    match e.raw_os_error() {
        Some(libc::EROFS) if on_windows_volume(path) => S::ErrorsOpsExtraReadOnlyWindows.en().to_owned(),
        Some(libc::EROFS) => S::ErrorsOpsExtraReadOnly.en().to_owned(),
        _ => in_use(path, e).unwrap_or_else(|| flit_core::fmt::io_reason(e)),
    }
}

fn failed_at(path: &FsPath, e: &io::Error) -> String {
    match e.raw_os_error() {
        Some(libc::EROFS) if on_windows_volume(path) => flit_core::tr_en!(S::ErrorsOpsExtraReadOnlyWindowsAt, path = path.display()),
        Some(libc::EROFS) => flit_core::tr_en!(S::ErrorsOpsExtraReadOnlyAt, path = path.display()),
        _ => format!("{}: {}", path.display(), in_use(path, e).unwrap_or_else(|| flit_core::fmt::io_reason(e))),
    }
}

fn rename_through_temporary(dir: BorrowedFd<'_>, from: &CStr, to: &CStr) -> io::Result<()> {
    let tmp = cstring(&numbered(dir, &[from.to_bytes(), b".flit-rename"].concat(), true, b"", true))?;
    rename_free(dir, from, dir, &tmp)?;
    rename_free(dir, &tmp, dir, to).inspect_err(|_| {
        let _ = rename_free(dir, &tmp, dir, from);
    })
}

fn free_space(fd: BorrowedFd<'_>) -> Option<u64> {
    fs::fstatvfs(fd).ok().map(|st| st.f_bavail * st.f_frsize)
}

fn top(p: &FsPath) -> io::Result<Top> {
    batch_top(p, &mut None)
}

fn batch_top(p: &FsPath, last: &mut LastParent) -> io::Result<Top> {
    let dir = batch_parent(p, false, last)?;
    let name = cstring(p.file_name())?;
    let node = node_at(dir.as_fd(), &name, false)?;
    let parent_dev = dir.device()?;
    Ok(Top { dir, name, node, parent_dev })
}

fn file_system(mounts: &[Mount], dev: u64) -> Option<String> {
    mounts.iter().rev().find(|m| m.dev == device_numbers(dev)).map(|m| m.fstype.clone())
}

fn deletable_instead(item: &FsPath, e: &io::Error) -> bool {
    !matches!(e.raw_os_error(), Some(libc::ENOENT | libc::EINVAL | libc::EROFS)) && is_mount_point(item).is_ok_and(|mounted| !mounted)
}

fn open_parent(to: &FsPath, create: bool) -> io::Result<Rc<Parent>> {
    batch_parent(to, create, &mut None)
}

fn batch_parent(to: &FsPath, create: bool, last: &mut LastParent) -> io::Result<Rc<Parent>> {
    let parent = to.parent().filter(|_| !to.is_root() && to.kind() == PathKind::Unix).ok_or_else(|| errno(libc::EINVAL))?;
    if let Some((path, dir)) = last {
        if *path == parent {
            return Ok(dir.clone());
        }
    }
    *last = None;
    let dir = host(&parent).ok_or_else(|| errno(libc::EINVAL))?;
    let dir = match open_dir(dir) {
        Err(e) if create && e.raw_os_error() == Some(libc::ENOENT) => {
            std::fs::create_dir_all(dir)?;
            open_dir(dir)
        }
        r => r,
    }?;
    let opened = Rc::new(Parent::new(dir));
    *last = Some((parent, opened.clone()));
    Ok(opened)
}

struct Engine<'a> {
    bin: bool,
    job: &'a Job,
    done: Pairs,
    failed: usize,
    first: Option<String>,
    first_kind: flit_platform::PlatformErrorKind,
    fatal: bool,
    denied: bool,
    untrashable: Vec<FsPath>,
    dest_fs: Option<(u64, Option<String>)>,
    volumes: RefCell<writeback::Volumes>,
    copy_buffer: RefCell<Vec<u8>>,
    lang: Lang,
    free: fn(BorrowedFd<'_>) -> Option<u64>,
    trash: Option<&'a Trash>,
    held: Vec<Rc<Parent>>,
}

impl<'a> Engine<'a> {
    fn new(job: &'a Job) -> Self {
        Self {
            bin: false,
            job,
            done: Vec::new(),
            failed: 0,
            first: None,
            first_kind: Default::default(),
            fatal: false,
            denied: false,
            untrashable: Vec::new(),
            dest_fs: None,
            volumes: RefCell::default(),
            copy_buffer: RefCell::default(),
            lang: flit_core::i18n::lang(),
            free: free_space,
            trash: None,
            held: Vec::new(),
        }
    }

    fn stopped(&self) -> bool {
        self.fatal || self.job.cancelled()
    }

    fn note(&mut self, msg: String) {
        self.failed += 1;
        self.first.get_or_insert(msg);
    }

    fn note_io(&mut self, path: &FsPath, e: &io::Error) {
        if self.first.is_none() {
            self.first_kind = if e.raw_os_error() == Some(libc::ECANCELED) { flit_platform::PlatformErrorKind::Cancelled } else { PlatformError::from_io(e, "").kind };
        }
        self.note(failed_at(path, e));
    }

    fn fail(&mut self, path: &FsPath, e: &io::Error) {
        match e.raw_os_error() {
            Some(libc::ENOSPC | libc::EDQUOT) => self.fatal = true,
            Some(libc::EACCES | libc::EPERM) => self.denied = true,
            _ => {}
        }
        self.note_io(path, e);
    }

    fn trouble(&mut self, path: &FsPath, e: &io::Error) -> bool {
        if self.job.cancelled() {
            return false;
        }
        if !self.job.asks_failures() {
            self.fail(path, e);
            return false;
        }
        let fatal = matches!(e.raw_os_error(), Some(libc::ENOSPC | libc::EDQUOT));
        match self.job.fail(Failure { path: path.clone(), error: reason(path, e).into(), fatal }) {
            Some(Recover::Retry) => true,
            Some(Recover::Skip) => {
                self.fatal |= fatal;
                self.note_io(path, e);
                false
            }
            None => false,
        }
    }

    fn error(&self) -> Option<PlatformError> {
        if self.job.cancelled() && self.first.is_none() {
            return Some(PlatformError::cancelled(libc::ECANCELED as i64, CANCELLED));
        }
        let first = self.first.clone()?;
        let code = if self.denied { libc::EACCES as i64 } else { -1 };
        Some(PlatformError::new(code, if self.failed > 1 { format!("{} items failed. {first}", self.failed) } else { first }).with_kind(self.first_kind))
    }

    fn preparing(&self) {
        self.job.update(|p| p.stage = Stage::Preparing);
    }

    fn running(&self, total: Tally) {
        self.job.update(|p| {
            p.stage = Stage::Running;
            p.total_items = total.entries;
            p.total_bytes = total.bytes;
        });
    }

    fn counted(&self, node: &Node) {
        self.job.update(|p| {
            p.items += 1;
            p.bytes += if node.kind() == libc::S_IFREG { node.size } else { 0 };
        });
    }

    fn place(&mut self, dir: &Rc<Parent>) -> io::Result<Place> {
        let id = dir.identity()?;
        if self.held.len() < HELD_PARENTS && !self.held.last().is_some_and(|last| Rc::ptr_eq(last, dir)) {
            self.held.push(dir.clone());
        }
        Ok(Place { id, held: self.held.last().filter(|last| Rc::ptr_eq(last, dir)).cloned() })
    }

    fn reopen(&mut self, item: &FsPath, place: &Place, last: &mut LastParent) -> io::Result<Rc<Parent>> {
        loop {
            match place.open(item, last) {
                Err(e) if self.trouble(item, &e) => {}
                result => return result,
            }
        }
    }

    fn saved_file(&self, original: &FsPath, saved: &FsPath, error: &io::Error) -> String {
        flit_core::i18n::fill(S::ErrorsOpsSavedFile.in_lang(self.lang), &[("original", &original.display()), ("saved", &saved.display()), ("error", &reason(saved, error))])
    }

    fn enters_itself(&mut self, src: &FsPath, node: &Node, parent: &Parent) -> bool {
        let nested = node.is_dir() && parent.within(node);
        if nested {
            self.note(format!("{}: the destination folder is inside the source folder", src.display()));
        }
        nested
    }

    fn tops<'b>(&mut self, items: impl IntoIterator<Item = &'b FsPath>) -> Vec<Option<Item>> {
        let mut last = None;
        items
            .into_iter()
            .map(|p| loop {
                match batch_top(p, &mut last).and_then(|t| Ok(Item { place: self.place(&t.dir)?, name: t.name, node: t.node })) {
                    Ok(t) => break Some(t),
                    Err(e) if e.raw_os_error() == Some(libc::ENOENT) => {
                        self.note(format!("{}: the item no longer exists", p.display()));
                        break None;
                    }
                    Err(e) => {
                        last = None;
                        if !self.trouble(p, &e) {
                            break None;
                        }
                    }
                }
            })
            .collect()
    }

    fn tally(&self, dir: BorrowedFd<'_>, name: &CStr, node: &Node, mounts: bool, t: &mut Tally) {
        t.entries += 1;
        if node.kind() == libc::S_IFREG {
            t.bytes += node.size;
        }
        if !node.is_dir() {
            return;
        }
        let Ok(fd) = open_dir_at(dir, name) else { return };
        for n in names(fd.as_fd()).unwrap_or_default() {
            if self.job.cancelled() {
                return;
            }
            match node_at(fd.as_fd(), &n, false) {
                Ok(child) if child.is_dir() && !mounts && child.mounted_on(node.dev) => t.entries += 1,
                Ok(child) => self.tally(fd.as_fd(), &n, &child, mounts, t),
                Err(_) => {}
            }
        }
    }

    fn tally_items(&self, items: &[FsPath], tops: &[Option<Item>], mounts: bool, total: &mut Tally) {
        let mut last = None;
        for (item, t) in items.iter().zip(tops) {
            let Some(t) = t else { continue };
            if let Ok(dir) = t.place.open(item, &mut last) {
                self.tally(dir.as_fd(), &t.name, &t.node, mounts, total);
            }
        }
    }

    fn room(&mut self, fd: BorrowedFd<'_>, dest: &FsPath, need: u64) -> bool {
        let free = match self.job.room(dest, need, || (self.free)(fd)) {
            Ok(()) => return true,
            Err(None) => return false,
            Err(Some(free)) => free,
        };
        let (mut needed, mut available) = (String::new(), String::new());
        flit_core::fmt::size(&mut needed, need);
        flit_core::fmt::size(&mut available, free);
        self.note(flit_core::tr_en!(S::ErrorsEngineNoRoom, folder = dest.display(), need = needed, free = available));
        false
    }

    fn dest_fs(&mut self, dir: &Parent) -> Option<&str> {
        let Ok(dev) = dir.device() else {
            self.dest_fs = None;
            return None;
        };
        if self.dest_fs.as_ref().is_none_or(|(known, _)| *known != dev) {
            self.dest_fs = Some((dev, self.volumes.get_mut().file_system(dev)));
        }
        self.dest_fs.as_ref()?.1.as_deref()
    }

    fn bad_name_at(&mut self, dir: &Parent, name: &[u8]) -> Option<BadName> {
        let fs = self.dest_fs(dir)?;
        limits::windows_names(fs).then(|| limits::bad_name(name)).flatten()
    }

    fn fits(&mut self, ddir: &Parent, src: &FsPath, dst: &mut FsPath, node: &Node) -> bool {
        let Some(fs) = self.dest_fs(ddir) else { return true };
        if limits::windows_names(fs) && limits::bad_name(dst.file_name()).is_some() {
            *dst = sibling(dst, &limits::fat_safe(dst.file_name()));
            if let Some(bad) = limits::bad_name(dst.file_name()) {
                self.note(limits::bad_name_error(dst, bad));
                self.skip(node);
                return false;
            }
        }
        let Some(limit) = limits::max_file_size(fs).filter(|&l| node.kind() == libc::S_IFREG && limits::exceeds(node.size, Some(l))) else { return true };
        let unasked = self.job.ctl().policy().is_some();
        if self.job.resolve(limits::over_limit(src, dst, node.size, limit)).is_some() {
            self.skip(node);
        }
        if unasked {
            let mut most = String::new();
            flit_core::fmt::size(&mut most, limit);
            self.note(flit_core::tr_en!(S::ErrorsOpsExtraOverLimit, path = src.display(), limit = most));
        }
        false
    }

    fn ask(&self, src: &FsPath, node: &Node, dst: &FsPath, existing: Option<Node>) -> Option<Resolve> {
        let to = existing.map(|n| n.meta(dst.file_name())).unwrap_or_default();
        let choice = self.job.resolve(Conflict { source: src.clone(), target: dst.clone(), from: node.meta(src.file_name()), to })?;
        let same_kind = existing.is_some_and(|e| e.is_dir() == node.is_dir());
        Some(if choice == Resolve::Replace && !same_kind { Resolve::KeepBoth } else { choice })
    }

    fn skip(&self, node: &Node) {
        self.counted(node);
    }

    fn copy_data(&self, from: BorrowedFd<'_>, to: BorrowedFd<'_>, sparse: bool, mode: writeback::CopyMode) -> io::Result<Option<usize>> {
        let ranges = match mode {
            writeback::CopyMode::Windowed(window) => Some(writeback::Ranges::new(window)),
            _ => None,
        };
        let mut buffer = self.copy_buffer.borrow_mut();
        let mut pump = Pump { base: self.job.progress().bytes, kernel: true, deferred: mode == writeback::CopyMode::Deferred, buf: &mut buffer, ranges };
        self.copy_extents(from, to, sparse, &mut pump)?;
        if let Some(ref mut ranges) = pump.ranges {
            if let Some(end) = ranges.wait(|flush, offset, bytes| writeback::range(to, flush, offset, bytes), Instant::now)? {
                self.job.update(|progress| progress.bytes = pump.base + end);
            }
        }
        Ok(pump.ranges.and_then(|ranges| ranges.size()))
    }

    fn copy_extents(&self, from: BorrowedFd<'_>, to: BorrowedFd<'_>, sparse: bool, pump: &mut Pump<'_>) -> io::Result<()> {
        if !sparse {
            return self.pump(from, to, 0, u64::MAX, pump).map(drop);
        }
        let mut at = 0;
        loop {
            let start = match fs::seek(from, SeekFrom::Data(at)) {
                Ok(s) => s,
                Err(Errno::NXIO) => break,
                Err(Errno::INVAL | Errno::OPNOTSUPP) if at == 0 => return self.pump(from, to, 0, u64::MAX, pump).map(drop),
                Err(e) => return Err(e.into()),
            };
            let end = fs::seek(from, SeekFrom::Hole(start))?;
            fs::seek(from, SeekFrom::Start(start))?;
            fs::seek(to, SeekFrom::Start(start))?;
            let copied = self.pump(from, to, start, end - start, pump)?;
            if copied < end - start {
                break;
            }
            at = end;
        }
        let size = fs::seek(from, SeekFrom::End(0))?;
        Ok(fs::ftruncate(to, size)?)
    }

    fn pump(&self, from: BorrowedFd<'_>, to: BorrowedFd<'_>, offset: u64, limit: u64, p: &mut Pump<'_>) -> io::Result<u64> {
        let mut done = 0u64;
        loop {
            self.job.ctl().wait_while_paused();
            if self.job.cancelled() {
                return Err(errno(libc::ECANCELED));
            }
            let room = p.ranges.as_ref().map_or(CHUNK, |ranges| ranges.room().min(CHUNK));
            let want = self.job.copy_chunk_size((limit - done).min(room as u64) as usize);
            if want == 0 {
                break;
            }
            let n = if p.kernel {
                match fs::copy_file_range(from, None, to, None, want) {
                    Ok(0) | Err(Errno::XDEV | Errno::NOSYS | Errno::INVAL | Errno::OPNOTSUPP | Errno::PERM | Errno::BADF) if done == 0 => {
                        p.kernel = false;
                        continue;
                    }
                    Ok(n) => n,
                    Err(error) => return Err(error.into()),
                }
            } else {
                let len = BUFFER.min(want);
                if p.buf.len() < len {
                    p.buf.resize(len, 0);
                }
                let r = match rustix::io::read(from, &mut p.buf[..len]) {
                    Err(Errno::INTR) => continue,
                    result => result?,
                };
                let mut rest = &p.buf[..r];
                while !rest.is_empty() {
                    let w = rustix::io::retry_on_intr(|| rustix::io::write(to, rest))?;
                    rest = &rest[w..];
                }
                r
            };
            if n == 0 {
                break;
            }
            if !self.job.pace_copy(n as u64) {
                return Err(errno(libc::ECANCELED));
            }
            let start = offset + done;
            done += n as u64;
            if let Some(ranges) = p.ranges.as_mut().filter(|ranges| ranges.size().is_some()) {
                ranges.add(start, n);
                if ranges.room() == 0 {
                    self.submit_window(to, p)?;
                }
            } else if !p.deferred {
                self.job.update(|progress| progress.bytes = p.base + offset + done);
            }
        }
        self.submit_window(to, p)?;
        Ok(done)
    }

    fn submit_window(&self, fd: BorrowedFd<'_>, pump: &mut Pump<'_>) -> io::Result<()> {
        if let Some(ranges) = &mut pump.ranges {
            if let Some(end) = ranges.submit(|flush, offset, bytes| writeback::range(fd, flush, offset, bytes), Instant::now)? {
                self.job.update(|progress| progress.bytes = pump.base + end);
            }
        }
        Ok(())
    }

    fn replace_file(&self, source: (BorrowedFd<'_>, &CStr), target: (BorrowedFd<'_>, &CStr, &FsPath), node: &Node, mode: Mode) -> Result<(), Refusal> {
        let (sdir, sname) = source;
        let (ddir, dname, dst) = target;
        let (name, stage) = reserve_stage(ddir)?;
        let pending = pending_state().and_then(|state| {
            let path = sibling(dst, name.to_bytes());
            let (stamp, _) = undo_stamp(&path).ok()?;
            flit_platform::pending::partial(&state, &path, stamp).ok()
        });
        let dir = stage.as_fd();
        let new = c"new";
        let state = pending_state();
        let result = (|| -> Result<(), Refusal> {
            if sname == dname && sees_stage(sdir, &name) {
                return Err(Refusal::SameItem);
            }
            if mode != Mode::Move {
                self.create(sdir, sname, node, dir, new, mode, dst)?;
            }
            if self.job.cancelled() {
                return Err(errno(libc::ECANCELED).into());
            }
            let recycled = self.trash.and_then(|trash| {
                let path = host(dst)?;
                let moved = match trash.trash_checked(path) {
                    Err(e) if lacks_exclusive_rename(&e) => trash.trash(path),
                    result => result,
                };
                Some((trash, fs_path(&moved.ok()?)?))
            });
            let displaced = if recycled.is_none() {
                let state = state.as_deref().ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
                let (stamp, _) = undo_stamp(dst)?;
                match flit_platform::pending::stage_delete(state, dst, stamp, false, |_, to| rename_exact(ddir, dname, ddir, &cstring(to.file_name())?)) {
                    Ok((path, record)) => Some((cstring(path.file_name())?, record)),
                    Err(e) if lacks_exclusive_rename(&e) => None,
                    Err(e) => return Err(e.into()),
                }
            } else {
                None
            };
            let overwrite = recycled.is_none() && displaced.is_none();
            let left_aside = |saved: &FsPath, cause: &io::Error| {
                self.job.replaced(dst.clone(), recycled.as_ref().map(|(_, backup)| backup.clone()));
                Refusal::LeftAside(self.saved_file(dst, saved, cause))
            };
            let restore = |displaced: Option<(CString, flit_platform::pending::Record)>, new_is_away: bool, cause: Refusal| {
                let vanished = errno(libc::ENOENT);
                let (saved, restored) = if let Some((trash, backup)) = &recycled {
                    let restored = new_is_away
                        && host(backup).ok_or_else(|| errno(libc::EINVAL)).and_then(|p| trash.entry(p)).is_ok_and(|(info, _)| {
                            let restored = top(backup).and_then(|from| rename_free(from.dir.as_fd(), &from.name, ddir, dname)).is_ok();
                            if restored {
                                let _ = std::fs::remove_file(info);
                            }
                            restored
                        });
                    (backup.clone(), restored)
                } else if let Some((old, record)) = displaced {
                    let restored = new_is_away && rename_exact(ddir, &old, ddir, dname).is_ok();
                    if restored {
                        record.finish();
                    }
                    (sibling(dst, old.to_bytes()), restored)
                } else {
                    return cause;
                };
                match &cause {
                    _ if restored => cause,
                    Refusal::Failed(error) => left_aside(&saved, error),
                    _ => left_aside(&saved, &vanished),
                }
            };
            if mode == Mode::Across && !overwrite && !source_remains(sdir, sname, node) {
                return Err(restore(displaced, true, Refusal::SameItem));
            }
            let (from, file) = if mode == Mode::Move { (sdir, sname) } else { (dir, new) };
            let placed_node = (mode == Mode::Across).then(|| node_at(from, file, false).ok()).flatten();
            let placed = if overwrite { fs::renameat(from, file, ddir, dname).map_err(io::Error::from) } else { rename_free(from, file, ddir, dname) };
            if let Err(error) = placed {
                return Err(restore(displaced, true, error.into()));
            }
            if mode == Mode::Across {
                let source_is_new = placed_node.is_some_and(|new| is_object(sdir, sname, &new));
                let removed = if source_is_new { Err(Refusal::SameItem) } else { unlink_at(sdir, sname, false).map_err(Refusal::from) };
                if let Err(refusal) = removed {
                    let ours = !overwrite && placed_node.is_some_and(|n| node_at(ddir, dname, false).is_ok_and(|now| (now.dev, now.ino) == (n.dev, n.ino)));
                    let new_is_away = ours && rename_free(ddir, dname, dir, new).is_ok();
                    return Err(restore(displaced, new_is_away, refusal));
                }
            }
            if mode == Mode::Move {
                self.job.update(|p| p.items += 1);
            }
            if let Some((old, record)) = displaced {
                if unlink_at(ddir, &old, false).is_ok() {
                    record.finish();
                }
            }
            self.job.replaced(dst.clone(), recycled.map(|(_, path)| path));
            Ok(())
        })();
        if result.is_err() {
            let _ = unlink_at(dir, new, false);
        }
        if let (Ok(()), Some(pending)) = (unlink_at(ddir, &name, true), pending) {
            pending.finish();
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn copy_file(&self, sdir: BorrowedFd<'_>, sname: &CStr, node: &Node, ddir: BorrowedFd<'_>, dname: &CStr, mode: Mode, dest: &FsPath) -> io::Result<()> {
        let src = open_at(sdir, sname, OFlags::RDONLY | OFlags::NONBLOCK, 0)?;
        let st = fs::fstat(&src)?;
        if st.st_mode & libc::S_IFMT != libc::S_IFREG || st.st_ino != node.ino {
            return Err(io::Error::other("the file changed while it was being copied"));
        }
        let base = self.job.progress().bytes;
        let deferred = {
            let dst = open_at(ddir, dname, OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL, 0o600)?;
            let r = (|| -> io::Result<Option<u64>> {
                let dev = self.dest_fs.as_ref().map(|(dev, _)| *dev);
                let writeback = if let Some(dev) = dev { self.volumes.borrow_mut().open(dev, ddir, dest, st.st_size as u64)? } else { writeback::CopyMode::Buffered };
                let next = self.copy_data(src.as_fd(), dst.as_fd(), sparse(&st), writeback)?;
                if let Some(dev) = dev.filter(|_| matches!(writeback, writeback::CopyMode::Windowed(_))) {
                    self.volumes.borrow_mut().adjust(dev, next);
                }
                Ok(dev.filter(|_| writeback == writeback::CopyMode::Deferred))
            })();
            let r = r.and_then(|deferred| {
                keep_meta(src.as_fd(), dst.as_fd(), node, mode);
                close(dst).map(|()| deferred)
            });
            if r.is_err() {
                let _ = unlink_at(ddir, dname, false);
            }
            r?
        };
        if let Some(dev) = deferred {
            self.volumes.borrow_mut().defer(dev, node.size);
        }
        self.job.update(|p| {
            if deferred.is_none() {
                p.bytes = base + node.size;
            }
            p.items += 1;
        });
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn create(&self, sdir: BorrowedFd<'_>, sname: &CStr, node: &Node, ddir: BorrowedFd<'_>, dname: &CStr, mode: Mode, dest: &FsPath) -> io::Result<()> {
        if let Some((dev, _)) = self.dest_fs.as_ref().filter(|_| node.kind() != libc::S_IFREG) {
            self.volumes.borrow_mut().open(*dev, ddir, dest, 0)?;
        }
        match node.kind() {
            libc::S_IFDIR => fs::mkdirat(ddir, dname, FileMode::RWXU).map_err(Into::into),
            libc::S_IFREG => self.copy_file(sdir, sname, node, ddir, dname, mode, dest),
            libc::S_IFLNK => {
                let target = read_link(sdir, sname, node.size)?;
                fs::symlinkat(&target, ddir, dname)?;
                keep_link_meta(ddir, dname, node);
                self.job.update(|p| p.items += 1);
                Ok(())
            }
            libc::S_IFIFO => {
                fs::mkfifoat(ddir, dname, FileMode::from_raw_mode(node.mode & 0o777))?;
                keep_link_meta(ddir, dname, node);
                self.job.update(|p| p.items += 1);
                Ok(())
            }
            _ => Err(io::Error::other("devices and sockets are not copied")),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn transfer(&mut self, sdir: BorrowedFd<'_>, sname: &CStr, src: &FsPath, parent: &Parent, mut dst: FsPath, node: &Node, mode: Mode) -> Res {
        if self.stopped() || src == &dst {
            return Res::Nothing;
        }
        if node.is_dir() && inside(&dst, src) {
            self.note(format!("{}: the destination folder is inside the source folder", src.display()));
            return Res::Nothing;
        }
        if mode != Mode::Move && !self.fits(parent, src, &mut dst, node) {
            return Res::Nothing;
        }
        let ddir = parent.as_fd();
        let group = self.job.has_companions(src);
        let mut replace = false;
        let dname = loop {
            let dname = match cstring(dst.file_name()) {
                Ok(n) => n,
                Err(e) => {
                    self.fail(&dst, &e);
                    return Res::Nothing;
                }
            };
            let occupied = group && !replace && node_at(ddir, &dname, false).is_ok();
            if !occupied && group {
                if let Some(error) = self.job.companion_collision(src, &dst) {
                    self.note(error);
                    return Res::Nothing;
                }
            }
            if replace {
                match self.replace_file((sdir, sname), (ddir, &dname, &dst), node, mode) {
                    Ok(()) => return Res::Whole(dst),
                    Err(Refusal::Failed(e)) if mode == Mode::Move && e.raw_os_error() == Some(libc::EXDEV) => return self.transfer(sdir, sname, src, parent, dst, node, Mode::Across),
                    Err(Refusal::Failed(e)) if self.trouble(src, &e) => continue,
                    Err(Refusal::SameItem) => {
                        self.note(flit_core::tr_en!(S::ErrorsEngineSameItem, path = src.display()));
                        return Res::Nothing;
                    }
                    Err(Refusal::LeftAside(message)) => {
                        self.first = Some(message);
                        self.failed += 1;
                        self.fatal = true;
                        return Res::Nothing;
                    }
                    Err(_) => return Res::Nothing,
                }
            }
            let tried = if occupied {
                Err(errno(libc::EEXIST))
            } else {
                let _group = self.job.defer_companion_cancellation(src);
                match mode {
                    Mode::Move if self.job.ctl().replay().is_some() => rename_exact(sdir, sname, ddir, &dname),
                    Mode::Move => rename_free(sdir, sname, ddir, &dname),
                    _ => self.create(sdir, sname, node, ddir, &dname, mode, &dst),
                }
            };
            let Err(e) = tried else { break dname };
            if self.job.cancelled() {
                return Res::Nothing;
            }
            let blamed = if mode != Mode::Move && e.raw_os_error() == Some(libc::EROFS) { &dst } else { src };
            match e.raw_os_error() {
                Some(libc::EXDEV) if mode == Mode::Move => return self.transfer(sdir, sname, src, parent, dst, node, Mode::Across),
                Some(libc::EEXIST) => {}
                _ if self.trouble(blamed, &e) => continue,
                _ => return Res::Nothing,
            }
            let existing = node_at(ddir, &dname, false).ok();
            match self.ask(src, node, &dst, existing) {
                Some(Resolve::KeepBoth) => dst = sibling(&dst, &numbered(ddir, dst.file_name(), node.is_dir(), b"", false)),
                Some(Resolve::Replace) if node.is_dir() => return self.merge(sdir, sname, src, ddir, &dname, &dst, node, mode),
                Some(Resolve::Replace) => replace = true,
                Some(Resolve::Skip | Resolve::SkipSame | Resolve::ReplaceOlder) => {
                    self.skip(node);
                    return Res::Nothing;
                }
                None => return Res::Nothing,
            }
        };
        let _group = self.job.defer_companion_cancellation(src);
        match (mode, node.is_dir()) {
            (Mode::Move, _) => {
                self.job.update(|p| p.items += 1);
                Res::Whole(dst)
            }
            (Mode::Across, false) => loop {
                match unlink_at(sdir, sname, false) {
                    Ok(()) => break Res::Whole(dst),
                    Err(e) if self.trouble(src, &e) => {}
                    Err(_) => {
                        let _ = unlink_at(ddir, &dname, false);
                        break Res::Nothing;
                    }
                }
            },
            (_, false) => Res::Whole(dst),
            (_, true) => {
                self.job.update(|p| p.items += 1);
                self.children(sdir, sname, src, ddir, &dname, &dst, node, mode, true).placed(mode, dst, || unlink_at(sdir, sname, true).is_ok())
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn merge(&mut self, sdir: BorrowedFd<'_>, sname: &CStr, src: &FsPath, ddir: BorrowedFd<'_>, dname: &CStr, dst: &FsPath, node: &Node, mode: Mode) -> Res {
        self.children(sdir, sname, src, ddir, dname, dst, node, mode, false).merged(mode, || {
            let _ = unlink_at(sdir, sname, true);
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn children(&mut self, sdir: BorrowedFd<'_>, sname: &CStr, src: &FsPath, ddir: BorrowedFd<'_>, dname: &CStr, dst: &FsPath, node: &Node, mode: Mode, fresh: bool) -> Children {
        let mut out = Children::default();
        let (sfd, dfd) = loop {
            match open_dir_at(sdir, sname).map_err(|e| (src, e)).and_then(|s| open_dir_at(ddir, dname).map(|d| (s, d)).map_err(|e| (dst, e))) {
                Ok((s, d)) => break (s, Parent::new(d)),
                Err((p, e)) if self.trouble(p, &e) => {}
                Err(_) => {
                    out.skip();
                    return out;
                }
            }
        };
        if !fresh && same_folder(sfd.as_fd(), &dfd, mode) {
            self.note(flit_core::tr_en!(S::ErrorsEngineSameItem, path = src.display()));
            out.skip();
            return out;
        }
        let list = loop {
            match names(sfd.as_fd()) {
                Ok(l) => break l,
                Err(e) if self.trouble(src, &e) => {}
                Err(_) => {
                    out.skip();
                    return out;
                }
            }
        };
        for n in &list {
            if self.stopped() {
                out.skip();
                break;
            }
            let s = src.join(n.to_bytes());
            let child = match node_at(sfd.as_fd(), n, false) {
                Ok(c) => c,
                Err(e) if e.raw_os_error() == Some(libc::ENOENT) => continue,
                Err(e) => {
                    self.fail(&s, &e);
                    out.skip();
                    continue;
                }
            };
            if mode == Mode::Across && child.is_dir() && child.mounted_on(node.dev) {
                self.note(format!("{}: a file system is mounted here, so it was left in place", s.display()));
                out.skip();
                continue;
            }
            let result = self.transfer(sfd.as_fd(), n, &s, &dfd, dst.join(n.to_bytes()), &child, mode);
            out.add(s, result);
        }
        if fresh && mode != Mode::Move {
            keep_meta(sfd.as_fd(), dfd.as_fd(), node, mode);
        }
        out
    }

    fn finish_writeback(&mut self) {
        let (confirmed, failures) = self.volumes.get_mut().finish();
        if confirmed != 0 {
            self.job.update(|p| p.bytes += confirmed);
        }
        for (path, error) in failures {
            self.fail(&path, &error);
        }
    }

    fn keep_group(&mut self, source: &FsPath, result: Res, mode: Mode) {
        let companions = result.record_group(source, &mut self.done, self.job);
        if companions.is_empty() {
            return;
        }
        let job = Job::detached(Resolve::Skip);
        let mut engine = Engine::new(&job);
        for (from, to) in companions {
            let item = top(&from).and_then(|item| open_parent(&to, false).map(|dest| (item, dest)));
            let (item, dest) = match item {
                Ok(opened) => opened,
                Err(error) => {
                    engine.fail(&from, &error);
                    continue;
                }
            };
            if engine.enters_itself(&from, &item.node, &dest) {
                continue;
            }
            let result = engine.transfer(item.dir.as_fd(), &item.name, &from, &dest, to.clone(), &item.node, mode);
            if matches!(result, Res::Nothing) && host(&to).is_some_and(|p| std::fs::symlink_metadata(p).is_ok()) {
                engine.note(flit_platform::companion_collision(&to));
            }
            result.record(from, &mut engine.done);
        }
        engine.finish_writeback();
        if let Some(error) = engine.error() {
            self.note(error.to_string());
        }
        self.done.extend(engine.done);
    }

    fn copy(&mut self, items: &[FsPath], dest: &FsPath) {
        self.preparing();
        let dest_fd = loop {
            match host(dest).ok_or_else(|| errno(libc::EINVAL)).and_then(open_dir) {
                Ok(fd) => break Parent::new(fd),
                Err(e) if self.trouble(dest, &e) => {}
                Err(_) => return,
            }
        };
        let tops = self.tops(items);
        let mut total = Tally::default();
        self.tally_items(items, &tops, true, &mut total);
        if !self.room(dest_fd.as_fd(), dest, total.bytes) {
            return;
        }
        self.running(total);
        let mut last = None;
        for (item, t) in items.iter().zip(&tops) {
            if self.stopped() {
                break;
            }
            let Some(t) = t else { continue };
            let Ok(dir) = self.reopen(item, &t.place, &mut last) else { continue };
            if self.enters_itself(item, &t.node, &dest_fd) {
                continue;
            }
            let dup = item.parent().as_ref() == Some(dest);
            let dst = if dup { dest.join(&numbered(dest_fd.as_fd(), item.file_name(), t.node.is_dir(), flit_core::name::copy_suffix_in(self.lang).as_bytes(), true)) } else { dest.join(item.file_name()) };
            let r = self.transfer(dir.as_fd(), &t.name, item, &dest_fd, dst, &t.node, Mode::Copy);
            self.keep_group(item, r, Mode::Copy);
        }
    }

    fn moves(&mut self, pairs: &[(FsPath, FsPath)], make_parents: bool) -> Vec<Option<FsPath>> {
        self.preparing();
        let tops = self.tops(pairs.iter().map(|(from, _)| from));
        let (mut from_last, mut to_last) = (None, None);
        let mut dests = Vec::with_capacity(pairs.len());
        let mut total = Tally::default();
        let mut far: Vec<(u64, usize, u64)> = Vec::new();
        for ((from, to), t) in pairs.iter().zip(&tops) {
            let place = match t {
                Some(_) => loop {
                    match batch_parent(to, make_parents, &mut to_last).and_then(|dir| self.place(&dir)) {
                        Ok(place) => break Some(place),
                        Err(e) if self.trouble(to, &e) => {}
                        Err(_) => break None,
                    }
                },
                None => None,
            };
            if let (Some(t), Some(place)) = (t, &place) {
                let dev = place.id.0;
                if dev == t.node.dev {
                    total.entries += 1;
                } else {
                    let mut moved = Tally::default();
                    if let Ok(dir) = t.place.open(from, &mut from_last) {
                        self.tally(dir.as_fd(), &t.name, &t.node, false, &mut moved);
                    }
                    total.entries += moved.entries;
                    total.bytes += moved.bytes;
                    match far.iter_mut().find(|(d, ..)| *d == dev) {
                        Some((_, _, need)) => *need += moved.bytes,
                        None => far.push((dev, dests.len(), moved.bytes)),
                    }
                }
            }
            dests.push(place);
        }
        for (_, k, need) in far {
            let (Some(place), Some(dir)) = (&dests[k], pairs[k].1.parent()) else { continue };
            let Ok(dest) = place.open(&pairs[k].1, &mut to_last) else { continue };
            if !self.room(dest.as_fd(), &dir, need) {
                return vec![None; pairs.len()];
            }
        }
        self.running(total);
        let mut placed = vec![None; pairs.len()];
        for (k, ((from, to), t)) in pairs.iter().zip(&tops).enumerate() {
            if self.stopped() {
                break;
            }
            let (Some(t), Some(place)) = (t, &dests[k]) else { continue };
            let Ok(dir) = self.reopen(from, &t.place, &mut from_last) else { continue };
            let Ok(dest) = self.reopen(to, place, &mut to_last) else { continue };
            if from != to && self.enters_itself(from, &t.node, &dest) {
                continue;
            }
            let r = self.transfer(dir.as_fd(), &t.name, from, &dest, to.clone(), &t.node, Mode::Move);
            if let Res::Whole(to) = &r {
                placed[k] = Some(to.clone());
            }
            self.keep_group(from, r, Mode::Move);
        }
        placed
    }

    fn rename(&mut self, item: &FsPath, name: &[u8]) {
        if check_name(name, false).is_err() {
            return self.note(format!("\"{}\" is not a valid name", flit_core::name::display(name)));
        }
        let to = sibling(item, name);
        if let Some(bad) = open_parent(&to, false).ok().and_then(|d| self.bad_name_at(&d, name)) {
            return self.note(limits::bad_name_error(&to, bad));
        }
        let renamed = top(item).and_then(|t| {
            let (dir, target) = (t.dir.as_fd(), cstring(name)?);
            if self.job.ctl().replay().is_some() {
                return rename_exact(dir, &t.name, dir, &target);
            }
            match rename_free(dir, &t.name, dir, &target) {
                Err(e) if e.raw_os_error() == Some(libc::EEXIST) && t.name != target && node_at(dir, &target, false).is_ok_and(|n| (n.dev, n.ino) == (t.node.dev, t.node.ino)) => rename_through_temporary(dir, &t.name, &target),
                r => r,
            }
        });
        match renamed {
            Ok(()) => self.done.push((item.clone(), to)),
            Err(e) if e.raw_os_error() == Some(libc::EEXIST) => self.note(format!("An item named \"{}\" already exists", flit_core::name::display(name))),
            Err(e) => self.fail(item, &e),
        }
    }

    fn new_folder(&mut self, dir: &FsPath, name: &[u8]) {
        if check_name(name, false).is_err() {
            return self.note(format!("\"{}\" is not a valid name", flit_core::name::display(name)));
        }
        let fd = match host(dir).ok_or_else(|| errno(libc::EINVAL)).and_then(open_dir) {
            Ok(fd) => fd,
            Err(e) => return self.fail(dir, &e),
        };
        let mut name = name.to_vec();
        loop {
            let to = dir.join(&name);
            let made = cstring(&name).and_then(|c| fs::mkdirat(&fd, &c, FileMode::from_raw_mode(0o777)).map_err(io::Error::from));
            match made {
                Ok(()) => return self.done.push((to.clone(), to)),
                Err(e) if e.raw_os_error() == Some(libc::EEXIST) => name = numbered(fd.as_fd(), &name, true, b"", false),
                Err(e) => return self.fail(&to, &e),
            }
        }
    }

    fn new_file(&mut self, dir: &FsPath, name: &[u8], template: &Template) {
        if check_name(name, false).is_err() {
            return self.note(format!("\"{}\" is not a valid name", flit_core::name::display(name)));
        }
        let fd = match host(dir).ok_or_else(|| errno(libc::EINVAL)).and_then(open_dir) {
            Ok(fd) => fd,
            Err(e) => return self.fail(dir, &e),
        };
        let source = match template {
            Template::Copy(src) => match host(src).ok_or_else(|| errno(libc::EINVAL)).and_then(std::fs::File::open) {
                Ok(f) => Some(f),
                Err(e) => return self.fail(src, &e),
            },
            _ => None,
        };
        let mode = if matches!(template, Template::Data(d) if d.starts_with(b"#!")) { 0o777 } else { 0o666 };
        let mut name = name.to_vec();
        loop {
            let to = dir.join(&name);
            let made = cstring(&name).and_then(|c| open_at(fd.as_fd(), &c, OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL, mode));
            let file = match made {
                Ok(f) => std::fs::File::from(f),
                Err(e) if e.raw_os_error() == Some(libc::EEXIST) => {
                    name = numbered(fd.as_fd(), &name, false, b"", false);
                    continue;
                }
                Err(e) => return self.fail(&to, &e),
            };
            let written = match (template, source) {
                (Template::Data(data), _) => (&file).write_all(data),
                (_, Some(mut src)) => io::copy(&mut src, &mut &file).map(drop),
                _ => Ok(()),
            };
            match written.and_then(|()| close(file.into())) {
                Ok(()) => self.done.push((to.clone(), to)),
                Err(e) => self.fail(&to, &e),
            }
            return;
        }
    }

    fn link(&mut self, items: &[FsPath], dest: &FsPath) {
        let fd = match host(dest).ok_or_else(|| errno(libc::EINVAL)).and_then(open_dir) {
            Ok(fd) => fd,
            Err(e) => return self.fail(dest, &e),
        };
        for target in items {
            if self.stopped() {
                break;
            }
            let Some(source) = host(target).filter(|s| std::fs::symlink_metadata(s).is_ok()) else {
                self.note(flit_core::tr_en!(S::ErrorsEngineMissing, path = target.display()));
                continue;
            };
            let folder = std::fs::metadata(source).is_ok_and(|m| m.is_dir());
            let pointer = match cstring(target.as_bytes()) {
                Ok(c) => c,
                Err(e) => {
                    self.fail(target, &e);
                    continue;
                }
            };
            let mut name = flit_core::name::link_name_in(target.file_name(), self.lang);
            loop {
                let to = dest.join(&name);
                let made = cstring(&name).and_then(|c| fs::symlinkat(&pointer, &fd, &c).map_err(io::Error::from));
                match made {
                    Ok(()) => self.done.push((target.clone(), to)),
                    Err(e) if e.raw_os_error() == Some(libc::EEXIST) => {
                        name = numbered(fd.as_fd(), &name, folder, b"", false);
                        continue;
                    }
                    Err(e) => self.fail(&to, &e),
                }
                break;
            }
        }
    }

    fn flatten_dir(&mut self, root_fd: &Parent, root: &FsPath, dfd: BorrowedFd<'_>, dir: &FsPath, dev: u64) {
        let list = match names(dfd) {
            Ok(l) => l,
            Err(e) => return self.fail(dir, &e),
        };
        for n in &list {
            if self.stopped() {
                return;
            }
            let s = dir.join(n.to_bytes());
            let node = match node_at(dfd, n, false) {
                Ok(node) => node,
                Err(e) if e.raw_os_error() == Some(libc::ENOENT) => continue,
                Err(e) => {
                    self.fail(&s, &e);
                    continue;
                }
            };
            if node.is_dir() && node.mounted_on(dev) {
                self.note(format!("{}: a file system is mounted here, so it was left in place", s.display()));
            } else if node.is_dir() {
                match open_dir_at(dfd, n) {
                    Ok(sub) => self.flatten_dir(root_fd, root, sub.as_fd(), &s, dev),
                    Err(e) => {
                        self.fail(&s, &e);
                        continue;
                    }
                }
                if unlink_at(dfd, n, true).is_ok() {
                    self.job.update(|p| p.items += 1);
                }
            } else if dir == root {
                self.skip(&node);
            } else {
                let r = self.transfer(dfd, n, &s, root_fd, root.join(n.to_bytes()), &node, Mode::Move);
                r.record(s, &mut self.done);
            }
        }
    }

    fn flatten(&mut self, dirs: &[FsPath]) {
        self.preparing();
        let tops = self.tops(dirs);
        let mut total = Tally::default();
        self.tally_items(dirs, &tops, false, &mut total);
        self.running(total);
        let mut last = None;
        for (d, t) in dirs.iter().zip(&tops) {
            if self.stopped() {
                break;
            }
            let Some(t) = t else { continue };
            let Ok(dir) = self.reopen(d, &t.place, &mut last) else { continue };
            match open_dir_at(dir.as_fd(), &t.name) {
                Ok(fd) => {
                    let root = Parent::new(fd);
                    self.flatten_dir(&root, d, root.as_fd(), d, t.node.dev);
                }
                Err(e) => self.fail(d, &e),
            }
        }
    }

    fn deletion_directory(&self, dir: BorrowedFd<'_>, name: &CStr, node: &Node) -> io::Result<OwnedFd> {
        if !self.bin || node.uid != process::getuid().as_raw() || node.mode & 0o700 == 0o700 {
            return open_dir_at(dir, name);
        }
        let mode = (node.mode & 0o7777) | 0o700;
        match open_dir_at(dir, name) {
            Ok(fd) => {
                fs::fchmod(&fd, FileMode::from_raw_mode(mode))?;
                Ok(fd)
            }
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                use std::os::unix::fs::PermissionsExt;
                let held = open_at(dir, name, OFlags::PATH | OFlags::DIRECTORY, 0)?;
                let fd = held.as_fd();
                std::fs::set_permissions(format!("/proc/self/fd/{}", fd.as_raw_fd()), std::fs::Permissions::from_mode(mode))?;
                open_dir_at(fd, c".")
            }
            Err(e) => Err(e),
        }
    }

    fn delete_at(&mut self, dir: BorrowedFd<'_>, name: &CStr, path: &FsPath, node: &Node, inventory: Option<&flit_platform::pending::Inventory>) -> bool {
        let (major, minor) = device_numbers(node.dev);
        if inventory.is_some_and(|list| !list.contains(path, libc::makedev(major, minor), node.ino)) {
            self.fail(path, &errno(libc::EBUSY));
            return false;
        }
        if self.stopped() {
            return false;
        }
        let before = self.failed;
        if node.is_dir() {
            match self.deletion_directory(dir, name, node).and_then(|fd| names(fd.as_fd()).map(|l| (fd, l))) {
                Ok((fd, list)) => {
                    if self.bin {
                        self.job.update(|p| p.total_items += list.len() as u64);
                    }
                    for n in list {
                        if self.stopped() {
                            return false;
                        }
                        let p = path.join(n.to_bytes());
                        match node_at(fd.as_fd(), &n, false) {
                            Ok(child) if child.is_dir() && child.mounted_on(node.dev) => self.note(format!("{}: a file system is mounted here, so it was left in place", p.display())),
                            Ok(child) => {
                                self.delete_at(fd.as_fd(), &n, &p, &child, inventory);
                            }
                            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => {}
                            Err(e) => self.fail(&p, &e),
                        }
                    }
                }
                Err(e) if self.trouble(path, &e) => return self.delete_at(dir, name, path, node, inventory),
                Err(_) => {}
            }
        }
        if self.stopped() {
            return false;
        }
        match unlink_at(dir, name, node.is_dir()) {
            Ok(()) => {
                self.counted(node);
                true
            }
            Err(e) => {
                let explained = e.raw_os_error() == Some(libc::ENOTEMPTY) && self.failed > before;
                !explained && self.trouble(path, &e) && self.delete_at(dir, name, path, node, inventory)
            }
        }
    }

    fn delete(&mut self, items: &[FsPath], state: Option<&Path>) {
        self.preparing();
        let tops = self.tops(items);
        let mut last = None;
        let stages: Vec<_> = items
            .iter()
            .zip(&tops)
            .map(|(path, top)| {
                let state = state?;
                let top = top.as_ref().filter(|t| !t.mount_point() && !self.stopped())?;
                let parent = top.place.open(path, &mut last).ok()?;
                let (stamp, _) = undo_stamp(path).ok()?;
                flit_platform::pending::stage_delete(state, path, stamp, false, |_, to| {
                    let dir = parent.as_fd();
                    rename_exact(dir, &top.name, dir, &cstring(to.file_name())?)
                })
                .ok()
            })
            .collect();
        let mut total = Tally::default();
        let mut allowed = Vec::with_capacity(items.len());
        for ((item, t), stage) in items.iter().zip(&tops).zip(&stages) {
            let ok = match t {
                Some(t) if t.mount_point() => {
                    self.note(format!("{}: a file system is mounted here, and Flit does not delete mount points", item.display()));
                    false
                }
                Some(t) => {
                    let name = stage.as_ref().and_then(|(p, _)| cstring(p.file_name()).ok());
                    if let Ok(dir) = t.place.open(item, &mut last) {
                        self.tally(dir.as_fd(), name.as_deref().unwrap_or(&t.name), &t.node, false, &mut total);
                    }
                    true
                }
                None => false,
            };
            allowed.push(ok);
        }
        self.running(total);
        for (((item, t), ok), stage) in items.iter().zip(&tops).zip(allowed).zip(stages) {
            let Some(t) = t.as_ref().filter(|_| ok) else { continue };
            let parent = match self.reopen(item, &t.place, &mut last) {
                Ok(parent) => parent,
                Err(error) => {
                    if let Some((path, record)) = stage {
                        record.keep();
                        self.first = Some(self.saved_file(item, &path, &error));
                        self.failed += 1;
                    }
                    continue;
                }
            };
            let dir = parent.as_fd();
            let deleted = if let Some((path, record)) = stage {
                let name = match cstring(path.file_name()) {
                    Ok(name) => name,
                    Err(error) => {
                        record.keep();
                        self.fail(&path, &error);
                        continue;
                    }
                };
                use flit_platform::pending::Preparation;
                let deleted = match record.prepare(&path, t.node.is_dir(), undo_fs(), || self.stopped()) {
                    Ok(Preparation::Skipped) => false,
                    Ok(Preparation::Ready(inventory)) => self.delete_at(dir, &name, &path, &t.node, inventory.as_ref()),
                    Err(error) => {
                        if !self.stopped() {
                            if let Some(message) = flit_platform::pending::inventory_error(&error, self.lang) {
                                self.note(format!("{}: {message}", item.display()));
                            } else {
                                self.fail(item, &error);
                            }
                        }
                        false
                    }
                };
                if deleted {
                    record.finish();
                } else {
                    record.keep();
                    let restored = if record.matches_path(&path, undo_fs()) { rename_exact(dir, &name, dir, &t.name) } else { Err(errno(libc::EBUSY)) };
                    match restored {
                        Ok(()) => record.finish(),
                        Err(error) => {
                            self.first = Some(self.saved_file(item, &path, &error));
                            self.failed += 1;
                        }
                    }
                }
                deleted
            } else if t.node.is_dir() {
                match flit_platform::pending::in_place(state, item, undo_fs(), || self.stopped()) {
                    Ok((record, inventory)) => {
                        let deleted = self.delete_at(dir, &t.name, item, &t.node, Some(&inventory));
                        record.finish();
                        deleted
                    }
                    Err(error) => {
                        if !self.stopped() {
                            if let Some(message) = flit_platform::pending::inventory_error(&error, self.lang) {
                                self.note(format!("{}: {message}", item.display()));
                            } else {
                                self.fail(item, &error);
                            }
                        }
                        false
                    }
                }
            } else {
                self.delete_at(dir, &t.name, item, &t.node, None)
            };
            if deleted {
                self.done.push((item.clone(), item.clone()));
            }
        }
    }

    fn trash(&mut self, items: &[FsPath], trash: Option<&Trash>) {
        let Some(trash) = trash else {
            self.untrashable.extend(items.iter().filter(|p| top(p).is_ok()).cloned());
            return self.note("The Trash folder is unknown: neither XDG_DATA_HOME nor HOME is set".into());
        };
        self.running(Tally { entries: items.len() as u64, bytes: 0 });
        for p in items {
            if self.stopped() {
                break;
            }
            let moved = host(p).ok_or_else(|| errno(libc::EINVAL)).and_then(|h| if self.job.ctl().replay().is_some() { trash.trash_checked(h) } else { trash.trash(h) });
            match moved.map(|to| fs_path(&to)) {
                Ok(Some(to)) => self.done.push((p.clone(), to)),
                Ok(None) => self.note(format!("{} was moved to the Trash under a name Flit cannot record", p.display())),
                Err(e) => {
                    if deletable_instead(p, &e) {
                        self.untrashable.push(p.clone());
                    }
                    match e.raw_os_error() {
                        Some(libc::EROFS) => self.note(failed_at(p, &e)),
                        _ => self.note(format!("Cannot move {} to the Trash: {}", p.display(), flit_core::fmt::io_reason(&e))),
                    }
                }
            }
            self.job.update(|q| q.items += 1);
        }
    }

    fn restore(&mut self, pairs: &[(FsPath, FsPath)], trash: Option<&Trash>) {
        let Some(trash) = trash else { return self.note("The Trash folder is unknown: neither XDG_DATA_HOME nor HOME is set".into()) };
        let mut infos = Vec::new();
        let mut valid = Vec::new();
        for (trashed, original) in pairs {
            match host(trashed).ok_or_else(|| errno(libc::EINVAL)).and_then(|h| trash.entry(h)) {
                Ok((info, from)) if host(original).is_some_and(|original| crate::trash::same_origin(&from, original)) => {
                    infos.push(info);
                    valid.push((trashed.clone(), original.clone()));
                }
                Ok((_, from)) => self.note(format!("{} in the Trash came from {}, not from {}", trashed.display(), from.display(), original.display())),
                Err(e) => self.note(format!("Cannot restore {}: {}", trashed.display(), flit_core::fmt::io_reason(&e))),
            }
        }
        let placed = self.moves(&valid, true);
        for ((trashed, _), (info, to)) in valid.iter().zip(infos.iter().zip(placed)) {
            let gone = host(trashed).is_some_and(|h| std::fs::symlink_metadata(h).is_err());
            if to.is_some() || gone {
                let _ = std::fs::remove_file(info);
            }
        }
    }
}

fn pending_state() -> Option<std::path::PathBuf> {
    use flit_platform::IndexPlatform;
    if cfg!(test) {
        Some(std::env::temp_dir().join(format!("flit-pending-state-{}", std::process::id())))
    } else {
        crate::LinuxIndex::state_dir()
    }
}

pub fn start_pending_recovery() {
    let Some(state) = pending_state() else { return };
    flit_platform::pending::start_recovery(move || recover_pending(&state, process_is_live), |error| eprintln!("Flit could not start pending-delete recovery: {error}"));
}

fn process_is_live(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else { return false };
    let result = process::Pid::from_raw(pid).map_or_else(process::test_kill_current_process_group, process::test_kill_process);
    result != Err(Errno::SRCH)
}

fn recover_pending(state: &Path, live: impl Fn(u32) -> bool) {
    flit_platform::pending::recover(
        state,
        live,
        undo_fs(),
        delete_pending,
        |staged, original, _| {
            let item = top(staged)?;
            let dir = item.dir.as_fd();
            rename_exact(dir, &item.name, dir, &cstring(original.file_name())?)
        },
        |_| Ok(()),
    );
}

fn delete_pending(path: &FsPath) -> io::Result<()> {
    if path.file_name().ends_with(b".flit-partial") {
        let children = undo_children(path)?;
        for child in &children {
            if child.file_name() != b"new" || undo_stamp(child)?.1 {
                return Err(errno(libc::EEXIST));
            }
        }
        for child in children {
            delete_pending(&child)?;
        }
    }
    let item = top(path)?;
    if item.node.mounted_on(item.parent_dev) {
        return Err(errno(libc::EBUSY));
    }
    unlink_at(item.dir.as_fd(), &item.name, item.node.is_dir())
}

pub(crate) fn delete_payloads(items: Vec<FsPath>, job: &Job) -> OpOutcome {
    let mut engine = Engine { bin: true, ..Engine::new(job) };
    job.update(|p| {
        p.stage = Stage::Running;
        p.items = 0;
        p.total_items = items.len() as u64;
    });
    for path in items {
        if engine.stopped() {
            break;
        }
        match top(&path) {
            Ok(t) if t.node.mounted_on(t.parent_dev) => engine.fail(&path, &errno(libc::EBUSY)),
            Ok(t) => {
                if engine.delete_at(t.dir.as_fd(), &t.name, &path, &t.node, None) {
                    engine.done.push((path.clone(), path));
                }
            }
            Err(e) => engine.fail(&path, &e),
        }
    }
    OpOutcome { error: engine.error(), items: engine.done }
}

pub fn run(op: &FileOp, job: &Job, trash: Option<&Trash>) -> OpOutcome {
    run_in(op, job, trash, flit_core::i18n::lang())
}

pub fn run_in(op: &FileOp, job: &Job, trash: Option<&Trash>, lang: Lang) -> OpOutcome {
    let mut e = Engine { lang, trash, ..Engine::new(job) };
    let linux = op.all_paths(|p| p.kind() == PathKind::Unix);
    job.set_copy_limit_available(linux && op.is_copy_or_move());
    match op {
        _ if !linux => e.note(NOT_LINUX.into()),
        FileOp::Copy { items, dest } => e.copy(items, dest),
        FileOp::Move { items, dest } => {
            let pairs: Vec<_> = items.iter().map(|i| (i.clone(), dest.join(i.file_name()))).collect();
            e.moves(&pairs, false);
        }
        FileOp::MoveTo(pairs) => {
            e.moves(pairs, true);
        }
        FileOp::Rename { item, name } => e.rename(item, name),
        FileOp::SetAccess { items, edit } => e.set_access(items, edit),
        FileOp::Access(changes) => e.access(changes),
        FileOp::NewFolder { dir, name } => e.new_folder(dir, name),
        FileOp::NewFile { dir, name, template } => e.new_file(dir, name, template),
        FileOp::Delete(items) => e.delete(items, pending_state().as_deref()),
        FileOp::Trash(items) => e.trash(items, trash),
        FileOp::Restore(pairs) => e.restore(pairs, trash),
        FileOp::Link { items, dest } => e.link(items, dest),
        FileOp::Flatten(dirs) => e.flatten(dirs),
        _ => e.note("The Linux agent does not run this operation".into()),
    }
    e.finish_writeback();
    OpOutcome { error: e.error().map(|err| err.untrashable(std::mem::take(&mut e.untrashable))), items: e.done }
}

#[cfg(test)]
#[path = "../test/ops.rs"]
mod tests;
