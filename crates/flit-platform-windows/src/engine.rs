use crate::fs::{map_attrs, NtFs};
use flit_core::listing::{attr, Listing, ListingBuilder, Meta};
use flit_core::provider::{Conflict, Failure, FileOp, LinkKind, OpError, Recover, Resolve, Stage};
use flit_core::sort::CaseMode;
use flit_core::{limits, FsPath};
use flit_core::i18n::S;
use flit_core::tr_en;
use flit_platform::transfer::{Children, Mode, Outcome as Res, Pairs};
use flit_platform::{Fs, Job, PlatformError, PlatformErrorKind};
use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::{CompareStringOrdinal, CSTR_EQUAL};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_UPDATEDIR, SHCNF_FLUSHNOWAIT, SHCNF_PATHW};

type MakeLink<'a> = &'a dyn Fn(LinkKind, &FsPath, &FsPath) -> windows::core::Result<()>;
type ElevateLinks<'a> = &'a dyn Fn(&[(FsPath, FsPath)]) -> windows::core::Result<()>;
use crate::fileops::{Recycle, SystemRecycle};

#[cfg(test)]
#[path = "../test/engine.rs"]
mod tests;

#[cfg(test)]
#[path = "../test/replay.rs"]
mod replay_tests;

const PROTECTED: u32 = FILE_ATTRIBUTE_READONLY.0 | FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0;

pub(crate) struct Outcome {
    pub items: Pairs,
    pub error: Option<PlatformError>,
    pub rest: Option<FileOp>,
}

#[derive(Default)]
struct Tally {
    entries: u64,
    bytes: u64,
    links: bool,
}

struct Chunk<'a> {
    job: &'a Job,
    base: u64,
    #[cfg(test)]
    fail_after_chunk: Option<fn(u64) -> Option<WIN32_ERROR>>,
    #[cfg(test)]
    failure: std::cell::Cell<Option<WIN32_ERROR>>,
}

fn wide(p: &FsPath) -> Vec<u16> {
    p.to_wide(true)
}

fn code(e: &windows::core::Error) -> WIN32_ERROR {
    WIN32_ERROR::from_error(e).unwrap_or(ERROR_GEN_FAILURE)
}

fn reason(path: &FsPath, e: &windows::core::Error) -> String {
    let said = crate::error_reason(e).trim_end().to_owned();
    match code(e) {
        ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION => flit_core::fmt::in_use(&said, &crate::busy::holders(path)).unwrap_or(said),
        _ => said,
    }
}

fn same_name(a: &[u8], b: &[u8]) -> bool {
    let wide = |name: &[u8]| {
        let mut out = Vec::new();
        flit_core::name::to_utf16(name, &mut out);
        out
    };
    unsafe { CompareStringOrdinal(&wide(a), &wide(b), true) == CSTR_EQUAL }
}

fn same(a: &FsPath, b: &FsPath) -> bool {
    a.as_bytes().eq_ignore_ascii_case(b.as_bytes())
}

fn inside(path: &FsPath, folder: &FsPath) -> bool {
    let (p, f) = (path.as_bytes(), folder.as_bytes());
    p.len() > f.len() && p[..f.len()].eq_ignore_ascii_case(f) && (folder.is_root() || p[f.len()] == b'\\')
}

fn ticks(t: FILETIME) -> i64 {
    ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) as i64
}

fn open_object(path: &FsPath) -> windows::core::Result<OwnedHandle> {
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    crate::fs::open_existing(&wide(path), FILE_READ_ATTRIBUTES.0, share, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
}

fn resolved(path: &FsPath) -> Option<FsPath> {
    crate::fs::shown_target(&std::fs::canonicalize(crate::fileops::std_path(path)).ok()?)
}

pub(crate) fn undo_stamp(path: &FsPath) -> std::io::Result<(flit_core::undo::Stamp, bool)> {
    use flit_core::path::PathKind;
    if !matches!(path.kind(), PathKind::Drive | PathKind::Unc | PathKind::Verbatim) {
        return Err(std::io::Error::from(std::io::ErrorKind::Unsupported));
    }
    let handle = open_object(path).map_err(io_error)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(handle.as_raw_handle()), &mut info) }.map_err(|error| match code(&error) {
        ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED => std::io::ErrorKind::Unsupported.into(),
        _ => io_error(error),
    })?;
    let file = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
    if file == 0 {
        return Err(std::io::Error::from(std::io::ErrorKind::Unsupported));
    }
    let stamp = flit_core::undo::Stamp { size: u64::from(info.nFileSizeHigh) << 32 | u64::from(info.nFileSizeLow), modified: (i128::from(ticks(info.ftLastWriteTime)) - 116_444_736_000_000_000) * 100, device: u64::from(info.dwVolumeSerialNumber), file, access: None };
    let directory = info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY.0 | FILE_ATTRIBUTE_REPARSE_POINT.0) == FILE_ATTRIBUTE_DIRECTORY.0;
    Ok((stamp, directory))
}

pub(crate) fn io_error(error: windows::core::Error) -> std::io::Error {
    std::io::Error::from_raw_os_error(code(&error).0 as i32)
}

pub(crate) fn undo_children(dir: &FsPath) -> std::io::Result<Vec<FsPath>> {
    use std::os::windows::ffi::OsStrExt;
    std::fs::read_dir(crate::fileops::std_path(dir))?
        .map(|entry| {
            let name = entry?.file_name();
            let mut bytes = Vec::new();
            flit_core::name::push_utf16(&mut bytes, &name.encode_wide().collect::<Vec<_>>());
            Ok(dir.join(&bytes))
        })
        .collect()
}

pub(crate) fn link_stat(p: &FsPath) -> Option<Meta> {
    if !p.is_root() {
        return stat(p);
    }
    let mut data = WIN32_FILE_ATTRIBUTE_DATA::default();
    unsafe { GetFileAttributesExW(PCWSTR(wide(p).as_ptr()), GetFileExInfoStandard, &mut data as *mut _ as _) }.ok()?;
    Some(Meta { size: (data.nFileSizeHigh as u64) << 32 | data.nFileSizeLow as u64, modified: ticks(data.ftLastWriteTime), created: ticks(data.ftCreationTime), attrs: map_attrs(data.dwFileAttributes, 0) })
}

pub(crate) fn stat(p: &FsPath) -> Option<Meta> {
    let mut d = WIN32_FIND_DATAW::default();
    let h = unsafe { FindFirstFileExW(PCWSTR(wide(p).as_ptr()), FindExInfoBasic, &mut d as *mut _ as *mut c_void, FindExSearchNameMatch, None, FIND_FIRST_EX_FLAGS(0)) }.ok()?;
    unsafe {
        let _ = FindClose(h);
    }
    let tag = if d.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 { d.dwReserved0 } else { 0 };
    let size = (d.nFileSizeHigh as u64) << 32 | d.nFileSizeLow as u64;
    Some(Meta { size, modified: ticks(d.ftLastWriteTime), created: ticks(d.ftCreationTime), attrs: map_attrs(d.dwFileAttributes, tag) })
}

fn is_dir(m: &Meta) -> bool {
    m.attrs & attr::DIR != 0
}

fn is_dir_link(m: &Meta) -> bool {
    is_dir(m) && m.attrs & attr::LINK != 0
}

fn exists(p: &FsPath) -> bool {
    unsafe { GetFileAttributesW(PCWSTR(wide(p).as_ptr())) != INVALID_FILE_ATTRIBUTES }
}

fn children(dir: &FsPath) -> Result<Listing, flit_core::FsError> {
    let mut go = |_: &ListingBuilder<'_>| true;
    let mut b = ListingBuilder::new(CaseMode::Sensitive, &mut go);
    NtFs.read_dir(dir, &mut b)?;
    Ok(std::mem::take(&mut b.listing))
}

fn numbered(dest: &FsPath, name: &[u8], dir: bool, suffix: &[u8], plain: bool) -> FsPath {
    let ext = if dir { 0 } else { flit_core::name::ext_len(name) };
    let (stem, ext) = if ext == 0 || ext + 1 >= name.len() { (name, &b""[..]) } else { name.split_at(name.len() - ext - 1) };
    let mut k = if plain { 1u32 } else { 2 };
    loop {
        let mut n = [stem, suffix].concat();
        if k > 1 {
            n.extend_from_slice(format!(" ({k})").as_bytes());
        }
        n.extend_from_slice(ext);
        let path = dest.join(&n);
        if !exists(&path) {
            return path;
        }
        k += 1;
    }
}

