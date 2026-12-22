use crate::err;
use crate::fs::{map_attrs, open_dir};
use crate::walk_index::{file_id, fixed_drives, volume_id, WalkIndex};
use flit_core::listing::attr;
use flit_core::{name, FsPath};
use flit_platform::{IndexSource, PlatformError};
use flit_search::index::{Checkpoint, IndexRecord, IndexSink};
use flit_search::proto::{VolumeInfo, VolumeState};
use std::collections::{HashMap, HashSet};
use std::mem::{offset_of, size_of};
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use windows::core::PCWSTR;
use windows::Wdk::Storage::FileSystem::{FileHardLinkInformation, NtQueryInformationFile, FILE_LINKS_INFORMATION, FILE_LINK_ENTRY_INFORMATION};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Ioctl::*;
use windows::Win32::System::IO::{DeviceIoControl, IO_STATUS_BLOCK, OVERLAPPED};

#[path = "mft_record.rs"]
mod record;

use record::{data_runs, fixup, i64_at, parse_record, runs, u64_at, FRN_MASK, SECTOR_STRIDE};
pub(crate) use record::{usn_records, UsnRecord};

#[cfg(test)]
use record::{RecordMeta, ATTR_DATA, ATTR_END, ATTR_REPARSE_POINT, ATTR_STANDARD_INFORMATION, RECORD_IN_USE};

const FIRST_USER_RECORD: u64 = 16;
const IO_BUFFER: usize = 1 << 20;
const MFT_CHUNK: u64 = 4 << 20;
const IO_ALIGN: usize = 4096;
const LINKS_BUFFER: usize = 64 * 1024;

impl UsnRecord<'_> {
    fn is_dir(&self) -> bool {
        self.attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0
    }

    fn name_into(&self, wide: &mut Vec<u16>, out: &mut Vec<u8>) {
        wide.clear();
        wide.extend(self.name.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])));
        out.clear();
        name::push_utf16(out, wide);
    }
}

pub(crate) struct Hidden {
    root: u64,
    dirs: HashSet<u64>,
}

fn metafile(frn: u64) -> bool {
    frn & FRN_MASK < FIRST_USER_RECORD
}

impl Hidden {
    pub fn new(root: u64) -> Self {
        Self { root, dirs: HashSet::new() }
    }

    fn hides(&self, parent: u64) -> bool {
        (parent != self.root && metafile(parent)) || self.dirs.contains(&parent)
    }

