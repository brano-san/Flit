use flit_core::desktop_ini::DesktopIni;
use flit_core::listing::{attr, DirStats, Meta};
use flit_core::path::PathKind;
use flit_core::{FsError, FsErrorKind, FsPath, ListingBuilder};
use flit_platform::{Fs, SpaceEntry};
use std::cell::RefCell;
use std::mem::offset_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use windows::core::{PCWSTR, PWSTR};
use windows::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows::Wdk::Storage::FileSystem::{FileFullDirectoryInformation, FileIdBothDirectoryInformation, NtOpenFile, NtQueryDirectoryFile, FILE_DIRECTORY_FILE, FILE_FULL_DIR_INFORMATION, FILE_ID_BOTH_DIR_INFORMATION, FILE_OPEN_FOR_BACKUP_INTENT, FILE_SYNCHRONOUS_IO_NONALERT};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Ioctl::{PropertyStandardQuery, StorageDeviceSeekPenaltyProperty, DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_PROPERTY_QUERY};
use windows::Win32::System::IO::{DeviceIoControl, IO_STATUS_BLOCK};
use windows::Win32::System::SystemServices::{IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK};

const BUFFER: usize = 64 * 1024;
pub(crate) const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOVABLE: u32 = 2;

pub struct NtFs;

pub(crate) fn fs_error(code: WIN32_ERROR) -> FsError {
    let kind = match code {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_INVALID_NAME | ERROR_BAD_PATHNAME => FsErrorKind::NotFound,
        ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION => FsErrorKind::AccessDenied,
        ERROR_DIRECTORY => FsErrorKind::NotADirectory,
        ERROR_NOT_READY | ERROR_NO_MEDIA_IN_DRIVE => FsErrorKind::NoMedia,
        ERROR_BAD_NETPATH | ERROR_BAD_NET_NAME | ERROR_NETNAME_DELETED | ERROR_UNEXP_NET_ERR | ERROR_DEV_NOT_EXIST => FsErrorKind::Unavailable,
        _ => FsErrorKind::Other,
    };
    FsError { kind, code: code.0 as i64 }
}

fn nt_error(st: NTSTATUS) -> FsError {
    let code = unsafe { windows::Win32::Foundation::RtlNtStatusToDosError(st) };
    FsError { code: st.0 as u32 as i64, ..fs_error(WIN32_ERROR(code)) }
}

pub(crate) fn open_existing(name: &[u16], access: u32, share: FILE_SHARE_MODE, flags: FILE_FLAGS_AND_ATTRIBUTES) -> windows::core::Result<OwnedHandle> {
    if name.last() != Some(&0) {
        return Err(ERROR_INVALID_PARAMETER.to_hresult().into());
    }
    unsafe { CreateFileW(PCWSTR(name.as_ptr()), access, share, None, OPEN_EXISTING, flags, None).map(|h| OwnedHandle::from_raw_handle(h.0)) }
}

pub(crate) fn open_by_id(root: &OwnedHandle, id: u64, access: u32) -> windows::core::Result<OwnedHandle> {
    let desc = FILE_ID_DESCRIPTOR { dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32, Type: FileIdType, Anonymous: FILE_ID_DESCRIPTOR_0 { FileId: id as i64 } };
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    unsafe { OpenFileById(HANDLE(root.as_raw_handle()), &desc, access, share, None, flags).map(|h| OwnedHandle::from_raw_handle(h.0)) }
}

pub(crate) fn open_dir(dir: &FsPath, access: u32, overlapped: bool) -> Result<OwnedHandle, FsError> {
    open_directory(dir, access, overlapped, false)
}

fn open_directory(dir: &FsPath, access: u32, overlapped: bool, nofollow: bool) -> Result<OwnedHandle, FsError> {
    let wide = dir.to_wide(true);
    let mut flags = if overlapped { FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED } else { FILE_FLAG_BACKUP_SEMANTICS };
    if nofollow {
        flags |= FILE_FLAG_OPEN_REPARSE_POINT;
    }
    open_existing(&wide, access, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, flags).map_err(|e| fs_error(WIN32_ERROR::from_error(&e).unwrap_or(ERROR_GEN_FAILURE)))
}

pub(crate) fn hold_bin_directory(dir: &FsPath) -> windows::core::Result<OwnedHandle> {
    hold_directory(dir, FILE_READ_ATTRIBUTES.0 | FILE_TRAVERSE.0, FILE_SHARE_READ).map(|(h, _)| h)
}

