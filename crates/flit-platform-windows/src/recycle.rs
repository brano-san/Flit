use crate::fileops::std_path;
use crate::fs::{hold_bin_directory, open_dir, open_relative, NtFs, DRIVE_FIXED};
use crate::instance::user_sid;
use flit_core::listing::{attr, Listing, Meta};
use flit_core::recycle::{self as bin, BIN_FOLDER};
use flit_core::sort::CaseMode;
use flit_core::{name, FsError, FsPath, ListingBuilder};
use flit_platform::{Fs, OpOutcome, PlatformError};
use rayon::prelude::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use windows::core::PCWSTR;
use windows::Wdk::Storage::FileSystem::FILE_NON_DIRECTORY_FILE;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives, MoveFileExW, ReadFile, FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_WRITE_THROUGH, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_READ, FILE_TRAVERSE, MOVE_FILE_FLAGS};

const HEADER: usize = 24;
const V1_PATH_UNITS: usize = 260;
const MAX_INFO: usize = HEADER + 4 + 2 * 32768;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Info {
    pub size: u64,
    pub deleted: i64,
    pub path: Vec<u16>,
}

pub(crate) fn parse_info(b: &[u8]) -> Option<Info> {
    let u64_at = |at: usize| Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?));
    let (version, size, deleted) = (u64_at(0)?, u64_at(8)?, u64_at(16)? as i64);
    let units = match version {
        1 => {
            let rest = b.get(HEADER..)?;
            &rest[..rest.len().min(2 * V1_PATH_UNITS)]
        }
        2 => {
            let n = u32::from_le_bytes(b.get(HEADER..HEADER + 4)?.try_into().ok()?) as usize;
            b.get(HEADER + 4..HEADER + 4 + 2 * n)?
        }
        _ => return None,
    };
    let path: Vec<u16> = units.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
    (!path.is_empty()).then_some(Info { size, deleted, path })
}

pub(crate) fn roots() -> Vec<FsPath> {
    let Some(sid) = user_sid() else { return Vec::new() };
    let mask = unsafe { GetLogicalDrives() };
    (b'A'..=b'Z').filter(|&d| mask & (1 << (d - b'A')) != 0).filter(|&d| unsafe { GetDriveTypeW(PCWSTR([d as u16, b':' as u16, b'\\' as u16, 0].as_ptr())) } == DRIVE_FIXED).filter_map(|d| FsPath::parse(&format!(r"{}:\$Recycle.Bin\{sid}", d as char))).collect()
}

pub(crate) fn info_file(recycled: &FsPath) -> Option<FsPath> {
    let id = recycled.file_name().strip_prefix(b"$R")?;
    let dir = recycled.parent()?;
    dir.parent()?.file_name().eq_ignore_ascii_case(BIN_FOLDER).then(|| dir.join(&[&b"$I"[..], id].concat()))
}

fn entries(root: &FsPath) -> Option<Listing> {
    let mut go = |_: &ListingBuilder<'_>| true;
    let mut b = ListingBuilder::entries_only(CaseMode::Sensitive, &mut go);
    NtFs.read_dir(root, &mut b).ok()?;
    Some(b.listing)
}

thread_local! {
    static INFO_BUFFER: RefCell<Vec<u8>> = RefCell::new(vec![0; MAX_INFO]);
}

fn read_info(dir: &OwnedHandle, name: &[u8]) -> Option<Info> {
    let mut wide = Vec::with_capacity(name.len());
    name::to_utf16(name, &mut wide);
    let h = open_relative(dir, &wide, FILE_READ_DATA.0, FILE_NON_DIRECTORY_FILE.0)?;
    INFO_BUFFER.with_borrow_mut(|buf| {
        let mut n = 0u32;
        unsafe { ReadFile(HANDLE(h.as_raw_handle()), Some(buf), Some(&mut n), None) }.ok()?;
        parse_info(&buf[..n as usize])
    })
}