    pub fn admit(&mut self, frn: u64, parent: u64, dir: bool) -> bool {
        if frn == self.root {
            return false;
        }
        let hidden = metafile(frn) || self.hides(parent);
        if hidden && dir {
            self.dirs.insert(frn);
        }
        !hidden
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Change {
    Remove(u64),
    Hide(u64),
    Upsert { frn: u64, parent: u64, name: Vec<u8>, attrs: u32, time: i64, relinked: bool },
}

#[derive(Default)]
pub(crate) struct Coalesce {
    slot: HashMap<u64, usize>,
    changes: Vec<Option<Change>>,
    wide: Vec<u16>,
}

impl Coalesce {
    pub fn push(&mut self, r: &UsnRecord<'_>, hidden: &mut Hidden) {
        if r.frn == hidden.root {
            return;
        }
        let admitted = hidden.admit(r.frn, r.parent, r.is_dir());
        let renaming_away = r.reason & USN_REASON_RENAME_OLD_NAME != 0 && r.reason & USN_REASON_RENAME_NEW_NAME == 0;
        let change = if !admitted && !r.is_dir() && !metafile(r.frn) && r.reason & USN_REASON_FILE_DELETE == 0 {
            Some(Change::Hide(r.frn))
        } else if !admitted || r.reason & USN_REASON_FILE_DELETE != 0 {
            Some(Change::Remove(r.frn))
        } else if renaming_away {
            None
        } else {
            let mut name = Vec::new();
            r.name_into(&mut self.wide, &mut name);
            Some(Change::Upsert { frn: r.frn, parent: r.parent, name, attrs: r.attrs, time: r.time, relinked: r.reason & USN_REASON_HARD_LINK_CHANGE != 0 })
        };
        match self.slot.get(&r.frn) {
            Some(&k) => self.changes[k] = change,
            None => {
                self.slot.insert(r.frn, self.changes.len());
                self.changes.push(change);
            }
        }
    }

    pub fn finish(self) -> impl Iterator<Item = Change> {
        self.changes.into_iter().flatten()
    }
}

struct Aligned {
    raw: Vec<u8>,
    at: usize,
    len: usize,
}

impl Aligned {
    fn new(len: usize) -> Self {
        let raw = vec![0u8; len + IO_ALIGN];
        let at = raw.as_ptr().align_offset(IO_ALIGN);
        Self { raw, at, len }
    }

    fn bytes(&mut self, len: usize) -> &mut [u8] {
        &mut self.raw[self.at..self.at + len.min(self.len)]
    }
}

fn read_at(volume: HANDLE, offset: u64, buf: &mut [u8]) -> Result<(), PlatformError> {
    let mut ov = OVERLAPPED::default();
    ov.Anonymous.Anonymous.Offset = offset as u32;
    ov.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
    let mut got = 0u32;
    unsafe { ReadFile(volume, Some(buf), Some(&mut got), Some(&mut ov)) }.map_err(err)?;
    if got as usize != buf.len() {
        return Err(PlatformError::new(-1, "short read from the volume"));
    }
    Ok(())
}

fn volume_data(volume: HANDLE) -> Result<NTFS_VOLUME_DATA_BUFFER, PlatformError> {
    let mut vd = NTFS_VOLUME_DATA_BUFFER::default();
    let mut got = 0u32;
    unsafe { DeviceIoControl(volume, FSCTL_GET_NTFS_VOLUME_DATA, None, 0, Some(&mut vd as *mut _ as _), size_of::<NTFS_VOLUME_DATA_BUFFER>() as u32, Some(&mut got), None) }.map_err(err)?;
    Ok(vd)
}

pub(crate) fn query_journal(volume: HANDLE) -> windows::core::Result<USN_JOURNAL_DATA_V0> {
    let mut j = USN_JOURNAL_DATA_V0::default();
    let mut got = 0u32;
    unsafe { DeviceIoControl(volume, FSCTL_QUERY_USN_JOURNAL, None, 0, Some(&mut j as *mut _ as _), size_of::<USN_JOURNAL_DATA_V0>() as u32, Some(&mut got), None) }?;
    Ok(j)
}

#[derive(Debug, Clone, Copy, Default)]
struct Meta {
    size: u64,
    modified: i64,
    tag: u32,
    sequence: u16,
    known: bool,
    sized: bool,
}

fn cancelled() -> PlatformError {
    PlatformError::cancelled(-1, "cancelled")
}

fn read_mft<S: IndexSink>(volume: HANDLE, sink: &mut S) -> Result<Vec<Meta>, PlatformError> {
    let vd = volume_data(volume)?;
    let cluster = vd.BytesPerCluster as u64;
    let rec_size = vd.BytesPerFileRecordSegment as usize;
    if cluster == 0 || rec_size < 2 * SECTOR_STRIDE || !rec_size.is_multiple_of(SECTOR_STRIDE) || vd.MftStartLcn <= 0 {
        return Err(PlatformError::new(-1, "unexpected NTFS geometry"));
    }
    let count = (vd.MftValidDataLength.max(0) as u64 / rec_size as u64) as usize;
    let chunk = (MFT_CHUNK / cluster).max(rec_size as u64 / cluster + 1);
    let mut buf = Aligned::new((chunk * cluster) as usize);
    let first = (rec_size as u64).div_ceil(cluster) * cluster;
    let rec0 = buf.bytes(first as usize);
    read_at(volume, vd.MftStartLcn as u64 * cluster, rec0)?;
    let rec0 = &mut rec0[..rec_size];
    let extents = if fixup(rec0) { data_runs(rec0).and_then(runs) } else { None };
    let extents = extents.ok_or_else(|| PlatformError::new(-1, "cannot decode the $MFT data runs"))?;
    let mut meta = vec![Meta::default(); count];
    let mut extension: Vec<(usize, u64)> = Vec::new();
    let mut pending = Vec::new();
    let mut next = 0usize;
    'extents: for (lcn, len) in extents {
        let Some(lcn) = lcn else { return Err(PlatformError::new(-1, "sparse $MFT extent")) };
        let mut done = 0u64;
        while done < len {
            let n = chunk.min(len - done);
            let bytes = buf.bytes((n * cluster) as usize);
            read_at(volume, (lcn + done) * cluster, bytes)?;
            done += n;
            if !record::feed_records(bytes, rec_size, &mut pending, |rec| {
                if next >= count {
                    return false;
                }
                if let Some(m) = if fixup(rec) { parse_record(rec) } else { None } {
                    if m.base == 0 {
                        meta[next] = Meta { size: m.size.unwrap_or(0), modified: m.modified.unwrap_or(0), tag: m.reparse_tag, sequence: m.sequence, known: true, sized: m.size.is_some() };
                    } else if let Some(size) = m.size {
                        extension.push((m.base as usize, size));
                    }
                }
                next += 1;
                true
            }) {
                break 'extents;
            }
            sink.progress(next as u64, 2 * count as u64);
            if sink.cancelled() {
                return Err(cancelled());
            }
        }
    }
    for (base, size) in extension {
        if let Some(m) = meta.get_mut(base).filter(|m| m.known && !m.sized) {
            m.size = size;
            m.sized = true;
        }
    }
    Ok(meta)
}

fn links(file: &OwnedHandle) -> Option<Vec<(u64, Vec<u8>)>> {
    let mut buf = vec![0u64; LINKS_BUFFER / 8];
    let mut iosb = IO_STATUS_BLOCK::default();
    let status = unsafe { NtQueryInformationFile(HANDLE(file.as_raw_handle()), &mut iosb, buf.as_mut_ptr() as _, LINKS_BUFFER as u32, FileHardLinkInformation) };
    if status.is_err() {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, iosb.Information.min(LINKS_BUFFER)) };
    let mut at = offset_of!(FILE_LINKS_INFORMATION, Entry);
    let mut found = Vec::new();
    loop {
        let entry = bytes.get(at..)?;
        let u32_at = |offset: usize| entry.get(offset..offset + 4)?.try_into().ok().map(u32::from_le_bytes);
        let next = u32_at(offset_of!(FILE_LINK_ENTRY_INFORMATION, NextEntryOffset))? as usize;
        let parent = u64_at(entry, offset_of!(FILE_LINK_ENTRY_INFORMATION, ParentFileId))?;
        let units = u32_at(offset_of!(FILE_LINK_ENTRY_INFORMATION, FileNameLength))? as usize;
        let name = entry.get(offset_of!(FILE_LINK_ENTRY_INFORMATION, FileName)..)?.get(..units.checked_mul(2)?)?;
        let wide: Vec<u16> = name.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        let mut leaf = Vec::new();
        name::push_utf16(&mut leaf, &wide);
        found.push((parent, leaf));
        if next == 0 {
            return Some(found);
        }
        at += next;
    }
}