pub(crate) fn free_name(taken: &FsPath, dir: bool) -> FsPath {
    let parent = taken.parent().unwrap_or_else(|| taken.clone());
    numbered(&parent, taken.file_name(), dir, b"", false)
}

pub(crate) fn copy_name(item: &FsPath, dest: &FsPath, dir: bool) -> FsPath {
    numbered(dest, item.file_name(), dir, b" - Copy", true)
}

fn partial(to: &FsPath) -> FsPath {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = to.parent().unwrap_or_else(|| to.clone());
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".flit-stage-{}-{id}.flit-partial", std::process::id()).as_bytes())
}

struct LinkStage {
    dir: FsPath,
    path: FsPath,
    made: bool,
    directory: bool,
    pending: Option<flit_platform::pending::Record>,
}

impl LinkStage {
    fn reserve(dir: FsPath, kind: LinkKind, directory: bool, state: Option<&std::path::Path>) -> windows::core::Result<Self> {
        unsafe { CreateDirectoryW(PCWSTR(wide(&dir).as_ptr()), None) }?;
        let _ = set_hidden(&dir, true);
        let path = dir.join(if kind == LinkKind::Shortcut { b"link.lnk" } else { b"link" });
        let pending = state.and_then(|state| {
            let (stamp, _) = undo_stamp(&dir).ok()?;
            flit_platform::pending::partial(state, &dir, stamp).ok()
        });
        Ok(Self { dir, path, made: false, directory, pending })
    }

    fn new(dst: &FsPath, kind: LinkKind, directory: bool, state: Option<&std::path::Path>) -> windows::core::Result<Self> {
        loop {
            match Self::reserve(partial(dst), kind, directory, state) {
                Err(error) if matches!(code(&error), ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS) => {}
                result => return result,
            }
        }
    }

    fn place(&mut self, destination: &FsPath, replace: bool) -> windows::core::Result<()> {
        move_file(&self.path, destination, if replace { MOVEFILE_REPLACE_EXISTING } else { MOVE_FILE_FLAGS(0) })?;
        self.made = false;
        Ok(())
    }
}

struct Waiting {
    item: FsPath,
    dst: FsPath,
    replace: bool,
    stage: LinkStage,
    meta: Meta,
    dir: bool,
}

impl Drop for LinkStage {
    fn drop(&mut self) {
        if self.made {
            if self.directory {
                let _ = remove_dir(&self.path);
            } else {
                let _ = delete_file(&self.path);
            }
        }
        if let (Ok(()), Some(pending)) = (remove_dir(&self.dir), self.pending.take()) {
            pending.finish();
        }
    }
}

fn link_name(item: &FsPath, kind: LinkKind) -> Vec<u8> {
    let stem: Vec<u8> = item.file_name().iter().copied().filter(|&c| c != b':' && c != b'\\').collect();
    let mut name = flit_core::name::link_name(&stem);
    if kind == LinkKind::Shortcut {
        name.extend_from_slice(b".lnk");
    }
    name
}

fn move_file(from: &FsPath, to: &FsPath, flags: MOVE_FILE_FLAGS) -> windows::core::Result<()> {
    unsafe { MoveFileExW(PCWSTR(wide(from).as_ptr()), PCWSTR(wide(to).as_ptr()), flags) }
}

fn create_dir(dst: &FsPath, template: &FsPath) -> windows::core::Result<()> {
    unsafe { CreateDirectoryExW(PCWSTR(wide(template).as_ptr()), PCWSTR(wide(dst).as_ptr()), None) }
}

