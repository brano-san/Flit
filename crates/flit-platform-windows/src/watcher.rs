use crate::fs::{map_attrs, open_dir};
use crossbeam_channel::Sender;
use flit_core::listing::{ChangeKind, DirChange, Meta};
use flit_core::path::PathKind;
use flit_core::{name, FsPath, ProviderEvent, TabId};
use flit_platform::{PlatformError, Wake, Watcher};
use std::collections::HashMap;
use std::mem::offset_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::{Arc, Mutex, MutexGuard};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::{CancelIoEx, CreateIoCompletionPort, GetQueuedCompletionStatus, PostQueuedCompletionStatus, OVERLAPPED};
use windows::Win32::System::Threading::INFINITE;

const BUFFER: usize = 64 * 1024;
const QUIT: usize = 0;

type Record = FILE_NOTIFY_EXTENDED_INFORMATION;

pub struct DirWatcher {
    port: Arc<OwnedHandle>,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    slots: HashMap<usize, Watch>,
    by_tab: HashMap<TabId, Vec<usize>>,
    latest: HashMap<TabId, u64>,
    last_key: usize,
}

impl State {
    fn close(&mut self, key: usize) {
        self.slots.remove(&key);
    }

    fn stop(&mut self, key: usize) {
        if let Some(w) = self.slots.get_mut(&key) {
            w.cancel();
        }
    }

    fn stop_tab(&mut self, tab: TabId) {
        for k in self.by_tab.remove(&tab).unwrap_or_default() {
            self.stop(k);
        }
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

fn completion_port() -> windows::core::Result<OwnedHandle> {
    unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, None, 0, 1).map(|h| OwnedHandle::from_raw_handle(h.0)) }
}

impl Watcher for DirWatcher {
    fn new(events: Sender<ProviderEvent>, wake: Wake) -> Result<Self, PlatformError> {
        let port = Arc::new(completion_port().map_err(crate::err)?);
        let state = Arc::new(Mutex::new(State::default()));
        let (thread_port, thread_state) = (port.clone(), state.clone());
        std::thread::Builder::new().name("flit-watcher".into()).spawn(move || run(&thread_port, &thread_state, events, wake)).map_err(|e| PlatformError::new(-1, format!("cannot start watcher: {e}")))?;
        Ok(Self { port, state })
    }

    fn watch(&mut self, tab: TabId, gen: u64, dir: Option<&FsPath>) {
        match dir {
            Some(d) if d.kind() == PathKind::RecycleBin => {
                let roots = crate::recycle::roots();
                self.watch_bins(tab, gen, &roots);
            }
            Some(d) if flit_core::library::is_library(d) => self.watch_all(tab, gen, Some(&crate::library::folders(d)), true),
            _ => self.watch_all(tab, gen, dir.map(std::slice::from_ref), false),
        }
    }
}

impl DirWatcher {
    fn watch_bins(&mut self, tab: TabId, gen: u64, roots: &[FsPath]) {
        let dirs: Vec<_> = roots
            .iter()
            .filter_map(|root| {
                let mut path = root.clone();
                while !path.is_root() && open_dir(&path, FILE_LIST_DIRECTORY.0, true).is_err() {
                    path = path.parent()?;
                }
                Some(path)
            })
            .collect();
        self.watch_all(tab, gen, Some(&dirs), true);
    }

    pub(crate) fn watch_all(&mut self, tab: TabId, gen: u64, dirs: Option<&[FsPath]>, rescan: bool) {
        let dirs = {
            let mut st = lock(&self.state);
            if st.latest.get(&tab).is_some_and(|&newest| newest > gen) {
                return;
            }
            st.stop_tab(tab);
            let Some(dirs) = dirs else {
                st.latest.remove(&tab);
                return;
            };
            st.latest.insert(tab, gen);
            dirs
        };
        let opened: Vec<(&FsPath, OwnedHandle)> = dirs.iter().filter_map(|d| Some((d, open_dir(d, FILE_LIST_DIRECTORY.0, true).ok()?))).collect();
        let mut st = lock(&self.state);
        let mut keys = Vec::new();
        for (path, h) in opened {
            st.last_key += 1;
            let key = st.last_key;
            if unsafe { CreateIoCompletionPort(HANDLE(h.as_raw_handle()), Some(HANDLE(self.port.as_raw_handle())), key, 0) }.is_err() {
                continue;
            }
            st.slots.insert(key, Watch { tab, gen, path: path.clone(), dir: h, ov: Box::default(), buf: vec![0u64; BUFFER / 8], closing: false, rescan, extended: true });
            if st.slots.get_mut(&key).is_some_and(Watch::issue) {
                keys.push(key);
            } else {
                st.close(key);
            }
        }
        if !keys.is_empty() {
            st.by_tab.insert(tab, keys);
        }
    }
}