struct Stat {
    size: u64,
    modified: i64,
    attrs: u32,
    links: Option<Vec<(u64, Vec<u8>)>>,
}

fn stat(root: &OwnedHandle, frn: u64, relinked: bool) -> Option<Stat> {
    let h = crate::fs::open_by_id(root, frn, FILE_READ_ATTRIBUTES.0).ok()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(h.as_raw_handle()), &mut info) }.ok()?;
    let mut tag = FILE_ATTRIBUTE_TAG_INFO::default();
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        let _ = unsafe { GetFileInformationByHandleEx(HANDLE(h.as_raw_handle()), FileAttributeTagInfo, &mut tag as *mut _ as _, size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32) };
    }
    let dir = info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
    let size = if dir { 0 } else { ((info.nFileSizeHigh as u64) << 32) | info.nFileSizeLow as u64 };
    let modified = ((info.ftLastWriteTime.dwHighDateTime as i64) << 32) | info.ftLastWriteTime.dwLowDateTime as i64;
    Some(Stat { size, modified, attrs: map_attrs(info.dwFileAttributes, tag.ReparseTag), links: if relinked { links(&h) } else { None } })
}

fn visible_link(links: Vec<(u64, Vec<u8>)>, hidden: &Hidden) -> Option<(u64, Vec<u8>)> {
    links.into_iter().find(|(parent, _)| !hidden.hides(*parent))
}