pub(crate) fn hold_directory(dir: &FsPath, access: u32, share: FILE_SHARE_MODE) -> windows::core::Result<(OwnedHandle, BY_HANDLE_FILE_INFORMATION)> {
    let wide = dir.to_wide(true);
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    let folder = open_existing(&wide, access, share, flags)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(folder.as_raw_handle()), &mut info) }?;
    if info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT.0 | FILE_ATTRIBUTE_DIRECTORY.0) != FILE_ATTRIBUTE_DIRECTORY.0 {
        return Err(windows::core::Error::from_hresult(ERROR_ACCESS_DENIED.to_hresult()));
    }
    Ok((folder, info))
}

const REPARSE_TAG_NAME_SURROGATE: u32 = 0x2000_0000;

pub(crate) fn map_attrs(a: u32, reparse_tag: u32) -> u32 {
    let mut out = 0;
    if a & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
        out |= attr::DIR;
    }
    if a & FILE_ATTRIBUTE_HIDDEN.0 != 0 {
        out |= attr::HIDDEN;
    }
    if a & FILE_ATTRIBUTE_SYSTEM.0 != 0 {
        out |= attr::SYSTEM;
    }
    if a & FILE_ATTRIBUTE_READONLY.0 != 0 {
        out |= attr::READONLY;
    }
    if a & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 && reparse_tag & REPARSE_TAG_NAME_SURROGATE != 0 {
        out |= attr::LINK;
    }
    out | cloud_attrs(a) | ntfs_attrs(a)
}

fn ntfs_attrs(a: u32) -> u32 {
    let mut out = 0;
    if a & FILE_ATTRIBUTE_COMPRESSED.0 != 0 {
        out |= attr::COMPRESSED;
    }
    if a & FILE_ATTRIBUTE_ENCRYPTED.0 != 0 {
        out |= attr::ENCRYPTED;
    }
    if a & FILE_ATTRIBUTE_ARCHIVE.0 != 0 {
        out |= attr::ARCHIVE_MARK;
    }
    out
}

pub(crate) fn cloud_attrs(a: u32) -> u32 {
    let mut out = 0;
    if a & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_RECALL_ON_OPEN.0) != 0 {
        out |= attr::ONLINE_ONLY;
    }
    if a & FILE_ATTRIBUTE_PINNED.0 != 0 {
        out |= attr::PINNED;
    }
    if a & FILE_ATTRIBUTE_OFFLINE.0 != 0 {
        out |= attr::OFFLINE;
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LinkInfo {
    Symbolic(Option<FsPath>),
    Junction(Option<FsPath>),
    Hard(u32),
}

pub(crate) fn shown_target(raw: &std::path::Path) -> Option<FsPath> {
    let text = raw.to_string_lossy();
    let text = match text.strip_prefix(r"\\?\UNC\").or_else(|| text.strip_prefix(r"\??\UNC\")) {
        Some(rest) => format!(r"\\{rest}"),
        None => text.strip_prefix(r"\\?\").or_else(|| text.strip_prefix(r"\??\")).unwrap_or(&text).to_owned(),
    };
    FsPath::parse(&text).or_else(|| FsPath::from_utf16(&text.encode_utf16().collect::<Vec<_>>()))
}

pub(crate) fn link_info(path: &FsPath) -> Option<LinkInfo> {
    let wide = path.to_wide(true);
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    let h = open_existing(&wide, FILE_READ_ATTRIBUTES.0, share, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).ok()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(h.as_raw_handle()), &mut info) }.ok()?;
    let mut tag = FILE_ATTRIBUTE_TAG_INFO::default();
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        unsafe { GetFileInformationByHandleEx(HANDLE(h.as_raw_handle()), FileAttributeTagInfo, &mut tag as *mut _ as _, size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32) }.ok()?;
    }
    drop(h);
    let target = || std::fs::read_link(crate::fileops::std_path(path)).ok().and_then(|t| shown_target(&t));
    match tag.ReparseTag {
        IO_REPARSE_TAG_SYMLINK => Some(LinkInfo::Symbolic(target())),
        IO_REPARSE_TAG_MOUNT_POINT => Some(LinkInfo::Junction(target())),
        _ if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0 && info.nNumberOfLinks > 1 => Some(LinkInfo::Hard(info.nNumberOfLinks)),
        _ => None,
    }
}