fn set_hidden(path: &FsPath, hidden: bool) -> windows::core::Result<()> {
    let name = wide(path);
    let attributes = unsafe { GetFileAttributesW(PCWSTR(name.as_ptr())) };
    if attributes == INVALID_FILE_ATTRIBUTES {
        return Err(windows::core::Error::from_thread());
    }
    let set = if hidden { attr::HIDDEN } else { 0 };
    let clear = if hidden { 0 } else { attr::HIDDEN };
    let next = crate::fileops::win_attributes(attributes, set, clear);
    unsafe { SetFileAttributesW(PCWSTR(name.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(next)) }
}

fn unprotect(p: &FsPath) -> bool {
    let w = wide(p);
    let a = unsafe { GetFileAttributesW(PCWSTR(w.as_ptr())) };
    a != INVALID_FILE_ATTRIBUTES && a & PROTECTED != 0 && unsafe { SetFileAttributesW(PCWSTR(w.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(a & !PROTECTED)) }.is_ok()
}

fn delete_file(p: &FsPath) -> windows::core::Result<()> {
    let w = wide(p);
    match unsafe { DeleteFileW(PCWSTR(w.as_ptr())) } {
        Err(e) if code(&e) == ERROR_ACCESS_DENIED && unprotect(p) => unsafe { DeleteFileW(PCWSTR(w.as_ptr())) },
        r => r,
    }
}

fn remove_dir(p: &FsPath) -> windows::core::Result<()> {
    let w = wide(p);
    match unsafe { RemoveDirectoryW(PCWSTR(w.as_ptr())) } {
        Err(e) if code(&e) == ERROR_ACCESS_DENIED && unprotect(p) => unsafe { RemoveDirectoryW(PCWSTR(w.as_ptr())) },
        r => r,
    }
}

fn free_space(dir: &FsPath) -> Option<u64> {
    let mut free = 0u64;
    unsafe { GetDiskFreeSpaceExW(PCWSTR(wide(dir).as_ptr()), Some(&mut free as *mut u64), None, None) }.ok()?;
    Some(free)
}

pub(crate) fn volume_file_system(p: &FsPath) -> Option<String> {
    let mut volume = [0u16; 300];
    unsafe { GetVolumePathNameW(PCWSTR(wide(p).as_ptr()), &mut volume) }.ok()?;
    let mut fs = [0u16; 64];
    unsafe { GetVolumeInformationW(PCWSTR(volume.as_ptr()), None, None, None, None, Some(&mut fs)) }.ok()?;
    Some(String::from_utf16_lossy(&fs[..fs.iter().position(|&c| c == 0)?]))
}

fn make_parents(p: &FsPath) -> bool {
    p.parent().is_some_and(|dir| std::fs::create_dir_all(crate::fileops::std_path(&dir)).is_ok())
}

unsafe extern "system" fn on_chunk(msg: *const COPYFILE2_MESSAGE, ctx: *const c_void) -> COPYFILE2_MESSAGE_ACTION {
    let c = &*(ctx as *const Chunk);
    if c.job.cancelled() {
        return COPYFILE2_PROGRESS_CANCEL;
    }
    if (*msg).Type == COPYFILE2_CALLBACK_CHUNK_STARTED && !c.job.pace_copy((*msg).Info.ChunkStarted.uliChunkSize) {
        return COPYFILE2_PROGRESS_CANCEL;
    }
    if (*msg).Type == COPYFILE2_CALLBACK_CHUNK_FINISHED {
        let done = (*msg).Info.ChunkFinished.uliTotalBytesTransferred;
        c.job.update(|p| p.bytes = c.base + done);
        #[cfg(test)]
        if let Some(error) = c.fail_after_chunk.and_then(|fail| fail(done)) {
            c.failure.set(Some(error));
            return COPYFILE2_PROGRESS_CANCEL;
        }
    }
    COPYFILE2_PROGRESS_CONTINUE
}

fn copy_file(from: &FsPath, to: &FsPath, size: u64, chunk: &Chunk<'_>) -> windows::core::Result<()> {
    let params = COPYFILE2_EXTENDED_PARAMETERS { dwSize: size_of::<COPYFILE2_EXTENDED_PARAMETERS>() as u32, dwCopyFlags: COPY_FILE_FAIL_IF_EXISTS, pProgressRoutine: Some(on_chunk), pvCallbackContext: chunk as *const Chunk as *mut c_void, ..Default::default() };
    let result = unsafe { CopyFile2(PCWSTR(wide(from).as_ptr()), PCWSTR(wide(to).as_ptr()), Some(&params)) };
    #[cfg(test)]
    if let Some(error) = chunk.failure.get() {
        return Err(error.to_hresult().into());
    }
    result?;
    chunk.job.update(|p| {
        p.bytes = chunk.base + size;
        p.items += 1;
    });
    Ok(())
}

const QUICK_MAX: u64 = 1 << 20;
const QUICK_MIN: usize = 8;
const QUICK_THREADS: usize = 4;

fn quick_copy(from: &FsPath, to: &FsPath) -> windows::core::Result<()> {
    let params = COPYFILE2_EXTENDED_PARAMETERS { dwSize: size_of::<COPYFILE2_EXTENDED_PARAMETERS>() as u32, dwCopyFlags: COPY_FILE_FAIL_IF_EXISTS, ..Default::default() };
    unsafe { CopyFile2(PCWSTR(wide(from).as_ptr()), PCWSTR(wide(to).as_ptr()), Some(&params)) }
}

fn quick(job: &Job, mut files: Vec<(usize, FsPath, FsPath, u64)>, across: bool) -> impl Iterator<Item = (usize, FsPath, FsPath)> {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
    if files.len() < QUICK_MIN {
        files.clear();
    }
    let done: Vec<AtomicBool> = files.iter().map(|_| AtomicBool::new(false)).collect();
    let next = AtomicUsize::new(0);
    if !files.is_empty() {
        std::thread::scope(|s| {
            for _ in 0..QUICK_THREADS {
                s.spawn(|| loop {
                    let k = next.fetch_add(1, Relaxed);
                    let Some((_, from, to, size)) = files.get(k) else { break };
                    if !job.pace_copy(*size) {
                        break;
                    }
                    if quick_copy(from, to).is_err() {
                        continue;
                    }
                    if across && delete_file(from).is_err() {
                        let _ = delete_file(to);
                        continue;
                    }
                    job.update(|p| {
                        p.items += 1;
                        p.bytes += size;
                    });
                    done[k].store(true, Relaxed);
                });
            }
        });
    }
    files.into_iter().zip(done).filter_map(|((i, from, to, _), ok)| ok.into_inner().then_some((i, from, to)))
}

#[derive(Default)]
struct Ancestors {
    of: Option<FsPath>,
    folders: Vec<(FsPath, (u64, u64))>,
}

pub(crate) struct Engine<'a> {
    bin: bool,
    job: &'a Job,
    done: Pairs,
    failed: usize,
    first: Option<String>,
    first_code: Option<i64>,
    fatal: bool,
    elevate: bool,
    dirs: Vec<FsPath>,
    limit: Option<(Vec<u8>, Option<u64>)>,
    make_link: MakeLink<'a>,
    elevate_links: ElevateLinks<'a>,
    recycle: &'a dyn Recycle,
    pending_state: Option<std::path::PathBuf>,
    replacement_stage: Option<LinkStage>,
    files: flit_platform::replay::FileSystem,
    ancestors: Ancestors,
    #[cfg(test)]
    fail_after_chunk: Option<fn(u64) -> Option<WIN32_ERROR>>,
}

impl<'a> Engine<'a> {
    pub(crate) fn new(job: &'a Job) -> Self {
        Self {
            bin: false,
            job,
            done: Vec::new(),
            failed: 0,
            first: None,
            first_code: None,
            fatal: false,
            elevate: false,
            dirs: Vec::new(),
            limit: None,
            make_link: &crate::links::create,
            elevate_links: &crate::links::elevated,
            recycle: &SystemRecycle,
            pending_state: pending_state(),
            replacement_stage: None,
            files: undo_fs(),
            ancestors: Ancestors::default(),
            #[cfg(test)]
            fail_after_chunk: None,
        }
    }

    fn stopped(&self) -> bool {
        self.fatal || self.elevate || self.job.cancelled()
    }

    fn touch(&mut self, dir: Option<FsPath>) {
        if let Some(d) = dir.filter(|d| !self.dirs.iter().any(|k| same(k, d))) {
            self.dirs.push(d);
        }
    }

    fn fail(&mut self, path: &FsPath, e: &windows::core::Error, top: bool) {
        let c = code(e);
        if top && c == ERROR_ACCESS_DENIED {
            self.elevate = true;
            return;
        }
        if matches!(c, ERROR_DISK_FULL | ERROR_HANDLE_DISK_FULL) {
            self.fatal = true;
        }
        self.noted(Some(i64::from(e.code().0)), format!("{}: {}", path.display(), reason(path, e)));
    }

    fn note(&mut self, msg: String) {
        self.noted(None, msg);
    }

    fn noted(&mut self, code: Option<i64>, msg: String) {
        self.failed += 1;
        if self.first.is_none() {
            self.first = Some(msg);
            self.first_code = code;
        }
    }

    fn left_staged(&mut self, original: &FsPath, saved: &FsPath, error: &windows::core::Error) {
        self.first = Some(tr_en!(S::ErrorsOpsSavedFile, original = original.display(), saved = saved.display(), error = reason(saved, error)));
        self.failed += 1;
    }

    fn trouble(&mut self, path: &FsPath, e: &windows::core::Error, top: bool) -> bool {
        if self.job.cancelled() {
            return false;
        }
        let c = code(e);
        if !self.job.asks_failures() || (top && c == ERROR_ACCESS_DENIED) {
            self.fail(path, e, top);
            return false;
        }
        let fatal = matches!(c, ERROR_DISK_FULL | ERROR_HANDLE_DISK_FULL);
        let error = reason(path, e);
        match self.job.fail(Failure { path: path.clone(), error: error.clone().into(), fatal }) {
            Some(Recover::Retry) => true,
            Some(Recover::Skip) => {
                self.fatal |= fatal;
                self.noted(Some(i64::from(e.code().0)), format!("{}: {}", path.display(), error));
                false
            }
            None => false,
        }
    }

    fn error(&self) -> Option<PlatformError> {
        if self.job.cancelled() && self.first.is_none() {
            return Some(PlatformError::cancelled(ERROR_CANCELLED.0 as i64, S::ErrorsEngineCancelled.en()));
        }
        let first = self.first.clone()?;
        Some(crate::win_error(self.first_code.unwrap_or(-1), if self.failed > 1 { tr_en!(S::ErrorsEngineFailed, count = self.failed, error = first) } else { first }))
    }

    fn running(&self, total: Tally) {
        self.job.update(|p| {
            p.stage = Stage::Running;
            p.total_items = total.entries;
            p.total_bytes = total.bytes;
        });
    }

    fn tally(&self, dir: &FsPath, t: &mut Tally) {
        let Ok(l) = children(dir) else { return };
        for i in 0..l.len() as u32 {
            if self.job.cancelled() {
                return;
            }
            let m = l.entries[i as usize].meta();
            t.entries += 1;
            if is_dir_link(&m) {
                t.links = true;
            } else if is_dir(&m) {
                self.tally(&dir.join(l.name(i)), t);
            } else {
                t.bytes += m.size;
            }
        }
    }

    fn measure(&self, item: &FsPath, m: &Meta, deep: bool, total: &mut Tally) -> bool {
        total.entries += 1;
        total.bytes += if is_dir(m) { 0 } else { m.size };
        if !deep || !is_dir(m) {
            return true;
        }
        let mut t = Tally { links: is_dir_link(m), ..Default::default() };
        if !t.links {
            self.tally(item, &mut t);
        }
        total.entries += t.entries;
        total.bytes += t.bytes;
        !t.links
    }

    pub(crate) fn room(&mut self, dest: &FsPath, need: u64) -> bool {
        let free = match self.job.room(dest, need, || free_space(dest)) {
            Ok(()) => return true,
            Err(None) => return false,
            Err(Some(free)) => free,
        };
        let (mut needed, mut available) = (String::new(), String::new());
        flit_core::fmt::size(&mut needed, need);
        flit_core::fmt::size(&mut available, free);
        self.note(tr_en!(S::ErrorsEngineNoRoom, folder = dest.display(), need = needed, free = available));
        false
    }

    fn size_limit(&mut self, dst: &FsPath) -> Option<u64> {
        let root = dst.root_bytes();
        match &self.limit {
            Some((r, l)) if r.as_slice() == root => *l,
            _ => {
                let l = volume_file_system(dst).and_then(|fs| limits::max_file_size(&fs));
                self.limit = Some((root.to_vec(), l));
                l
            }
        }
    }

    fn ask(&self, src: &FsPath, from: Meta, dst: &FsPath) -> Option<Resolve> {
        let to = stat(dst).unwrap_or_default();
        let choice = self.job.resolve(Conflict { source: src.clone(), target: dst.clone(), from, to })?;
        Some(if choice == Resolve::Replace && (is_dir(&from) != is_dir(&to) || is_dir_link(&from)) { Resolve::KeepBoth } else { choice })
    }

    fn chunk(&self) -> Chunk<'a> {
        Chunk {
            job: self.job,
            base: self.job.progress().bytes,
            #[cfg(test)]
            fail_after_chunk: self.fail_after_chunk,
            #[cfg(test)]
            failure: Default::default(),
        }
    }

    pub(crate) fn copy_file(&self, from: &FsPath, to: &FsPath, size: u64) -> windows::core::Result<()> {
        copy_file(from, to, size, &self.chunk())
    }

    fn identity(&self, path: &FsPath) -> Option<(u64, u64)> {
        (self.files.stamp)(path).ok().map(|(stamp, _)| (stamp.device, stamp.file))
    }

    fn stage_beside(&mut self, dst: &FsPath) -> windows::core::Result<LinkStage> {
        match self.replacement_stage.take() {
            Some(stage) if stage.dir.parent() == dst.parent() => Ok(stage),
            _ => LinkStage::new(dst, LinkKind::Hard, false, self.pending_state.as_deref()),
        }
    }

    fn same_entry(&mut self, src: &FsPath, dst: &FsPath) -> bool {
        if !same_name(src.file_name(), dst.file_name()) {
            return false;
        }
        let Ok(stage) = self.stage_beside(dst) else { return false };
        let shared = src.parent().is_some_and(|dir| open_object(&dir.join(stage.dir.file_name())).is_ok());
        self.replacement_stage = Some(stage);
        shared
    }

    fn same_folder(&self, src: &FsPath, dst: &FsPath, removes: bool) -> bool {
        let known = self.identity(src).zip(resolved(dst).and_then(|dst| self.identity(&dst))).map(|(a, b)| a == b);
        if known == Some(false) && !removes {
            return false;
        }
        match LinkStage::new(&dst.join(b"probe"), LinkKind::Hard, false, None) {
            Ok(probe) => open_object(&src.join(probe.dir.file_name())).is_ok(),
            Err(_) => known != Some(false),
        }
    }

    fn holds(&mut self, src: &FsPath, dst: &FsPath) -> bool {
        let Some(id) = self.identity(src) else { return false };
        if self.ancestors.of.as_ref() != Some(dst) {
            let existing = std::iter::successors(Some(dst.clone()), FsPath::parent).find_map(|path| resolved(&path));
            let above = std::iter::successors(existing, FsPath::parent).filter_map(|path| Some((path.clone(), self.identity(&path)?))).collect();
            self.ancestors = Ancestors { of: Some(dst.clone()), folders: above };
        }
        self.ancestors.folders.iter().any(|(path, above)| *above == id && self.same_folder(src, path, false))
    }

    fn replace_file(&mut self, src: &FsPath, dst: &FsPath, size: u64, mode: Mode) -> windows::core::Result<()> {
        let chunk = self.chunk();
        self.replace_staged(src, dst, mode, |stage| copy_file(src, stage, size, &chunk))
    }

    fn replace_staged(&mut self, src: &FsPath, dst: &FsPath, mode: Mode, copy: impl FnOnce(&FsPath) -> windows::core::Result<()>) -> windows::core::Result<()> {
        let mut stage = self.stage_beside(dst)?;
        if mode != Mode::Move {
            stage.made = true;
            if let Err(error) = copy(&stage.path) {
                if matches!(code(&error), ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS) {
                    stage.made = false;
                }
                return Err(error);
            }
        }
        if self.job.cancelled() {
            return Err(ERROR_CANCELLED.to_hresult().into());
        }
        let placed_stamp = (mode == Mode::Across).then(|| undo_stamp(&stage.path).ok()).flatten();

        let recycled = self.recycle.direct(dst);
        let backup_record = if recycled.is_none() {
            if self.job.cancelled() {
                return Err(ERROR_CANCELLED.to_hresult().into());
            }
            let stamp = match (self.files.stamp)(dst) {
                Ok((stamp, _)) => Some(stamp),
                Err(error) if error.kind() == std::io::ErrorKind::Unsupported => None,
                Err(error) => return Err(error.into()),
            };
            let attrs = unsafe { GetFileAttributesW(PCWSTR(wide(dst).as_ptr())) };
            if attrs == INVALID_FILE_ATTRIBUTES {
                return Err(windows::core::Error::from_thread());
            }
            let aside = |from: &FsPath, to: &FsPath| move_file(from, to, MOVE_FILE_FLAGS(0)).map_err(io_error);
            Some(match stamp {
                Some(stamp) => {
                    let state = self.pending_state.as_deref().ok_or(ERROR_PATH_NOT_FOUND.to_hresult())?;
                    let (path, record) = flit_platform::pending::stage_delete(state, dst, stamp, attrs & FILE_ATTRIBUTE_HIDDEN.0 != 0, aside)?;
                    (path, Some(record))
                }
                None => (flit_platform::pending::set_aside(dst, aside)?, None),
            })
        } else {
            None
        };
        let saved = recycled.as_ref().or_else(|| backup_record.as_ref().map(|(path, _)| path)).ok_or(ERROR_INVALID_DATA.to_hresult())?;
        let restore_old = || {
            if let Some(backup) = &recycled {
                self.recycle.restore(backup, dst)
            } else {
                move_file(saved, dst, MOVE_FILE_FLAGS(0)).is_ok()
            }
        };
        let source_gone = if mode == Mode::Across { open_object(src).err() } else { None };
        let placed = if let Some(error) = source_gone {
            Err(error)
        } else if mode == Mode::Move {
            move_file(src, dst, MOVE_FILE_FLAGS(0))
        } else {
            stage.place(dst, false)
        };
        if let Err(error) = placed {
            if restore_old() {
                if let Some((_, Some(record))) = backup_record {
                    record.finish();
                }
            } else {
                self.left_staged(dst, saved, &error);
                self.job.replaced(dst.clone(), recycled);
                self.fatal = true;
            }
            return Err(error);
        }
        if mode == Mode::Across {
            let source_is_new = placed_stamp.is_some_and(|(new, _)| self.identity(src) == Some((new.device, new.file)));
            let removed = if source_is_new { Err(ERROR_FILE_EXISTS.to_hresult().into()) } else { delete_file(src) };
            if let Err(error) = removed {
                let displaced = placed_stamp.is_some_and(|stamp| undo_stamp(dst).is_ok_and(|current| current == stamp)) && move_file(dst, &stage.path, MOVE_FILE_FLAGS(0)).is_ok();
                stage.made = displaced;
                if displaced && restore_old() {
                    if let Some((_, Some(record))) = backup_record {
                        record.finish();
                    }
                } else {
                    self.left_staged(dst, saved, &error);
                    self.job.replaced(dst.clone(), recycled);
                    self.fatal = true;
                }
                return Err(error);
            }
        }
        if mode == Mode::Move {
            self.job.update(|p| p.items += 1);
        }
        let clean = if let Some((old, record)) = backup_record {
            unprotect(&old);
            match delete_file(&old) {
                Ok(()) => {
                    if let Some(record) = record {
                        record.finish();
                    }
                    true
                }
                Err(error) => {
                    self.left_staged(dst, &old, &error);
                    false
                }
            }
        } else {
            true
        };
        if clean {
            self.replacement_stage = Some(stage);
        }
        self.job.replaced(dst.clone(), recycled);
        Ok(())
    }

    fn skip(&self, m: &Meta) {
        self.job.update(|p| {
            p.items += 1;
            p.bytes += if is_dir(m) { 0 } else { m.size };
        });
    }

    fn transfer(&mut self, src: &FsPath, mut dst: FsPath, m: Meta, mode: Mode, top: bool) -> Res {
        if self.stopped() || src.as_bytes() == dst.as_bytes() || (mode != Mode::Move && same(src, &dst)) {
            return Res::Nothing;
        }
        let dir = is_dir(&m);
        if dir && inside(&dst, src) {
            self.note(tr_en!(S::ErrorsEngineInside, path = src.display()));
            return Res::Nothing;
        }
        if mode != Mode::Move && is_dir_link(&m) {
            self.note(tr_en!(S::ErrorsEngineLinkSkipped, path = src.display()));
            return Res::Nothing;
        }
        if dir && top && mode != Mode::Move && dst.parent().is_some_and(|parent| self.holds(src, &parent)) {
            self.note(tr_en!(S::ErrorsEngineInside, path = src.display()));
            return Res::Nothing;
        }
        if !dir && mode != Mode::Move {
            if let Some(limit) = self.size_limit(&dst).filter(|&l| limits::exceeds(m.size, Some(l))) {
                let unasked = self.job.ctl().policy().is_some();
                if self.job.resolve(limits::over_limit(src, &dst, m.size, limit)).is_some() {
                    self.skip(&m);
                }
                if unasked {
                    let mut most = String::new();
                    flit_core::fmt::size(&mut most, limit);
                    self.note(tr_en!(S::ErrorsOpsExtraOverLimit, path = src.display(), limit = most));
                }
                return Res::Nothing;
            }
        }
        let group = top && self.job.has_companions(src);
        let (mut replace, mut retried) = (false, false);
        loop {
            let occupied = group && !replace && !src.same_in_any_case(&dst) && exists(&dst);
            if !occupied && group {
                if let Some(error) = self.job.companion_collision(src, &dst) {
                    self.note(error);
                    return Res::Nothing;
                }
            }
            if replace {
                match self.replace_file(src, &dst, m.size, mode) {
                    Ok(()) => return Res::Whole(dst),
                    Err(e) if !self.stopped() && mode == Mode::Move && code(&e) == ERROR_NOT_SAME_DEVICE => return self.transfer(src, dst, m, Mode::Across, top),
                    Err(e) if !self.stopped() && self.trouble(src, &e, false) => continue,
                    Err(_) => return Res::Nothing,
                }
            }
            let tried = if occupied {
                Err(ERROR_ALREADY_EXISTS.into())
            } else {
                let _group = self.job.defer_companion_cancellation(src);
                match mode {
                    Mode::Move => move_file(src, &dst, MOVE_FILE_FLAGS(0)),
                    _ if dir => create_dir(&dst, src),
                    _ => self.copy_file(src, &dst, m.size),
                }
            };
            let Err(e) = tried else { break };
            if self.job.cancelled() {
                return Res::Nothing;
            }
            let c = code(&e);
            if mode == Mode::Move && c == ERROR_NOT_SAME_DEVICE {
                return self.transfer(src, dst, m, Mode::Across, top);
            }
            if c == ERROR_PATH_NOT_FOUND && mode != Mode::Copy && !retried && exists(src) && make_parents(&dst) {
                retried = true;
                continue;
            }
            let taken = matches!(c, ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS) || !src.same_in_any_case(&dst);
            if taken && exists(&dst) {
                match self.ask(src, m, &dst) {
                    Some(Resolve::KeepBoth) => dst = free_name(&dst, dir),
                    Some(Resolve::Replace) => {
                        let same = if dir { self.same_folder(src, &dst, mode == Mode::Across) } else { self.same_entry(src, &dst) };
                        if same {
                            self.note(tr_en!(S::ErrorsEngineSameItem, path = src.display()));
                            return Res::Nothing;
                        }
                        if !dir {
                            replace = true;
                            continue;
                        }
                        if (top || stat(&dst).is_some_and(|m| is_dir_link(&m))) && self.holds(src, &dst) {
                            self.note(tr_en!(S::ErrorsEngineInside, path = src.display()));
                            return Res::Nothing;
                        }
                        return self.merge(src, &dst, mode);
                    }
                    Some(Resolve::Skip | Resolve::SkipSame | Resolve::ReplaceOlder) => {
                        self.skip(&m);
                        return Res::Nothing;
                    }
                    None => return Res::Nothing,
                }
                continue;
            }
            if self.trouble(src, &e, top && !group) {
                continue;
            }
            return Res::Nothing;
        }
        let _group = self.job.defer_companion_cancellation(src);
        match (mode, dir) {
            (Mode::Move, _) => {
                self.job.update(|p| p.items += 1);
                Res::Whole(dst)
            }
            (Mode::Across, false) => loop {
                match delete_file(src) {
                    Ok(()) => break Res::Whole(dst),
                    Err(e) if self.trouble(src, &e, top && !group) => {}
                    Err(_) => {
                        let _ = delete_file(&dst);
                        break Res::Nothing;
                    }
                }
            },
            (_, false) => Res::Whole(dst),
            (_, true) => {
                self.job.update(|p| p.items += 1);
                self.children(src, &dst, mode).placed(mode, dst, || remove_dir(src).is_ok())
            }
        }
    }

    fn merge(&mut self, src: &FsPath, dst: &FsPath, mode: Mode) -> Res {
        self.children(src, dst, mode).merged(mode, || {
            let _ = remove_dir(src);
        })
    }

    fn children(&mut self, src: &FsPath, dst: &FsPath, mode: Mode) -> Children {
        let mut out = Children::default();
        let l = match children(src) {
            Ok(l) => l,
            Err(e) => {
                self.note(tr_en!(S::ErrorsEngineUnreadable, path = src.display(), code = e.code));
                out.skip();
                return out;
            }
        };
        let files = match mode {
            Mode::Move => Vec::new(),
            _ => l
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| !is_dir(&entry.meta()) && entry.size <= QUICK_MAX)
                .map(|(i, entry)| {
                    let name = l.name(i as u32);
                    (i, src.join(name), dst.join(name), entry.size)
                })
                .collect(),
        };
        let mut copied = quick(self.job, files, mode == Mode::Across).peekable();
        for i in 0..l.len() as u32 {
            if self.stopped() {
                out.skip();
                for (_, from, to) in copied {
                    out.add(from, Res::Whole(to));
                }
                break;
            }
            if let Some((_, from, to)) = copied.next_if(|(k, ..)| *k == i as usize) {
                out.add(from, Res::Whole(to));
                continue;
            }
            let name = l.name(i);
            let s = src.join(name);
            let result = self.transfer(&s, dst.join(name), l.entries[i as usize].meta(), mode, false);
            out.add(s, result);
        }
        out
    }

    fn stat_all<'b>(&mut self, items: impl IntoIterator<Item = &'b FsPath>) -> Vec<Option<Meta>> {
        items
            .into_iter()
            .map(|p| {
                let m = stat(p);
                if m.is_none() {
                    self.note(tr_en!(S::ErrorsEngineGone, path = p.display()));
                }
                m
            })
            .collect()
    }

    fn offer_elevation(&mut self, item: &FsPath) -> bool {
        if !self.job.asks_failures() || self.job.cancelled() {
            return false;
        }
        match self.job.fail(Failure { path: item.clone(), error: OpError::new(PlatformErrorKind::SymlinkPrivilege, S::ErrorsEngineSymlinkPrivilege.en()), fatal: false }) {
            Some(Recover::Retry) => !self.job.cancelled(),
            Some(_) => false,
            None => {
                self.job.ctl().cancel();
                false
            }
        }
    }

    fn place_stage(&mut self, stage: &mut LinkStage, dst: &FsPath, replace: bool) -> windows::core::Result<()> {
        let backup = if replace { self.recycle.direct(dst) } else { None };
        if let Err(error) = stage.place(dst, replace && backup.is_none()) {
            if let Some(backup) = backup.filter(|backup| !self.recycle.restore(backup, dst)) {
                self.left_staged(dst, &backup, &error);
                self.job.replaced(dst.clone(), Some(backup));
                self.fatal = true;
            }
            return Err(error);
        }
        if replace {
            self.job.replaced(dst.clone(), backup);
        }
        Ok(())
    }

    fn place_link(&mut self, mut waiting: Waiting) {
        loop {
            if self.stopped() {
                return;
            }
            match self.place_stage(&mut waiting.stage, &waiting.dst, waiting.replace) {
                Ok(()) => {
                    self.done.push((waiting.item, waiting.dst));
                    self.job.update(|p| p.items += 1);
                    return;
                }
                Err(_) if self.fatal => return,
                Err(error) => {
                    let code = code(&error);
                    if matches!(code, ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS) && !waiting.replace {
                        match self.ask(&waiting.item, waiting.meta, &waiting.dst) {
                            Some(Resolve::KeepBoth) => waiting.dst = free_name(&waiting.dst, waiting.dir),
                            Some(Resolve::Replace) if !waiting.dir && stat(&waiting.dst).is_some_and(|m| !is_dir(&m)) => waiting.replace = true,
                            _ => return,
                        }
                    } else if !self.trouble(&waiting.dst, &error, false) {
                        return;
                    }
                }
            }
        }
    }

    fn elevated_links(&mut self, waiting: Vec<Waiting>) {
        if waiting.is_empty() || self.stopped() {
            return;
        }
        let pairs: Pairs = waiting.iter().map(|w| (w.item.clone(), w.stage.path.clone())).collect();
        let result = (self.elevate_links)(&pairs);
        for mut waiting in waiting {
            if stat(&waiting.stage.path).is_some() {
                waiting.stage.made = true;
                self.place_link(waiting);
                continue;
            }
            match &result {
                Err(error) if !matches!(code(error), ERROR_CANCELLED | ERROR_PRIVILEGE_NOT_HELD) => self.noted(Some(code(error).0 as i64), format!("{}: {}", waiting.dst.display(), reason(&waiting.dst, error))),
                _ => self.noted(Some(ERROR_PRIVILEGE_NOT_HELD.0 as i64), S::ErrorsEngineSymlinkPrivilege.en().to_owned()),
            }
        }
    }

    fn links(&mut self, items: &[FsPath], dest: &FsPath, kind: LinkKind) -> Option<FileOp> {
        self.running(Tally { entries: items.len() as u64, ..Default::default() });
        self.touch(Some(dest.clone()));
        let mut elevation = None;
        let mut waiting = Vec::new();
        for item in items {
            if self.stopped() {
                break;
            }
            let Some(meta) = link_stat(item) else {
                self.note(tr_en!(S::ErrorsEngineMissing, path = item.display()));
                continue;
            };
            let name = link_name(item, kind);
            let mut dst = dest.join(&name);
            let dir = is_dir(&meta) && kind != LinkKind::Shortcut;
            let output_meta = Meta { attrs: if kind == LinkKind::Shortcut { meta.attrs & !attr::DIR } else { meta.attrs }, ..meta };
            let mut replace = false;
            if exists(&dst) {
                match self.ask(item, output_meta, &dst) {
                    Some(Resolve::KeepBoth) => dst = free_name(&dst, dir),
                    Some(Resolve::Replace) if !dir && stat(&dst).is_some_and(|m| !is_dir(&m)) => replace = true,
                    Some(Resolve::Replace) => dst = free_name(&dst, dir),
                    Some(_) => {
                        self.job.update(|p| p.items += 1);
                        continue;
                    }
                    None => break,
                }
            }
            loop {
                if self.job.cancelled() {
                    break;
                }
                let mut stage = match LinkStage::new(&dst, kind, dir, self.pending_state.as_deref()) {
                    Ok(stage) => stage,
                    Err(error) if self.trouble(&dst, &error, false) => continue,
                    Err(_) => break,
                };
                let created = if kind == LinkKind::Symbolic && elevation == Some(true) { Err(ERROR_PRIVILEGE_NOT_HELD.to_hresult().into()) } else { (self.make_link)(kind, item, &stage.path) };
                if let Err(error) = &created {
                    if kind == LinkKind::Symbolic && code(error) == ERROR_PRIVILEGE_NOT_HELD {
                        if elevation.is_none() {
                            elevation = Some(self.offer_elevation(item));
                        }
                        if elevation == Some(true) {
                            waiting.push(Waiting { item: item.clone(), dst, replace, stage, meta: output_meta, dir });
                        } else if !self.job.cancelled() {
                            self.noted(Some(ERROR_PRIVILEGE_NOT_HELD.0 as i64), S::ErrorsEngineSymlinkPrivilege.en().to_owned());
                        }
                        break;
                    }
                }
                let made = created.and_then(|()| {
                    stage.made = true;
                    if self.job.cancelled() {
                        return Err(ERROR_CANCELLED.to_hresult().into());
                    }
                    self.place_stage(&mut stage, &dst, replace)
                });
                if let Err(error) = made {
                    if self.fatal {
                        break;
                    }
                    let code = code(&error);
                    if matches!(code, ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS) && !replace {
                        match self.ask(item, output_meta, &dst) {
                            Some(Resolve::KeepBoth) => {
                                dst = free_name(&dst, dir);
                                continue;
                            }
                            Some(Resolve::Replace) if !dir && stat(&dst).is_some_and(|m| !is_dir(&m)) => {
                                replace = true;
                                continue;
                            }
                            _ => break,
                        }
                    }
                    if code == ERROR_CANCELLED {
                        self.job.ctl().cancel();
                    } else if self.trouble(&dst, &error, false) {
                        continue;
                    }
                    break;
                }
                self.done.push((item.clone(), dst));
                self.job.update(|p| p.items += 1);
                break;
            }
        }
        self.elevated_links(waiting);
        None
    }

    fn keep_group(&mut self, source: &FsPath, result: Res, mode: Mode) {
        let companions = result.record_group(source, &mut self.done, self.job);
        if companions.is_empty() {
            return;
        }
        let job = Job::detached(Resolve::Skip);
        let mut engine = Engine::new(&job);
        for (from, to) in companions {
            engine.touch(from.parent());
            engine.touch(to.parent());
            let Some(meta) = stat(&from) else {
                engine.fail(&from, &ERROR_FILE_NOT_FOUND.into(), false);
                continue;
            };
            let result = engine.transfer(&from, to.clone(), meta, mode, false);
            if matches!(result, Res::Nothing) && exists(&to) {
                engine.note(flit_platform::companion_collision(&to));
            }
            result.record(from, &mut engine.done);
        }
        engine.notify();
        if let Some(error) = engine.error() {
            self.note(error.to_string());
        }
        self.done.extend(engine.done);
    }

    fn copy(&mut self, items: &[FsPath], dest: &FsPath) -> Option<FileOp> {
        self.job.update(|p| p.stage = Stage::Preparing);
        let metas = self.stat_all(items);
        let mut total = Tally::default();
        let native: Vec<bool> = items.iter().zip(&metas).map(|(p, m)| m.is_none_or(|m| self.measure(p, &m, true, &mut total))).collect();
        self.job.set_copy_limit_available(native.iter().zip(&metas).any(|(&supported, meta)| supported && meta.is_some()));
        if !self.room(dest, total.bytes) {
            return None;
        }
        if !self.job.preflight_conflicts(|| {
            let items = items.iter().zip(&native).filter(|(_, supported)| **supported).map(|(item, _)| item.clone()).collect();
            flit_platform::conflicts::collect(&crate::NtFs, &FileOp::Copy { items, dest: dest.clone() }, self.job.ctl())
        }) {
            return None;
        }
        self.running(total);
        self.touch(Some(dest.clone()));
        let mut shell = Vec::new();
        let files = if self.job.has_companion_groups() || items.len() < QUICK_MIN {
            Vec::new()
        } else {
            items
                .iter()
                .enumerate()
                .filter_map(|(k, item)| {
                    let meta = metas[k]?;
                    (native[k] && !is_dir(&meta) && meta.size <= QUICK_MAX && !item.parent().is_some_and(|p| same(&p, dest))).then(|| (k, item.clone(), dest.join(item.file_name()), meta.size))
                })
                .collect()
        };
        let mut copied = quick(self.job, files, false).peekable();
        for (k, item) in items.iter().enumerate() {
            if self.stopped() {
                self.done.extend(copied.map(|(_, from, to)| (from, to)));
                break;
            }
            let Some(m) = metas[k] else { continue };
            if let Some((_, from, to)) = copied.next_if(|(i, ..)| *i == k) {
                self.done.push((from, to));
                continue;
            }
            if !native[k] {
                shell.push(item.clone());
                continue;
            }
            let dup = item.parent().is_some_and(|p| same(&p, dest));
            let dst = if dup { copy_name(item, dest, is_dir(&m)) } else { dest.join(item.file_name()) };
            let r = self.transfer(item, dst, m, Mode::Copy, true);
            self.keep_group(item, r, Mode::Copy);
            if self.elevate {
                self.elevate = false;
                if self.job.has_companion_groups() {
                    shell.push(item.clone());
                } else {
                    let mut start = k;
                    for (completed, from, to) in copied {
                        self.done.push((from, to));
                        shell.extend_from_slice(&items[start..completed]);
                        start = completed + 1;
                    }
                    shell.extend_from_slice(&items[start..]);
                    break;
                }
            }
        }
        (!shell.is_empty()).then(|| FileOp::Copy { items: shell, dest: dest.clone() })
    }

    fn moves(&mut self, pairs: &[(FsPath, FsPath)]) -> Option<FileOp> {
        self.job.update(|p| p.stage = Stage::Preparing);
        let metas = self.stat_all(pairs.iter().map(|(from, _)| from));
        let mut total = Tally::default();
        let across = |(f, t): &(FsPath, FsPath)| !f.root_bytes().eq_ignore_ascii_case(t.root_bytes());
        let mut far = Tally::default();
        let native: Vec<bool> = pairs.iter().zip(&metas).map(|(pair, m)| m.is_none_or(|m| if across(pair) { self.measure(&pair.0, &m, true, &mut far) } else { self.measure(&pair.0, &m, false, &mut total) })).collect();
        self.job.set_copy_limit_available(native.iter().zip(&metas).any(|(&supported, meta)| supported && meta.is_some()));
        let far_dest = pairs.iter().find(|p| across(p)).and_then(|(_, to)| to.parent());
        if far_dest.is_some_and(|d| !self.room(&d, far.bytes)) {
            return None;
        }
        total.entries += far.entries;
        total.bytes += far.bytes;
        if !self.job.preflight_conflicts(|| {
            let pairs = pairs.iter().zip(&native).filter(|(_, supported)| **supported).map(|(pair, _)| pair.clone()).collect();
            flit_platform::conflicts::collect(&crate::NtFs, &FileOp::MoveTo(pairs), self.job.ctl())
        }) {
            return None;
        }
        self.running(total);
        let mut shell = Vec::new();
        for (k, (from, to)) in pairs.iter().enumerate() {
            if self.stopped() {
                break;
            }
            let Some(m) = metas[k] else { continue };
            self.touch(from.parent());
            self.touch(to.parent());
            if !native[k] {
                shell.push((from.clone(), to.clone()));
                continue;
            }
            let r = self.transfer(from, to.clone(), m, Mode::Move, true);
            self.keep_group(from, r, Mode::Move);
            if self.elevate {
                self.elevate = false;
                if self.job.has_companion_groups() {
                    shell.push((from.clone(), to.clone()));
                } else {
                    shell.extend(pairs[k..].iter().cloned());
                    break;
                }
            }
        }
        (!shell.is_empty()).then_some(FileOp::MoveTo(shell))
    }

    fn rename(&mut self, item: &FsPath, name: &[u8]) -> Option<FileOp> {
        let Some(dir) = item.parent() else { return Some(FileOp::Rename { item: item.clone(), name: name.to_vec() }) };
        let to = dir.join(name);
        self.touch(Some(dir));
        match move_file(item, &to, MOVE_FILE_FLAGS(0)) {
            Ok(()) => self.done.push((item.clone(), to)),
            Err(_) if exists(&to) && !item.same_in_any_case(&to) => self.note(tr_en!(S::ErrorsEngineExists, name = flit_core::name::display(name))),
            Err(e) if code(&e) == ERROR_ACCESS_DENIED => return Some(FileOp::Rename { item: item.clone(), name: name.to_vec() }),
            Err(e) => self.fail(item, &e, false),
        }
        None
    }

    pub(crate) fn delete_payloads(items: Vec<(FsPath, Meta)>, job: &'a Job) -> flit_platform::OpOutcome {
        let mut engine = Self { bin: true, ..Engine::new(job) };
        job.update(|p| {
            p.stage = Stage::Running;
            p.total_items = items.len() as u64;
        });
        for (path, meta) in items {
            if engine.stopped() {
                break;
            }
            if engine.delete_tree(&path, &meta, false, None) {
                engine.done.push((path.clone(), path));
            }
        }
        flit_platform::OpOutcome { error: engine.error(), items: engine.done }
    }

    fn delete_tree(&mut self, p: &FsPath, m: &Meta, top: bool, inventory: Option<&flit_platform::pending::Inventory>) -> bool {
        if inventory.is_some_and(|list| !self.identity(p).is_some_and(|(device, file)| list.contains(p, device, file))) {
            self.note(format!("{}: {}", p.display(), flit_core::fmt::io_reason(&std::io::ErrorKind::WouldBlock.into())));
            return false;
        }
        if self.stopped() {
            return false;
        }
        let before = self.failed;
        if is_dir(m) && !is_dir_link(m) {
            let _guard = if self.bin {
                match crate::fs::hold_bin_directory(p) {
                    Ok(dir) => Some(dir),
                    Err(e) => {
                        self.fail(p, &e, false);
                        return false;
                    }
                }
            } else {
                None
            };
            let entries = if self.bin { crate::fs::bin_entries(p, self.job) } else { children(p) };
            match entries {
                Ok(l) => {
                    if self.bin {
                        self.job.update(|p| p.total_items += l.len() as u64);
                    }
                    for i in 0..l.len() as u32 {
                        if self.stopped() {
                            return false;
                        }
                        self.delete_tree(&p.join(l.name(i)), &l.entries[i as usize].meta(), false, inventory);
                    }
                }
                Err(e) => self.note(tr_en!(S::ErrorsEngineUnreadable, path = p.display(), code = e.code)),
            }
        }
        if self.stopped() {
            return false;
        }
        let gone = if is_dir(m) { remove_dir(p) } else { delete_file(p) };
        match gone {
            Ok(()) => {
                self.job.update(|q| {
                    q.items += 1;
                    q.bytes += if is_dir(m) { 0 } else { m.size };
                });
                true
            }
            Err(e) => {
                let explained = code(&e) == ERROR_DIR_NOT_EMPTY && self.failed > before;
                !explained && self.trouble(p, &e, top) && self.delete_tree(p, m, top, inventory)
            }
        }
    }

    fn delete(&mut self, items: &[FsPath], state: Option<&std::path::Path>) -> Option<FileOp> {
        self.job.update(|p| p.stage = Stage::Preparing);
        let metas = self.stat_all(items);
        let stages: Vec<_> = items
            .iter()
            .zip(&metas)
            .map(|(item, meta)| {
                let state = state?;
                let _ = meta.as_ref().filter(|_| !self.stopped())?;
                let (stamp, _) = (self.files.stamp)(item).ok()?;
                let attributes = unsafe { GetFileAttributesW(PCWSTR(wide(item).as_ptr())) };
                if attributes == INVALID_FILE_ATTRIBUTES {
                    return None;
                }
                let hidden = attributes & FILE_ATTRIBUTE_HIDDEN.0 != 0;
                let (path, record) = flit_platform::pending::stage_delete(state, item, stamp, hidden, |from, to| move_file(from, to, MOVE_FILE_FLAGS(0)).map_err(io_error)).ok()?;
                if !record.matches_path(&path, self.files) && move_file(&path, item, MOVE_FILE_FLAGS(0)).is_ok() {
                    record.finish();
                    return None;
                }
                let _ = set_hidden(&path, true);
                self.touch(item.parent());
                Some((path, record, hidden))
            })
            .collect();
        let mut total = Tally::default();
        for ((p, m), stage) in items.iter().zip(&metas).zip(&stages) {
            if let Some(m) = m {
                self.measure(stage.as_ref().map_or(p, |(staged, _, _)| staged), m, true, &mut total);
            }
        }
        self.running(total);
        let mut rest = Vec::new();
        for ((item, meta), stage) in items.iter().zip(metas).zip(stages) {
            let Some(m) = meta else { continue };
            let mut deleted = false;
            let mut original_available = true;
            if let Some((path, record, hidden)) = stage {
                use flit_platform::pending::Preparation;
                match record.prepare(&path, is_dir(&m) && !is_dir_link(&m), self.files, || self.stopped()) {
                    Ok(Preparation::Skipped) => {}
                    Ok(Preparation::Ready(inventory)) => deleted = self.delete_tree(&path, &m, true, inventory.as_ref()),
                    Err(error) if !self.stopped() => {
                        original_available = false;
                        let reason = flit_platform::pending::inventory_error(&error, flit_core::i18n::lang()).unwrap_or_else(|| flit_core::fmt::io_reason(&error).to_string());
                        self.note(format!("{}: {reason}", item.display()));
                    }
                    Err(_) => {}
                }
                if deleted {
                    record.finish();
                } else {
                    record.keep();
                    let restored = if record.matches_path(&path, self.files) { move_file(&path, item, MOVE_FILE_FLAGS(0)) } else { Err(ERROR_INVALID_DATA.to_hresult().into()) };
                    match restored {
                        Ok(()) => {
                            record.finish();
                            let _ = set_hidden(item, hidden);
                        }
                        Err(error) => {
                            original_available = false;
                            drop(record);
                            let _ = set_hidden(&path, false);
                            self.left_staged(item, &path, &error);
                        }
                    }
                }
            } else if !self.stopped() {
                self.touch(item.parent());
                let unidentified = (self.files.stamp)(item).is_err_and(|error| error.kind() == std::io::ErrorKind::Unsupported);
                if is_dir(&m) && !is_dir_link(&m) && !unidentified {
                    match flit_platform::pending::in_place(state, item, self.files, || self.stopped()) {
                        Ok((record, inventory)) => {
                            deleted = self.delete_tree(item, &m, true, Some(&inventory));
                            record.finish();
                        }
                        Err(error) if !self.stopped() => {
                            original_available = false;
                            let reason = flit_platform::pending::inventory_error(&error, flit_core::i18n::lang()).unwrap_or_else(|| flit_core::fmt::io_reason(&error).to_string());
                            self.note(format!("{}: {reason}", item.display()));
                        }
                        Err(_) => {}
                    }
                } else {
                    deleted = self.delete_tree(item, &m, true, None);
                }
            }
            if deleted {
                self.done.push((item.clone(), item.clone()));
            } else if self.elevate && !self.fatal && !self.job.cancelled() && original_available {
                rest.push(item.clone());
            }
        }
        (!rest.is_empty()).then_some(FileOp::Delete(rest))
    }

    fn flatten_dir(&mut self, root: &FsPath, dir: &FsPath) {
        let l = match children(dir) {
            Ok(l) => l,
            Err(e) => return self.note(tr_en!(S::ErrorsEngineUnreadable, path = dir.display(), code = e.code)),
        };
        for i in 0..l.len() as u32 {
            if self.stopped() {
                return;
            }
            let (name, m) = (l.name(i), l.entries[i as usize].meta());
            let s = dir.join(name);
            if is_dir(&m) && !is_dir_link(&m) {
                self.flatten_dir(root, &s);
                if remove_dir(&s).is_ok() {
                    self.job.update(|p| p.items += 1);
                }
            } else if same(dir, root) {
                self.skip(&m);
            } else {
                let r = self.transfer(&s, root.join(name), m, Mode::Move, false);
                r.record(s, &mut self.done);
            }
        }
    }

    fn flatten(&mut self, dirs: &[FsPath]) -> Option<FileOp> {
        self.job.update(|p| p.stage = Stage::Preparing);
        let mut total = Tally::default();
        for d in dirs {
            self.tally(d, &mut total);
        }
        self.running(total);
        for d in dirs {
            self.touch(Some(d.clone()));
            self.flatten_dir(d, d);
        }
        None
    }

    fn notify(&self) {
        for d in &self.dirs {
            let w = d.to_wide(false);
            unsafe { SHChangeNotify(SHCNE_UPDATEDIR, SHCNF_PATHW | SHCNF_FLUSHNOWAIT, Some(w.as_ptr().cast()), None) };
        }
    }
}