pub(crate) fn list(roots: &[FsPath], out: &mut ListingBuilder<'_>) -> Result<(), FsError> {
    for root in roots {
        let (Some(l), Ok(dir)) = (entries(root), open_dir(root, FILE_LIST_DIRECTORY.0, false)) else { continue };
        let payloads: HashMap<&[u8], u32> = (0..l.len() as u32).filter_map(|i| Some((l.name(i).strip_prefix(b"$R")?, l.entries[i as usize].attrs))).collect();
        let items: Vec<(&[u8], u32, u32)> = (0..l.len() as u32)
            .filter_map(|i| {
                let id = l.name(i).strip_prefix(b"$I")?;
                Some((id, i, *payloads.get(id)?))
            })
            .collect();
        let read = |&(_, i, _): &(&[u8], u32, u32)| read_info(&dir, l.name(i));
        let infos: Vec<Option<Info>> = match NtFs.seek_penalty(root) {
            Some(true) => items.iter().map(read).collect(),
            _ => items.par_iter().map(read).collect(),
        };
        for ((id, _, attrs), info) in items.into_iter().zip(infos) {
            let Some(info) = info else { continue };
            let name = info.path.rsplit(|&c| c == b'\\' as u16).next().unwrap_or_default();
            let Some(origin) = FsPath::from_utf16(&info.path).and_then(|p| p.parent()) else { continue };
            let recycled = root.join(&[&b"$R"[..], id].concat());
            let meta = Meta { size: info.size, modified: info.deleted, created: info.deleted, attrs: attrs & !(attr::HIDDEN | attr::SYSTEM) | attr::SIZE_KNOWN };
            bin::push(out, name, meta, &recycled, &origin);
        }
        if !out.batch_done() {
            break;
        }
    }
    Ok(())
}

fn remove(p: &FsPath) -> std::io::Result<()> {
    let path = std_path(p);
    let meta = std::fs::symlink_metadata(&path)?;
    if meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
        return std::fs::remove_dir_all(&path);
    }
    std::fs::remove_file(&path)
}

fn failure(p: &FsPath, e: std::io::Error) -> PlatformError {
    PlatformError::from_io(&e, format!("{}: {}", p.display(), flit_core::fmt::io_reason(&e)))
}

pub(crate) fn purge(pairs: &[(FsPath, FsPath)]) -> OpOutcome {
    let mut out = OpOutcome::default();
    for (recycled, original) in pairs {
        let Some(info) = info_file(recycled) else {
            out.error = Some(PlatformError::new(-1, flit_core::tr_en!(flit_core::i18n::S::ErrorsEngineNotInBin, path = recycled.display())));
            continue;
        };
        match remove(recycled) {
            Ok(()) => {
                let _ = remove(&info);
                out.items.push((recycled.clone(), original.clone()));
            }
            Err(e) => out.error = Some(failure(original, e)),
        }
    }
    out
}

const DIRECT_BYTES: u64 = 1 << 30;
const ID_CHARS: &[u8; 36] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

fn same_drive(root: &FsPath, p: &FsPath) -> bool {
    let (r, p) = (root.as_bytes(), p.as_bytes());
    p.len() > 2 && p[1] == b':' && r.len() > 2 && r[..2].eq_ignore_ascii_case(&p[..2])
}

fn now_filetime() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    (since.as_nanos() / 100) as i64 + 116_444_736_000_000_000
}

fn info_record(size: u64, deleted: i64, path: &[u16]) -> Vec<u8> {
    let mut b: Vec<u8> = [2u64.to_le_bytes(), size.to_le_bytes(), deleted.to_le_bytes()].concat();
    b.extend((path.len() as u32).to_le_bytes());
    b.extend(path.iter().flat_map(|c| c.to_le_bytes()));
    b
}

fn next_id(seed: &mut u64, ext: &[u8]) -> Vec<u8> {
    let mut id: Vec<u8> = (0..6)
        .map(|_| {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            ID_CHARS[(*seed % ID_CHARS.len() as u64) as usize]
        })
        .collect();
    id.extend_from_slice(ext);
    id
}