pub(crate) fn not_local(path: &FsPath) -> bool {
    let attrs = unsafe { GetFileAttributesW(PCWSTR(path.to_wide(true).as_ptr())) };
    attrs != INVALID_FILE_ATTRIBUTES && cloud_attrs(attrs) & attr::NOT_LOCAL != 0
}

fn push_streams(dir: &FsPath, name: &[u16], file: Meta, out: &mut ListingBuilder<'_>) {
    let mut path = dir.to_wide(true);
    path.pop();
    if path.last() != Some(&(b'\\' as u16)) {
        path.push(b'\\' as u16);
    }
    path.extend_from_slice(name);
    path.push(0);
    let mut data = WIN32_FIND_STREAM_DATA::default();
    let Ok(h) = (unsafe { FindFirstStreamW(PCWSTR(path.as_ptr()), FindStreamInfoStandard, &mut data as *mut _ as *mut _, None) }) else { return };
    loop {
        let full = &data.cStreamName[..data.cStreamName.iter().position(|&c| c == 0).unwrap_or(data.cStreamName.len())];
        let stream = full.strip_prefix(&[b':' as u16]).and_then(|s| s.strip_suffix(&":$DATA".encode_utf16().collect::<Vec<u16>>()[..])).unwrap_or_default();
        if !stream.is_empty() {
            let shown: Vec<u16> = name.iter().copied().chain(Some(b':' as u16)).chain(stream.iter().copied()).collect();
            out.push_utf16(&shown, Meta { size: data.StreamSize as u64, attrs: (file.attrs & !attr::LINK) | attr::STREAM, ..file });
        }
        if unsafe { FindNextStreamW(h, &mut data as *mut _ as *mut _) }.is_err() {
            break;
        }
    }
    unsafe {
        let _ = FindClose(h);
    }
}

fn volumes(out: &mut ListingBuilder<'_>) -> Result<(), FsError> {
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26u8 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let name = [b'A' + i, b':'];
        let root: Vec<u16> = [b'A' + i, b':', b'\\'].iter().map(|&c| c as u16).chain(Some(0)).collect();
        let mut meta = Meta { attrs: attr::DIR | attr::VOLUME, ..Default::default() };
        let mut free = None;
        unsafe {
            if matches!(GetDriveTypeW(PCWSTR(root.as_ptr())), DRIVE_FIXED | DRIVE_REMOVABLE) {
                let (mut total, mut avail) = (0u64, 0u64);
                if GetDiskFreeSpaceExW(PCWSTR(root.as_ptr()), Some(&mut avail), Some(&mut total), None).is_ok() {
                    meta.size = total;
                    meta.attrs |= attr::SIZE_KNOWN;
                    free = Some(avail);
                }
            }
        }
        out.push(&name, meta);
        if let Some(free) = free {
            let fs = FsPath::parse_bytes(&[b'A' + i, b':', b'\\']).and_then(|p| crate::engine::volume_file_system(&p)).unwrap_or_default();
            out.listing.push_drive_info(free, &fs);
        }
    }
    for distro in crate::places::wsl_distros() {
        out.push(distro.as_bytes(), Meta { attrs: attr::DIR | attr::VOLUME, ..Default::default() });
    }
    out.batch_done();
    Ok(())
}

thread_local! {
    static SCAN_BUFFER: RefCell<Vec<u64>> = RefCell::new(vec![0; BUFFER / 8]);
    static LIST_BUFFER: std::cell::Cell<Vec<u64>> = const { std::cell::Cell::new(Vec::new()) };
}