fn pending_state() -> Option<std::path::PathBuf> {
    #[cfg(test)]
    {
        Some(crate::test_temp().join(format!("flit-pending-state-{}", std::process::id())))
    }
    #[cfg(not(test))]
    {
        use flit_platform::ProfilePlatform;
        crate::Windows::state_dir()
    }
}

pub(crate) fn start_pending_recovery() {
    let Some(state) = pending_state() else { return };
    flit_platform::pending::start_recovery(move || recover_pending(&state, process_is_live), |error| tracing::warn!(?error, "Flit could not start pending-delete recovery"));
}

fn process_is_live(pid: u32) -> bool {
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
        Ok(handle) => {
            let handle = unsafe { OwnedHandle::from_raw_handle(handle.0) };
            unsafe { WaitForSingleObject(HANDLE(handle.as_raw_handle()), 0) != WAIT_OBJECT_0 }
        }
        Err(error) => code(&error) != ERROR_INVALID_PARAMETER,
    }
}

fn recover_pending(state: &std::path::Path, live: impl Fn(u32) -> bool) {
    flit_platform::pending::recover(
        state,
        live,
        undo_fs(),
        delete_pending,
        |staged, original, hidden| {
            move_file(staged, original, MOVE_FILE_FLAGS(0)).map_err(io_error)?;
            if let Err(error) = set_hidden(original, hidden) {
                tracing::warn!(?error, path = %original.display(), "Flit could not restore the hidden attribute");
            }
            Ok(())
        },
        |staged| set_hidden(staged, false).map_err(io_error),
    );
}