fn surviving(links: Option<Vec<(u64, Vec<u8>)>>, parent: u64, name: Vec<u8>, hidden: &Hidden) -> (u64, Vec<u8>) {
    match links {
        Some(links) if !links.contains(&(parent, name.clone())) => visible_link(links, hidden).unwrap_or((parent, name)),
        _ => (parent, name),
    }
}

struct Ntfs {
    volume: OwnedHandle,
    root: OwnedHandle,
    root_id: u64,
    journal: u64,
    hidden: Hidden,
}

fn open_ntfs(root: &FsPath) -> Result<Ntfs, PlatformError> {
    let device: Vec<u16> = format!(r"\\.\{}", volume_id(root)).encode_utf16().chain(Some(0)).collect();
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    let volume = crate::fs::open_existing(&device, GENERIC_READ.0, share, FILE_FLAGS_AND_ATTRIBUTES(0)).map_err(err)?;
    crate::io_priority::idle(HANDLE(volume.as_raw_handle()));
    let journal = query_journal(HANDLE(volume.as_raw_handle())).map_err(err)?;
    let dir = open_dir(root, FILE_READ_ATTRIBUTES.0, false).map_err(|e| PlatformError::new(e.code, format!("cannot open {}", root.display())))?;
    let root_id = file_id(root).ok_or_else(|| PlatformError::new(-1, format!("cannot identify {}", root.display())))?;
    Ok(Ntfs { volume, root: dir, root_id, journal: journal.UsnJournalID, hidden: Hidden::new(root_id) })
}

fn invalid_page() -> PlatformError {
    PlatformError::new(-1, "invalid USN record page")
}

fn enumerate<'b>(volume: &OwnedHandle, start: u64, buf: &'b mut [u64]) -> Result<Option<(u64, &'b [u8])>, PlatformError> {
    let input = MFT_ENUM_DATA_V0 { StartFileReferenceNumber: start, LowUsn: 0, HighUsn: i64::MAX };
    let len = size_of_val(buf);
    let mut got = 0u32;
    let r = unsafe { DeviceIoControl(HANDLE(volume.as_raw_handle()), FSCTL_ENUM_USN_DATA, Some(&input as *const _ as _), size_of::<MFT_ENUM_DATA_V0>() as u32, Some(buf.as_mut_ptr() as _), len as u32, Some(&mut got), None) };
    if let Err(e) = r {
        return if WIN32_ERROR::from_error(&e) == Some(ERROR_HANDLE_EOF) { Ok(None) } else { Err(err(e)) };
    }
    let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, (got as usize).min(len)) };
    let after = u64_at(bytes, 0).ok_or_else(invalid_page)?;
    Ok(Some((after, &bytes[8..])))
}

impl Ntfs {
    fn find_hidden(&mut self) -> Result<(), PlatformError> {
        let mut buf = vec![0u64; IO_BUFFER / 8];
        if let Some((_, records)) = enumerate(&self.volume, 0, &mut buf)? {
            for r in usn_records(records) {
                let r = r.map_err(|()| invalid_page())?;
                self.hidden.admit(r.frn, r.parent, r.is_dir());
            }
        }
        Ok(())
    }

    fn prepare<S: IndexSink>(&self, sink: &mut S) -> Result<(USN_JOURNAL_DATA_V0, Vec<Meta>), PlatformError> {
        let journal = query_journal(HANDLE(self.volume.as_raw_handle())).map_err(err)?;
        Ok((journal, read_mft(HANDLE(self.volume.as_raw_handle()), sink)?))
    }