pub(crate) fn open_relative(parent: &OwnedHandle, name: &[u16], access: u32, options: u32) -> Option<OwnedHandle> {
    let bytes = (name.len() * 2) as u16;
    let object = UNICODE_STRING { Length: bytes, MaximumLength: bytes, Buffer: PWSTR(name.as_ptr() as *mut u16) };
    let attrs = OBJECT_ATTRIBUTES { Length: size_of::<OBJECT_ATTRIBUTES>() as u32, RootDirectory: HANDLE(parent.as_raw_handle()), ObjectName: &object, Attributes: OBJ_CASE_INSENSITIVE, ..Default::default() };
    let (mut h, mut iosb) = (HANDLE::default(), IO_STATUS_BLOCK::default());
    let share = (FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0;
    let st = unsafe { NtOpenFile(&mut h, access | SYNCHRONIZE.0, &attrs, &mut iosb, share, options | FILE_SYNCHRONOUS_IO_NONALERT.0) };
    st.is_ok().then(|| unsafe { OwnedHandle::from_raw_handle(h.0) })
}

fn open_child(parent: &OwnedHandle, name: &[u16]) -> Option<OwnedHandle> {
    open_relative(parent, name, FILE_LIST_DIRECTORY.0, FILE_DIRECTORY_FILE.0 | FILE_OPEN_FOR_BACKUP_INTENT.0)
}

fn scan(dir: &impl AsRawHandle, keep_going: &dyn Fn() -> bool, totals: &mut DirStats, mut subdir: impl FnMut(&[u16])) -> Result<(), FsError> {
    crate::io_priority::idle(HANDLE(dir.as_raw_handle()));
    SCAN_BUFFER.with_borrow_mut(|buf| {
        let mut first = true;
        while keep_going() {
            let mut iosb = IO_STATUS_BLOCK::default();
            let st = unsafe { NtQueryDirectoryFile(HANDLE(dir.as_raw_handle()), None, None, None, &mut iosb, buf.as_mut_ptr() as _, BUFFER as u32, FileFullDirectoryInformation, 0, None, u8::from(first)) };
            if st == STATUS_NO_MORE_FILES || (first && st == STATUS_NO_SUCH_FILE) {
                break;
            }
            if st.is_err() || iosb.Information == 0 {
                return Err(if st.is_err() { nt_error(st) } else { fs_error(ERROR_INSUFFICIENT_BUFFER) });
            }
            first = false;
            each_entry(buf, iosb.Information, DirectoryRecord::Full, &mut |name, meta, _, _, _| {
                if meta.attrs & attr::DIR == 0 {
                    totals.add(DirStats { size: meta.size, files: 1, ..Default::default() });
                } else if meta.attrs & attr::LINK == 0 {
                    subdir(name);
                }
            })?;
        }
        Ok(())
    })
}

struct Subdirs {
    parent: OwnedHandle,
    names: Vec<u16>,
    ends: Vec<usize>,
}

impl Subdirs {
    fn open(&self, k: usize) -> Option<OwnedHandle> {
        let start = k.checked_sub(1).map_or(0, |p| self.ends[p]);
        open_child(&self.parent, &self.names[start..self.ends[k]])
    }
}

struct Tree<'a> {
    idx: u32,
    bytes: AtomicU64,
    files: AtomicU64,
    folders: AtomicU64,
    partial: AtomicBool,
    open: AtomicUsize,
    keep_going: &'a (dyn Fn() -> bool + Sync),
    report: &'a (dyn Fn(u32, DirStats) + Sync),
}

fn saturating_fetch_add(cell: &AtomicU64, amount: u64) -> u64 {
    let mut current = cell.load(Ordering::Relaxed);
    loop {
        match cell.compare_exchange_weak(current, current.saturating_add(amount), Ordering::Relaxed, Ordering::Relaxed) {
            Ok(previous) => return previous,
            Err(actual) => current = actual,
        }
    }
}

impl Tree<'_> {
    fn enter(&self, open: impl FnOnce() -> Option<OwnedHandle>) -> Option<OwnedHandle> {
        (self.keep_going)().then(open).flatten()
    }

    fn visit<'s>(&'s self, s: &rayon::Scope<'s>, dir: Option<OwnedHandle>) {
        if let Some(parent) = dir {
            let mut subdirs = Subdirs { parent, names: Vec::new(), ends: Vec::new() };
            let mut counts = DirStats::default();
            let result = scan(&subdirs.parent, self.keep_going, &mut counts, |name| {
                subdirs.names.extend_from_slice(name);
                subdirs.ends.push(subdirs.names.len());
            });
            if let Err(error) = result {
                self.partial.store(true, Ordering::Relaxed);
                tracing::debug!(?error, "cannot finish enumerating a directory for its size");
            }
            let previous = saturating_fetch_add(&self.bytes, counts.size);
            if counts.partial || previous > u64::MAX - counts.size {
                self.partial.store(true, Ordering::Relaxed);
            }
            self.files.fetch_add(u64::from(counts.files), Ordering::Relaxed);
            self.folders.fetch_add(subdirs.ends.len() as u64, Ordering::Relaxed);
            self.open.fetch_add(subdirs.ends.len(), Ordering::Relaxed);
            let subdirs = Arc::new(subdirs);
            for k in 0..subdirs.ends.len() {
                let subdirs = subdirs.clone();
                s.spawn(move |s| self.visit(s, self.enter(move || subdirs.open(k))));
            }
        } else if (self.keep_going)() {
            self.partial.store(true, Ordering::Relaxed);
        }
        if self.open.fetch_sub(1, Ordering::AcqRel) == 1 {
            let count = |a: &AtomicU64| a.load(Ordering::Relaxed).min(u32::MAX as u64) as u32;
            (self.report)(self.idx, DirStats { size: self.bytes.load(Ordering::Relaxed), folders: count(&self.folders), files: count(&self.files), partial: self.partial.load(Ordering::Relaxed) });
        }
    }
}