pub(crate) fn recycle_into(root: &FsPath, p: &FsPath, budget: &mut u64, seed: &mut u64) -> Option<FsPath> {
    recycle_payload(root, p, p, budget, seed, false)
}

pub(crate) fn recycle_payload(root: &FsPath, p: &FsPath, original: &FsPath, budget: &mut u64, seed: &mut u64, dirs: bool) -> Option<FsPath> {
    let meta = std::fs::symlink_metadata(std_path(p)).ok().filter(|m| dirs || m.file_attributes() & FILE_ATTRIBUTE_DIRECTORY.0 == 0)?;
    *budget = budget.checked_sub(meta.len())?;
    let name = original.file_name();
    let ext = name.iter().rposition(|&c| c == b'.').map_or(&b""[..], |i| &name[i..]);
    let record = info_record(meta.len(), now_filetime(), &original.to_wide(false));
    for _ in 0..8 {
        let id = next_id(seed, ext);
        let (info, payload) = (root.join(&[&b"$I"[..], &id].concat()), root.join(&[&b"$R"[..], &id].concat()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        if dirs {
            options.custom_flags(FILE_FLAG_WRITE_THROUGH.0);
        }
        let mut f = match options.open(std_path(&info)) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        };
        let (src, dst) = (p.to_wide(true), payload.to_wide(true));
        let moved = f.write_all(&record).is_ok() && unsafe { MoveFileExW(PCWSTR(src.as_ptr()), PCWSTR(dst.as_ptr()), MOVE_FILE_FLAGS(0)) }.is_ok();
        drop(f);
        if moved {
            return Some(payload);
        }
        let _ = std::fs::remove_file(std_path(&info));
        return None;
    }
    None
}

pub(crate) fn keep_dedup_backup(path: &FsPath, original: &FsPath) -> Option<FsPath> {
    let root = roots().into_iter().find(|r| same_drive(r, path))?;
    let mut budget = u64::MAX;
    let mut seed = now_filetime() as u64 | 1;
    recycle_payload(&root, path, original, &mut budget, &mut seed, false)
}

pub(crate) fn for_undo(p: &FsPath) -> Option<FsPath> {
    static SID: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    if p.kind() != flit_core::path::PathKind::Drive {
        return None;
    }
    let volume = FsPath::parse_exact(p.root_bytes())?;
    if unsafe { GetDriveTypeW(PCWSTR(volume.to_wide(false).as_ptr())) } != DRIVE_FIXED {
        return None;
    }
    let sid = SID.get_or_init(user_sid).as_ref()?;
    let root = volume.join(BIN_FOLDER).join(sid.as_bytes());
    let mut seed = now_filetime() as u64 | 1;
    let mut budget = u64::MAX;
    recycle_payload(&root, p, p, &mut budget, &mut seed, true)
}

pub(crate) fn find_recycled(original: &FsPath, stamp: flit_core::undo::Stamp) -> Option<FsPath> {
    let root = FsPath::parse_exact(original.root_bytes())?;
    let sid = user_sid()?;
    let root = root.join(BIN_FOLDER).join(sid.as_bytes());
    let listing = entries(&root)?;
    (0..listing.len() as u32)
        .filter_map(|index| {
            let name = listing.name(index);
            name.starts_with(b"$R").then(|| root.join(name))
        })
        .find(|candidate| crate::engine::undo_stamp(candidate).is_ok_and(|(current, _)| current.device == stamp.device && current.file == stamp.file) && is_original(candidate, original))
}

pub(crate) fn is_original(recycled: &FsPath, original: &FsPath) -> bool {
    let info = || {
        let file = info_file(recycled)?;
        let dir = open_dir(&file.parent()?, FILE_LIST_DIRECTORY.0, false).ok()?;
        let info = read_info(&dir, file.file_name())?;
        FsPath::from_utf16(&info.path)
    };
    info().is_some_and(|p| p.same(original))
}

pub(crate) fn trash(paths: &[FsPath]) -> (Vec<(FsPath, FsPath)>, Vec<FsPath>) {
    let roots = roots();
    let (mut done, mut left, mut budget, mut seed) = (Vec::new(), Vec::new(), DIRECT_BYTES, now_filetime() as u64 | 1);
    for p in paths {
        match roots.iter().find(|r| same_drive(r, p)).and_then(|r| recycle_into(r, p, &mut budget, &mut seed)) {
            Some(payload) => done.push((p.clone(), payload)),
            None => left.push(p.clone()),
        }
    }
    (done, left)
}

#[cfg(test)]
pub(crate) fn count(roots: &[FsPath]) -> usize {
    let mut go = |_: &ListingBuilder<'_>| true;
    let mut b = ListingBuilder::entries_only(CaseMode::Sensitive, &mut go);
    let _ = list(roots, &mut b);
    b.listing.len()
}

pub(crate) fn full(roots: &[FsPath]) -> bool {
    roots.iter().any(|root| std::fs::read_dir(std_path(root)).is_ok_and(|entries| entries.flatten().any(|e| e.file_name().as_encoded_bytes().starts_with(b"$R"))))
}

fn bin_on_ready_volume(root: &FsPath) -> bool {
    let Some(bin) = root.parent() else { return false };
    let Some(volume) = bin.parent() else { return false };
    if open_dir(&volume, FILE_TRAVERSE.0, false).is_err() {
        return false;
    }
    let Ok(_parent) = crate::fs::hold_directory(&bin, FILE_READ_ATTRIBUTES.0, FILE_SHARE_READ) else { return true };
    !std::fs::symlink_metadata(std_path(root)).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

pub(crate) fn empty(roots: &[FsPath], job: &flit_platform::Job) -> OpOutcome {
    let mut items = Vec::new();
    let mut infos = Vec::new();
    let mut guards = Vec::new();
    let mut error = None;
    for root in roots {
        if job.cancelled() {
            break;
        }
        let held = root.parent().as_ref().map(hold_bin_directory).transpose().and_then(|parent| Ok((parent, hold_bin_directory(root)?)));
        match held {
            Ok(pair) => guards.push(pair),
            Err(e) => {
                let reason = crate::engine::io_error(e);
                if reason.kind() != std::io::ErrorKind::NotFound && bin_on_ready_volume(root) {
                    error.get_or_insert_with(|| failure(root, reason));
                }
                continue;
            }
        }
        let l = match crate::fs::bin_entries(root, job) {
            Ok(listing) => listing,
            Err(e) => {
                if e.kind != flit_core::FsErrorKind::NotFound && bin_on_ready_volume(root) {
                    error.get_or_insert_with(|| PlatformError::new(e.code, flit_core::tr_en!(flit_core::i18n::S::ErrorsEngineUnreadable, path = root.display(), code = e.code)));
                }
                continue;
            }
        };
        for i in 0..l.len() as u32 {
            if job.cancelled() {
                break;
            }
            let name = l.name(i);
            if name.starts_with(b"$R") {
                items.push((root.join(name), l.entries[i as usize].meta()));
            } else if name.starts_with(b"$I") {
                infos.push((root.join(name), root.join(&[&b"$R"[..], &name[2..]].concat())));
            }
        }
    }
    let mut out = crate::engine::Engine::delete_payloads(items, job);
    out.error = out.error.or(error);
    for (info, payload) in infos {
        if job.cancelled() {
            break;
        }
        if std::fs::symlink_metadata(std_path(&payload)).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            if let Err(e) = remove(&info) {
                if e.kind() != std::io::ErrorKind::NotFound && out.error.is_none() {
                    out.error = Some(failure(&info, e));
                }
            }
        }
    }
    out
}

#[cfg(test)]
#[path = "../test/recycle.rs"]
pub(crate) mod tests;