impl Drop for DirWatcher {
    fn drop(&mut self) {
        unsafe {
            let _ = PostQueuedCompletionStatus(HANDLE(self.port.as_raw_handle()), 0, QUIT, None);
        }
    }
}

struct Watch {
    tab: TabId,
    gen: u64,
    path: FsPath,
    dir: OwnedHandle,
    ov: Box<OVERLAPPED>,
    buf: Vec<u64>,
    closing: bool,
    rescan: bool,
    extended: bool,
}

unsafe impl Send for Watch {}

impl Watch {
    fn issue(&mut self) -> bool {
        if self.extended && self.read(ReadDirectoryNotifyExtendedInformation) {
            return true;
        }
        self.extended = false;
        self.read(ReadDirectoryNotifyInformation)
    }

    fn read(&mut self, class: READ_DIRECTORY_NOTIFY_INFORMATION_CLASS) -> bool {
        let filter = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_ATTRIBUTES | FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_CREATION;
        *self.ov = OVERLAPPED::default();
        unsafe { ReadDirectoryChangesExW(HANDLE(self.dir.as_raw_handle()), self.buf.as_mut_ptr() as _, BUFFER as u32, false, filter, None, Some(&mut *self.ov), None, class).is_ok() }
    }

    fn cancel(&mut self) {
        self.closing = true;
        unsafe {
            let _ = CancelIoEx(HANDLE(self.dir.as_raw_handle()), Some(&*self.ov));
        }
    }

    fn bytes(&self, len: usize) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.buf.as_ptr() as *const u8, len.min(BUFFER)) }
    }
}

pub(crate) struct Notice {
    pub kind: ChangeKind,
    pub name: Vec<u16>,
    pub meta: Meta,
}

fn u32_at(buf: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(buf.get(at..at + 4)?.try_into().ok()?))
}

fn i64_at(buf: &[u8], at: usize) -> Option<i64> {
    Some(i64::from_le_bytes(buf.get(at..at + 8)?.try_into().ok()?))
}

fn notice_at(buf: &[u8], off: usize) -> Option<(Option<Notice>, u32)> {
    let name_len = u32_at(buf, off + offset_of!(Record, FileNameLength))? as usize;
    let name_at = off + offset_of!(Record, FileName);
    let name = buf.get(name_at..name_at + name_len)?;
    let attrs = map_attrs(u32_at(buf, off + offset_of!(Record, FileAttributes))?, u32_at(buf, off + offset_of!(Record, Anonymous))?);
    let meta = Meta { size: i64_at(buf, off + offset_of!(Record, FileSize))? as u64, modified: i64_at(buf, off + offset_of!(Record, LastModificationTime))?, created: i64_at(buf, off + offset_of!(Record, CreationTime))?, attrs };
    let kind = change_kind(u32_at(buf, off + offset_of!(Record, Action))?);
    Some((kind.map(|kind| Notice { kind, name: wide_name(name), meta }), u32_at(buf, off + offset_of!(Record, NextEntryOffset))?))
}

fn change_kind(action: u32) -> Option<ChangeKind> {
    match FILE_ACTION(action) {
        FILE_ACTION_ADDED | FILE_ACTION_RENAMED_NEW_NAME => Some(ChangeKind::Added),
        FILE_ACTION_REMOVED | FILE_ACTION_RENAMED_OLD_NAME => Some(ChangeKind::Removed),
        FILE_ACTION_MODIFIED => Some(ChangeKind::Modified),
        _ => None,
    }
}

fn wide_name(bytes: &[u8]) -> Vec<u16> {
    bytes.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
}

fn plain_notice_at(buf: &[u8], off: usize) -> Option<(Option<Notice>, u32)> {
    type Plain = FILE_NOTIFY_INFORMATION;
    let name_len = u32_at(buf, off + offset_of!(Plain, FileNameLength))? as usize;
    let name_at = off + offset_of!(Plain, FileName);
    let name = buf.get(name_at..name_at + name_len)?;
    let kind = change_kind(u32_at(buf, off + offset_of!(Plain, Action))?);
    Some((kind.map(|kind| Notice { kind, name: wide_name(name), meta: Meta::default() }), u32_at(buf, off + offset_of!(Plain, NextEntryOffset))?))
}

pub(crate) fn notices(buf: &[u8]) -> Option<Vec<Notice>> {
    records(buf, notice_at)
}

pub(crate) fn plain_notices(buf: &[u8]) -> Option<Vec<Notice>> {
    records(buf, plain_notice_at)
}