const SERIAL_BUFFERS: usize = 64;
const PARALLEL_BUFFER: usize = 1 << 20;
const LIST_WORKERS: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DirectoryRecord {
    Full,
    WithId,
}

fn query_dir(h: HANDLE, buf: &mut [u64], first: bool, record: &mut DirectoryRecord) -> Result<Option<usize>, FsError> {
    let mut iosb = IO_STATUS_BLOCK::default();
    let found = query_records(first, record, |kind| {
        let class = match kind {
            DirectoryRecord::Full => FileFullDirectoryInformation,
            DirectoryRecord::WithId => FileIdBothDirectoryInformation,
        };
        unsafe { NtQueryDirectoryFile(h, None, None, None, &mut iosb, buf.as_mut_ptr() as _, (buf.len() * 8) as u32, class, 0, None, u8::from(first)) }
    })?;
    Ok(found.then_some(iosb.Information))
}

fn query_records(first: bool, record: &mut DirectoryRecord, mut query: impl FnMut(DirectoryRecord) -> NTSTATUS) -> Result<bool, FsError> {
    let mut st = query(*record);
    if first && *record == DirectoryRecord::Full && matches!(st, STATUS_INVALID_INFO_CLASS | STATUS_NOT_SUPPORTED | STATUS_INVALID_PARAMETER) {
        *record = DirectoryRecord::WithId;
        st = query(*record);
    }
    if st == STATUS_NO_MORE_FILES || (first && st == STATUS_NO_SUCH_FILE) {
        return Ok(false);
    }
    if st.is_err() {
        return Err(if first && st == STATUS_INVALID_PARAMETER { fs_error(ERROR_DIRECTORY) } else { nt_error(st) });
    }
    Ok(true)
}

type EntryVisit<'a> = dyn FnMut(&[u16], Meta, u64, i64, u64) + 'a;

pub(crate) fn each_id_entry(buf: &[u64], used: usize, visit: &mut EntryVisit) -> Result<(), FsError> {
    each_entry(buf, used, DirectoryRecord::WithId, visit)
}

fn each_entry(buf: &[u64], used: usize, record: DirectoryRecord, f: &mut EntryVisit) -> Result<(), FsError> {
    let invalid = || fs_error(ERROR_INVALID_DATA);
    let name_offset = match record {
        DirectoryRecord::Full => offset_of!(FILE_FULL_DIR_INFORMATION, FileName),
        DirectoryRecord::WithId => offset_of!(FILE_ID_BOTH_DIR_INFORMATION, FileName),
    };
    if used > size_of_val(buf) {
        return Err(invalid());
    }
    let base = buf.as_ptr().cast::<u8>();
    let mut off = 0usize;
    loop {
        let remaining = used - off;
        if remaining < name_offset {
            return Err(invalid());
        }
        let e = unsafe { base.add(off).cast::<FILE_FULL_DIR_INFORMATION>() };
        let (next, len) = unsafe { ((*e).NextEntryOffset as usize, (*e).FileNameLength as usize) };
        let end = if next == 0 { remaining } else { next };
        if end > remaining || end < name_offset || len == 0 || !len.is_multiple_of(2) || len > end - name_offset || !next.is_multiple_of(8) {
            return Err(invalid());
        }
        let (name, meta, id, accessed, disk) = unsafe {
            let id = match record {
                DirectoryRecord::Full => 0,
                DirectoryRecord::WithId => (*e.cast::<FILE_ID_BOTH_DIR_INFORMATION>()).FileId as u64,
            };
            let name = std::slice::from_raw_parts(base.add(off + name_offset).cast::<u16>(), len / 2);
            let attrs = map_attrs((*e).FileAttributes, (*e).EaSize);
            (name, Meta { size: (*e).EndOfFile as u64, modified: (*e).LastWriteTime, created: (*e).CreationTime, attrs }, id, (*e).LastAccessTime, (*e).AllocationSize as u64)
        };
        if name.len() > u16::MAX as usize / 3 && char::decode_utf16(name.iter().copied()).map(|unit| unit.map_or(3, char::len_utf8)).sum::<usize>() > u16::MAX as usize {
            return Err(invalid());
        }
        if name != [b'.' as u16] && name != [b'.' as u16, b'.' as u16] {
            f(name, meta, id, accessed, disk);
        }
        if next == 0 {
            return Ok(());
        }
        off += next;
    }
}