fn delete_pending(path: &FsPath) -> std::io::Result<()> {
    let fail = || std::io::Error::other("pending deletion was incomplete");
    if path.file_name().ends_with(b".flit-partial") {
        let children = undo_children(path)?;
        for child in &children {
            let m = stat(child).ok_or_else(fail)?;
            if !matches!(child.file_name(), b"link" | b"link.lnk" | b"new") || (is_dir(&m) && !is_dir_link(&m)) {
                return Err(fail());
            }
        }
        for child in children {
            delete_pending(&child)?;
        }
    }
    let m = stat(path).ok_or_else(fail)?;
    if is_dir(&m) { remove_dir(path) } else { delete_file(path) }.map_err(io_error)
}

pub(crate) fn undo_fs() -> flit_platform::replay::FileSystem {
    flit_platform::replay::FileSystem { stamp: undo_stamp, children: undo_children, mounted: |_, same_device| Ok(!same_device) }
}

pub(crate) fn native(op: &FileOp) -> bool {
    matches!(op, FileOp::Copy { .. } | FileOp::Move { .. } | FileOp::MoveTo(_) | FileOp::Rename { .. } | FileOp::Delete(_) | FileOp::Flatten(_) | FileOp::Link { .. } | FileOp::LinkAs { .. })
}

pub(crate) fn run(op: &FileOp, job: &Job) -> Outcome {
    run_with_recycler(op, job, &SystemRecycle)
}

pub(crate) fn run_with_recycler(op: &FileOp, job: &Job, recycle: &dyn Recycle) -> Outcome {
    let mut e = Engine { recycle, ..Engine::new(job) };
    let rest = match op {
        FileOp::Copy { items, dest } => e.copy(items, dest),
        FileOp::Move { items, dest } => e.moves(&items.iter().map(|i| (i.clone(), dest.join(i.file_name()))).collect::<Vec<_>>()),
        FileOp::MoveTo(pairs) => e.moves(pairs),
        FileOp::Rename { item, name } => e.rename(item, name),
        FileOp::Delete(items) => {
            let state = e.pending_state.clone();
            e.delete(items, state.as_deref())
        }
        FileOp::Flatten(dirs) => e.flatten(dirs),
        FileOp::Link { items, dest } => e.links(items, dest, LinkKind::Shortcut),
        FileOp::LinkAs { items, dest, kind } => e.links(items, dest, *kind),
        _ => Some(op.clone()),
    };
    e.notify();
    let rest = rest.filter(|_| !job.cancelled());
    Outcome { error: e.error(), items: e.done, rest }
}