pub(crate) fn records<T>(buf: &[u8], at: impl Fn(&[u8], usize) -> Option<(Option<T>, u32)>) -> Option<Vec<T>> {
    let mut out = Vec::new();
    let mut off = 0usize;
    loop {
        let (notice, next) = at(buf, off)?;
        out.extend(notice);
        if next == 0 {
            return Some(out);
        }
        off += next as usize;
    }
}

pub(crate) fn short_alias(name: &[u16]) -> bool {
    let is = |c: u16, ch: u8| c == ch as u16;
    let (base, ext) = match name.iter().rposition(|&c| is(c, b'.')) {
        Some(dot) => (&name[..dot], &name[dot + 1..]),
        None => (name, &[][..]),
    };
    let Some(tilde) = base.iter().rposition(|&c| is(c, b'~')) else { return false };
    let digits = &base[tilde + 1..];
    base.len() <= 8 && ext.len() <= 3 && !base.iter().any(|&c| is(c, b'.')) && !digits.is_empty() && digits.iter().all(|&c| (b'0' as u16..=b'9' as u16).contains(&c))
}

fn long_name(dir: &FsPath, alias: &[u16]) -> Option<Vec<u16>> {
    let mut short = Vec::new();
    name::push_utf16(&mut short, alias);
    let path = dir.join(&short).to_wide(true);
    let need = unsafe { GetLongPathNameW(PCWSTR(path.as_ptr()), None) } as usize;
    if need == 0 {
        return None;
    }
    let mut full = vec![0u16; need];
    let n = unsafe { GetLongPathNameW(PCWSTR(path.as_ptr()), Some(&mut full)) } as usize;
    if n == 0 || n >= need {
        return None;
    }
    let start = full[..n].iter().rposition(|&c| c == b'\\' as u16).map_or(0, |i| i + 1);
    Some(full[start..n].to_vec()).filter(|n| !n.is_empty())
}

fn changes(dir: &FsPath, notices: Vec<Notice>, extended: bool) -> Option<Vec<DirChange>> {
    notices
        .into_iter()
        .filter_map(|mut notice| {
            notice.meta = crate::fs::operation_entry(&notice.name, notice.meta)?;
            Some(notice)
        })
        .map(|n| {
            let wide = match short_alias(&n.name) {
                false => n.name,
                true if n.kind == ChangeKind::Removed => return None,
                true => long_name(dir, &n.name)?,
            };
            let mut name = Vec::with_capacity(wide.len());
            name::push_utf16(&mut name, &wide);
            let meta = match n.kind {
                ChangeKind::Removed => None,
                _ if extended => Some(n.meta),
                _ => Some(crate::fs::operation_entry(&wide, crate::engine::stat(&dir.join(&name))?)?),
            };
            Some(DirChange { label: flit_core::listing::Label::Keep, kind: n.kind, name, meta })
        })
        .collect()
}

fn run(port: &OwnedHandle, state: &Mutex<State>, events: Sender<ProviderEvent>, wake: Wake) {
    let mut quitting = false;
    loop {
        let (mut n, mut key, mut ov) = (0u32, 0usize, std::ptr::null_mut::<OVERLAPPED>());
        let ok = unsafe { GetQueuedCompletionStatus(HANDLE(port.as_raw_handle()), &mut n, &mut key, &mut ov, INFINITE) }.is_ok();
        if !ok && ov.is_null() {
            break;
        }
        let mut st = lock(state);
        if key == QUIT {
            quitting = true;
            let keys: Vec<usize> = st.slots.keys().copied().collect();
            keys.into_iter().for_each(|k| st.stop(k));
        } else if quitting {
            st.close(key);
        }
        if quitting {
            if st.slots.is_empty() {
                break;
            }
            continue;
        }
        let Some(w) = st.slots.get_mut(&key) else { continue };
        if w.closing {
            st.close(key);
            continue;
        }
        let (tab, gen, extended) = (w.tab, w.gen, w.extended);
        if !ok && extended {
            w.extended = false;
            if w.issue() {
                continue;
            }
        }
        let parse = if extended { notices } else { plain_notices };
        let found = if ok && n > 0 && !w.rescan { parse(w.bytes(n as usize)).map(|list| (list, w.path.clone())) } else { None };
        if !ok || !w.issue() {
            st.by_tab.retain(|_, v| {
                v.retain(|k| *k != key);
                !v.is_empty()
            });
            st.close(key);
        }
        drop(st);
        let ev = match found.and_then(|(list, dir)| changes(&dir, list, extended)) {
            Some(changes) if changes.is_empty() => continue,
            Some(changes) => ProviderEvent::Changes { tab, gen, changes },
            None => ProviderEvent::Rescan { tab, gen },
        };
        let _ = events.send(ev);
        wake();
    }
}

#[cfg(test)]
#[path = "../test/watcher.rs"]
mod tests;