pub(crate) fn operation_entry(name: &[u16], mut meta: Meta) -> Option<Meta> {
    if name.first() != Some(&u16::from(b'.')) {
        return Some(meta);
    }
    let mut bytes = Vec::new();
    flit_core::name::push_utf16(&mut bytes, name);
    bytes.make_ascii_lowercase();
    if flit_platform::pending::is_stage_name(&bytes) {
        return None;
    }
    if flit_platform::pending::is_delete_name(&bytes) {
        meta.attrs &= !attr::HIDDEN;
    }
    Some(meta)
}

fn list_part(buf: &[u64], used: usize, record: DirectoryRecord, case: flit_core::sort::CaseMode, sort_keys: bool, tagging: &Option<(Arc<flit_core::tags::Tags>, u32)>) -> Result<(flit_core::listing::Listing, flit_core::sort::SortKeys), FsError> {
    let mut listing = flit_core::listing::Listing::default();
    let mut keys = flit_core::sort::SortKeys::new(case);
    each_entry(buf, used, record, &mut |name, meta, id, accessed, _| {
        let Some(meta) = operation_entry(name, meta) else { return };
        let i = listing.push_utf16(name, meta);
        listing.set_accessed(i, accessed);
        if sort_keys {
            keys.push(listing.name(i));
        }
        if let Some((tags, volume)) = tagging {
            listing.set_tags(i, tags.mask(flit_core::tags::FileKey { volume: *volume, id }));
        }
    })?;
    Ok((listing, keys))
}

fn list_parallel(h: HANDLE, mut record: DirectoryRecord, out: &mut ListingBuilder<'_>) -> Result<(), FsError> {
    use std::collections::BTreeMap;
    use std::sync::mpsc;
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, LIST_WORKERS);
    let (case, sort_keys, tagging) = (out.keys.case(), out.wants_keys(), out.tagging());
    let (job_tx, job_rx) = mpsc::sync_channel::<(usize, Vec<u64>, usize)>(workers * 2);
    let job_rx = std::sync::Mutex::new(job_rx);
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::scope(|s| {
        for _ in 0..workers {
            let (job_rx, done_tx, tagging) = (&job_rx, done_tx.clone(), &tagging);
            s.spawn(move || loop {
                let job = job_rx.lock().unwrap_or_else(|e| e.into_inner()).recv();
                let Ok((seq, buf, used)) = job else { return };
                let part = list_part(&buf, used, record, case, sort_keys, tagging);
                if done_tx.send((seq, buf, part)).is_err() {
                    return;
                }
            });
        }
        drop(done_tx);
        let mut free = Vec::new();
        let mut ready = BTreeMap::new();
        let (mut sent, mut next, mut reading) = (0usize, 0usize, true);
        let mut result = Ok(());
        while reading || next < sent {
            while reading && sent - next < workers * 3 {
                let mut buf = free.pop().unwrap_or_else(|| vec![0u64; PARALLEL_BUFFER / 8]);
                match query_dir(h, &mut buf, false, &mut record) {
                    Ok(Some(used)) => {
                        if job_tx.send((sent, buf, used)).is_err() {
                            reading = false;
                        }
                        sent += 1;
                    }
                    Ok(None) => reading = false,
                    Err(e) => {
                        result = Err(e);
                        reading = false;
                    }
                }
            }
            if next == sent {
                break;
            }
            let Ok((seq, buf, part)) = done_rx.recv() else { break };
            free.push(buf);
            ready.insert(seq, part?);
            while let Some((listing, keys)) = ready.remove(&next) {
                out.append(listing, keys);
                next += 1;
                if !out.batch_done() {
                    reading = false;
                    sent = next;
                    break;
                }
            }
        }
        drop(job_tx);
        result
    })
}