    fn emit<S: IndexSink>(&mut self, journal: USN_JOURNAL_DATA_V0, meta: &[Meta], sink: &mut S) -> Result<Checkpoint, PlatformError> {
        self.journal = journal.UsnJournalID;
        self.hidden = Hidden::new(self.root_id);
        sink.upsert(&IndexRecord { id: self.root_id, parent: self.root_id, name: b".", size: 0, modified: 0, attrs: attr::DIR });
        let total = meta.len() as u64;
        let mut start = 0;
        let mut buf = vec![0u64; IO_BUFFER / 8];
        let (mut wide, mut leaf) = (Vec::new(), Vec::new());
        while let Some((after, records)) = enumerate(&self.volume, start, &mut buf)? {
            for r in usn_records(records) {
                let r = r.map_err(|()| invalid_page())?;
                if !self.hidden.admit(r.frn, r.parent, r.is_dir()) {
                    continue;
                }
                let m = meta.get((r.frn & FRN_MASK) as usize).filter(|m| m.known && m.sequence == (r.frn >> 48) as u16).copied().unwrap_or_default();
                r.name_into(&mut wide, &mut leaf);
                let size = if r.is_dir() { 0 } else { m.size };
                sink.upsert(&IndexRecord { id: r.frn, parent: r.parent, name: &leaf, size, modified: m.modified, attrs: map_attrs(r.attrs, m.tag) });
            }
            if after & FRN_MASK <= start & FRN_MASK {
                break;
            }
            start = after;
            sink.progress(total + (after & FRN_MASK).min(total), 2 * total.max(1));
            if sink.cancelled() {
                return Err(cancelled());
            }
        }
        Ok(Checkpoint { journal: journal.UsnJournalID, next: journal.NextUsn })
    }

    fn changes<S: IndexSink>(&mut self, from: Checkpoint, sink: &mut S) -> Result<Option<Checkpoint>, PlatformError> {
        let Ok(journal) = query_journal(HANDLE(self.volume.as_raw_handle())) else { return Ok(None) };
        if journal.UsnJournalID != from.journal || from.next < journal.FirstUsn || from.next < journal.LowestValidUsn {
            return Ok(None);
        }
        let mut pending = Coalesce::default();
        let mut next = from.next;
        let mut buf = vec![0u64; IO_BUFFER / 8];
        loop {
            let input = READ_USN_JOURNAL_DATA_V0 { StartUsn: next, ReasonMask: u32::MAX, ReturnOnlyOnClose: 0, Timeout: 0, BytesToWaitFor: 0, UsnJournalID: from.journal };
            let mut got = 0u32;
            let r = unsafe { DeviceIoControl(HANDLE(self.volume.as_raw_handle()), FSCTL_READ_USN_JOURNAL, Some(&input as *const _ as _), size_of::<READ_USN_JOURNAL_DATA_V0>() as u32, Some(buf.as_mut_ptr() as _), IO_BUFFER as u32, Some(&mut got), None) };
            if let Err(e) = r {
                return match WIN32_ERROR::from_error(&e) {
                    Some(ERROR_JOURNAL_ENTRY_DELETED | ERROR_JOURNAL_DELETE_IN_PROGRESS | ERROR_JOURNAL_NOT_ACTIVE) => Ok(None),
                    _ => Err(err(e)),
                };
            }
            let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, (got as usize).min(IO_BUFFER)) };
            let Some(after) = i64_at(bytes, 0) else { return Ok(None) };
            for r in usn_records(&bytes[8..]) {
                let Ok(r) = r else {
                    return Ok(None);
                };
                pending.push(&r, &mut self.hidden);
            }
            let caught_up = bytes.len() <= 8 || after <= next;
            next = next.max(after);
            if caught_up {
                break;
            }
        }
        for change in pending.finish() {
            match change {
                Change::Remove(frn) => sink.remove(frn),
                Change::Hide(frn) => {
                    let found = stat(&self.root, frn, true).and_then(|mut file| Some((visible_link(file.links.take()?, &self.hidden)?, file)));
                    match found {
                        Some(((parent, name), Stat { size, modified, attrs, .. })) => sink.upsert(&IndexRecord { id: frn, parent, name: &name, size, modified, attrs }),
                        None => sink.remove(frn),
                    }
                }
                Change::Upsert { frn, parent, name, attrs, time, relinked } => {
                    let Stat { size, modified, attrs, links } = stat(&self.root, frn, relinked).unwrap_or(Stat { size: 0, modified: time, attrs: map_attrs(attrs, 0), links: None });
                    let (parent, name) = surviving(links, parent, name, &self.hidden);
                    sink.upsert(&IndexRecord { id: frn, parent, name: &name, size, modified, attrs });
                }
            }
        }
        Ok(Some(Checkpoint { journal: from.journal, next }))
    }
}