impl NtFs {
    fn list(&self, dir: &FsPath, out: &mut ListingBuilder<'_>, background: bool) -> Result<(), FsError> {
        match dir.kind() {
            PathKind::Computer => return volumes(out),
            PathKind::RecycleBin => return crate::recycle::list(&crate::recycle::roots(), out),
            PathKind::Shell => return crate::namespace::read_dir(dir, out),
            _ if flit_core::library::is_library(dir) => return crate::library::list(dir, out),
            _ => {}
        }
        if let Some(listed) = flit_archive::read_dir(dir, out, <crate::Windows as flit_platform::SystemPlatform>::utc_offset_minutes()) {
            return listed;
        }
        let handle = match open_dir(dir, FILE_LIST_DIRECTORY.0, false) {
            Err(e) if crate::network::needs_logon(dir, &e) && crate::network::logon(dir) => open_dir(dir, FILE_LIST_DIRECTORY.0, false)?,
            opened => opened?,
        };
        let h = HANDLE(handle.as_raw_handle());
        if background {
            crate::io_priority::idle(h);
        }
        if let Some(v) = (out.wants_ids() && dir.kind() == PathKind::Drive).then(|| crate::tags::volume_serial(h)).flatten() {
            out.set_volume(v);
        }
        let mut buf = LIST_BUFFER.take();
        if buf.len() != BUFFER / 8 {
            buf = vec![0u64; BUFFER / 8];
        }
        let mut record = if dir.kind() == PathKind::Drive && out.tagging().is_none() { DirectoryRecord::Full } else { DirectoryRecord::WithId };
        let mut reads = 0;
        let result = loop {
            if reads == SERIAL_BUFFERS && !out.wants_streams() {
                break list_parallel(h, record, out);
            }
            let Some(used) = query_dir(h, &mut buf, reads == 0, &mut record)? else { break Ok(()) };
            reads += 1;
            each_entry(&buf, used, record, &mut |name, meta, id, accessed, _| {
                let Some(meta) = operation_entry(name, meta) else { return };
                out.push_utf16_id(name, meta, id);
                out.set_accessed(accessed);
                if out.wants_streams() && meta.attrs & attr::DIR == 0 {
                    push_streams(dir, name, meta, out);
                }
            })?;
            if !out.batch_done() {
                break Ok(());
            }
        };
        LIST_BUFFER.set(buf);
        result
    }
}

impl Fs for NtFs {
    fn read_dir(&self, dir: &FsPath, out: &mut ListingBuilder<'_>) -> Result<(), FsError> {
        self.list(dir, out, false)
    }

    fn operation_meta(&self, path: &FsPath) -> Option<Meta> {
        crate::engine::stat(path)
    }

    fn read_background_dir(&self, dir: &FsPath, out: &mut ListingBuilder<'_>) -> Result<(), FsError> {
        self.list(dir, out, true)
    }

    fn hash(&self, file: &FsPath, kinds: &[flit_core::digest::HashKind], job: &flit_platform::Job) -> Result<Vec<String>, flit_platform::PlatformError> {
        crate::digest::hash_file(file, kinds, job)
    }

    fn desktop_ini(&self, dir: &FsPath) -> Option<DesktopIni> {
        crate::shell::desktop_ini(dir)
    }

    fn localized_name(&self, dir: &FsPath) -> Option<String> {
        crate::shell::localized_name(dir)
    }

    fn server_key(&self, path: &FsPath) -> Option<Vec<u8>> {
        crate::network::server_key(path)
    }

    fn remote(&self, path: &FsPath) -> bool {
        crate::network::remote(path)
    }

    fn same_volume(&self, dir: &FsPath, child: &FsPath) -> bool {
        dir.kind() == PathKind::Drive && child.kind() == PathKind::Drive && dir.as_bytes()[0].eq_ignore_ascii_case(&child.as_bytes()[0])
    }

    fn seek_penalty(&self, path: &FsPath) -> Option<bool> {
        if path.kind() != PathKind::Drive {
            return None;
        }
        let letter = path.as_bytes()[0];
        let dev: Vec<u16> = r"\\.\".encode_utf16().chain([letter as u16, b':' as u16, 0]).collect();
        let h = open_existing(&dev, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, FILE_FLAGS_AND_ATTRIBUTES(0)).ok()?;
        unsafe {
            let query = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceSeekPenaltyProperty, QueryType: PropertyStandardQuery, ..Default::default() };
            let mut desc = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
            let mut n = 0u32;
            let r =
                DeviceIoControl(HANDLE(h.as_raw_handle()), IOCTL_STORAGE_QUERY_PROPERTY, Some(&query as *const _ as _), size_of::<STORAGE_PROPERTY_QUERY>() as u32, Some(&mut desc as *mut _ as _), size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32, Some(&mut n), None);
            r.ok().map(|()| desc.IncursSeekPenalty != 0)
        }
    }

    fn volume_size(&self, path: &FsPath) -> u64 {
        let mut total = 0u64;
        let ok = unsafe { GetDiskFreeSpaceExW(PCWSTR(path.to_wide(true).as_ptr()), None, Some(&mut total), None) }.is_ok();
        if ok {
            total
        } else {
            0
        }
    }

    fn file_system(&self, path: &FsPath) -> Option<String> {
        crate::engine::volume_file_system(path)
    }

    fn cluster_size(&self, path: &FsPath) -> u64 {
        let wide = path.to_wide(true);
        let mut root = [0u16; 1024];
        let (mut sectors, mut bytes, mut free, mut total) = (0u32, 0u32, 0u32, 0u32);
        unsafe {
            if GetVolumePathNameW(PCWSTR(wide.as_ptr()), &mut root).is_err() || GetDiskFreeSpaceW(PCWSTR(root.as_ptr()), Some(&mut sectors), Some(&mut bytes), Some(&mut free), Some(&mut total)).is_err() {
                return 0;
            }
        }
        sectors as u64 * bytes as u64
    }

    fn dir_sizes(&self, dir: &FsPath, items: &[(u32, Vec<u8>)], keep_going: &(dyn Fn() -> bool + Sync), report: &(dyn Fn(u32, DirStats) + Sync)) {
        let trees: Vec<Tree> = items.iter().map(|&(idx, _)| Tree { idx, bytes: AtomicU64::new(0), files: AtomicU64::new(0), folders: AtomicU64::new(0), partial: AtomicBool::new(false), open: AtomicUsize::new(1), keep_going, report }).collect();
        let walk = || {
            rayon::scope(|s| {
                for (tree, (_, name)) in trees.iter().zip(items).rev() {
                    let path = dir.join(name);
                    s.spawn(move |s| tree.visit(s, tree.enter(|| open_dir(&path, FILE_LIST_DIRECTORY.0, false).ok())));
                }
            })
        };
        let threads = if self.seek_penalty(dir) == Some(true) { 1 } else { 0 };
        match rayon::ThreadPoolBuilder::new().num_threads(threads).thread_name(|k| format!("flit-sizes-{k}")).build() {
            Ok(pool) => pool.install(walk),
            Err(_) => walk(),
        }
    }
}

#[cfg(test)]
#[path = "../test/fs.rs"]
mod tests;

fn visit_directory(dir: &FsPath, mut visit: impl FnMut(&[u16], Meta, u64, u64) -> bool) -> Result<(), FsError> {
    let h = open_directory(dir, FILE_LIST_DIRECTORY.0, false, true)?;
    let mut buf = LIST_BUFFER.take();
    buf.resize(BUFFER / 8, 0);
    let mut first = true;
    let mut more = true;
    let mut record = DirectoryRecord::WithId;
    while more {
        let Some(used) = query_dir(HANDLE(h.as_raw_handle()), &mut buf, first, &mut record)? else { break };
        first = false;
        each_entry(&buf, used, record, &mut |name, meta, id, _, disk| {
            more = more && visit(name, meta, id, disk);
        })?;
    }
    LIST_BUFFER.set(buf);
    Ok(())
}

pub(crate) fn bin_entries(dir: &FsPath, job: &flit_platform::Job) -> Result<flit_core::listing::Listing, FsError> {
    let mut listing = flit_core::listing::Listing::default();
    visit_directory(dir, |name, meta, _, _| {
        listing.push_utf16(name, meta);
        !job.cancelled()
    })?;
    Ok(listing)
}

pub fn space_entries(dir: &FsPath, mut visit: impl FnMut(SpaceEntry<'_>) -> bool) -> std::io::Result<bool> {
    let mut bytes = Vec::new();
    visit_directory(dir, |name, meta, id, disk| {
        if meta.attrs & attr::LINK != 0 || operation_entry(name, meta).is_none() {
            return true;
        }
        bytes.clear();
        flit_core::name::push_utf16(&mut bytes, name);
        visit(SpaceEntry { name: &bytes, directory: meta.attrs & attr::DIR != 0, bytes: meta.size, disk, id })
    })
    .map_err(|e| std::io::Error::from_raw_os_error(e.code as i32))?;
    Ok(true)
}