enum Mode {
    Mft(Box<Ntfs>),
    Walk,
}

pub struct MftIndex {
    volumes: Vec<(FsPath, VolumeInfo)>,
    walk: WalkIndex,
    modes: HashMap<String, Mode>,
    follow: bool,
}

fn describe(root: &FsPath) -> VolumeInfo {
    let wide = root.to_wide(true);
    let (mut label, mut fs) = ([0u16; 261], [0u16; 261]);
    let _ = unsafe { GetVolumeInformationW(PCWSTR(wide.as_ptr()), Some(&mut label), None, None, None, Some(&mut fs)) };
    let text = |w: &[u16]| String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())]);
    VolumeInfo { id: volume_id(root), label: text(&label), file_system: text(&fs), files: 0, state: VolumeState::Scanning { progress: 0.0 } }
}

impl MftIndex {
    pub fn with_roots(roots: Vec<FsPath>) -> Self {
        let volumes = roots.iter().map(|r| (r.clone(), describe(r))).collect();
        Self { volumes, walk: WalkIndex::with_roots(roots), modes: HashMap::new(), follow: false }
    }

    pub fn retarget(&mut self, roots: Vec<FsPath>) -> bool {
        if !self.walk.retarget(roots.clone()) {
            return false;
        }
        self.volumes.retain(|(r, _)| roots.contains(r));
        for r in roots {
            if !self.volumes.iter().any(|(o, _)| *o == r) {
                let info = describe(&r);
                self.volumes.push((r, info));
            }
        }
        self.modes.retain(|id, _| self.volumes.iter().any(|(_, v)| v.id == *id));
        true
    }

    fn volume(&self, id: &str) -> Result<&(FsPath, VolumeInfo), PlatformError> {
        self.volumes.iter().find(|(_, v)| v.id == id).ok_or_else(|| PlatformError::new(-1, format!("unknown volume {id}")))
    }

    fn ntfs(&self, id: &str) -> Result<Option<Ntfs>, PlatformError> {
        let (root, info) = self.volume(id)?;
        Ok(if info.file_system == "NTFS" { open_ntfs(root).ok() } else { None })
    }
}

impl IndexSource for MftIndex {
    fn new() -> Result<Self, PlatformError> {
        Ok(Self { follow: true, ..Self::with_roots(fixed_drives()) })
    }

    fn refresh(&mut self) -> bool {
        self.follow && self.retarget(fixed_drives())
    }

    fn volumes(&self) -> Result<Vec<VolumeInfo>, PlatformError> {
        Ok(self.volumes.iter().map(|(_, v)| v.clone()).collect())
    }

    fn scan<S: IndexSink>(&mut self, volume: &str, sink: &mut S) -> Result<Checkpoint, PlatformError> {
        self.modes.remove(volume);
        if let Some(mut n) = self.ntfs(volume)? {
            if let Ok((journal, meta)) = n.prepare(sink) {
                let cp = n.emit(journal, &meta, sink)?;
                self.modes.insert(volume.to_owned(), Mode::Mft(Box::new(n)));
                return Ok(cp);
            }
        }
        let cp = self.walk.scan(volume, sink)?;
        self.modes.insert(volume.to_owned(), Mode::Walk);
        Ok(cp)
    }

    fn changes<S: IndexSink>(&mut self, volume: &str, from: Checkpoint, sink: &mut S) -> Result<Option<Checkpoint>, PlatformError> {
        if !self.modes.contains_key(volume) {
            match self.ntfs(volume)? {
                Some(mut n) if n.journal == from.journal => {
                    n.find_hidden()?;
                    self.modes.insert(volume.to_owned(), Mode::Mft(Box::new(n)));
                }
                _ => return Ok(None),
            }
        }
        match self.modes.get_mut(volume) {
            Some(Mode::Mft(n)) => n.changes(from, sink),
            Some(Mode::Walk) => self.walk.changes(volume, from, sink),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
#[path = "../test/mft.rs"]
mod tests;
