use crate::fs::{hidden_list_in, host, mark_listed_hidden, stat_path, HIDDEN_LIST};
use flit_core::listing::{ChangeKind, DirChange, Label};
use flit_core::{FsPath, ProviderEvent, TabId};
use flit_platform::{PlatformError, Wake, Watcher};
use crossbeam_channel::Sender;
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
use std::collections::{HashMap, HashSet};
use std::ffi::{CString, OsStr};
use std::fs::File;
use std::hash::Hash;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const COALESCE: Duration = Duration::from_millis(50);
const MASK: u32 = libc::IN_CREATE | libc::IN_DELETE | libc::IN_MOVED_FROM | libc::IN_MOVED_TO | libc::IN_MODIFY | libc::IN_ATTRIB | libc::IN_CLOSE_WRITE | libc::IN_DELETE_SELF | libc::IN_MOVE_SELF | libc::IN_ONLYDIR;
const RESCAN: u32 = libc::IN_DELETE_SELF | libc::IN_MOVE_SELF | libc::IN_IGNORED;
const HEADER: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Delivery {
    Detailed,
    Dirty,
}

pub enum Notice {
    Changes(Vec<DirChange>),
    Rescan,
}

struct Watches<K> {
    dirs: HashMap<i32, (PathBuf, Vec<K>)>,
    keys: HashMap<K, i32>,
}

pub struct Notify<K> {
    _keep_alive: io::PipeWriter,
    fd: Arc<File>,
    watches: Arc<Mutex<Watches<K>>>,
}

#[derive(Default)]
struct Pending {
    names: Vec<Vec<u8>>,
    seen: HashSet<Vec<u8>>,
    rescan: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl<K: Clone + Eq + Hash + Send + 'static> Notify<K> {
    pub fn new(emit: impl Fn(K, Notice) + Send + 'static) -> io::Result<Self> {
        Self::with_window(COALESCE, emit)
    }

    pub fn with_window(window: Duration, emit: impl Fn(K, Notice) + Send + 'static) -> io::Result<Self> {
        Self::start(window, Delivery::Detailed, emit)
    }

    pub(crate) fn dirty(emit: impl Fn(K) + Send + 'static) -> io::Result<Self> {
        Self::start(COALESCE, Delivery::Dirty, move |key, _| emit(key))
    }

    fn start(window: Duration, delivery: Delivery, emit: impl Fn(K, Notice) + Send + 'static) -> io::Result<Self> {
        let fd = Arc::new(File::from(inotify::init(CreateFlags::CLOEXEC)?));
        let watches = Arc::new(Mutex::new(Watches { dirs: HashMap::new(), keys: HashMap::new() }));
        let (rfd, rw) = (fd.clone(), watches.clone());
        let (shutdown, keep_alive) = io::pipe()?;
        std::thread::Builder::new().name("flit-inotify".into()).spawn(move || read_loop(&rfd, shutdown, &rw, window, delivery, &emit))?;
        Ok(Self { _keep_alive: keep_alive, fd, watches })
    }

    pub fn watch(&self, key: K, dir: &Path) -> io::Result<()> {
        self.unwatch(&key);
        let c = CString::new(dir.as_os_str().as_bytes()).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
        let mut w = lock(&self.watches);
        let wd = inotify::add_watch(&*self.fd, &c, WatchFlags::from_bits_retain(MASK))?;
        let (path, keys) = w.dirs.entry(wd).or_default();
        *path = dir.to_path_buf();
        keys.push(key.clone());
        w.keys.insert(key, wd);
        Ok(())
    }

    pub fn unwatch(&self, key: &K) -> bool {
        let mut w = lock(&self.watches);
        let Some(wd) = w.keys.remove(key) else { return false };
        if let Some((_, keys)) = w.dirs.get_mut(&wd) {
            keys.retain(|k| k != key);
            if keys.is_empty() {
                w.dirs.remove(&wd);
                let _ = inotify::remove_watch(&*self.fd, wd);
            }
        }
        true
    }
}

fn parse(buf: &[u8], pending: &mut HashMap<i32, Pending>, overflow: &mut bool) {
    let word = |at: usize| [buf[at], buf[at + 1], buf[at + 2], buf[at + 3]];
    let mut off = 0;
    while off + HEADER <= buf.len() {
        let (wd, mask, len) = (i32::from_ne_bytes(word(off)), u32::from_ne_bytes(word(off + 4)), u32::from_ne_bytes(word(off + 12)) as usize);
        let Some(raw) = buf.get(off + HEADER..off + HEADER + len) else {
            *overflow = true;
            return;
        };
        let name = &raw[..raw.iter().position(|&b| b == 0).unwrap_or(raw.len())];
        off += HEADER + len;
        if mask & libc::IN_Q_OVERFLOW != 0 {
            *overflow = true;
            continue;
        }
        let p = pending.entry(wd).or_default();
        if mask & RESCAN != 0 || (name.is_empty() && mask & libc::IN_ATTRIB != 0) {
            p.rescan = true;
        } else if !name.is_empty() && p.seen.insert(name.to_vec()) {
            p.names.push(name.to_vec());
        }
    }
    if off != buf.len() {
        *overflow = true;
    }
}

fn launcher_label(dir: &Path, name: &[u8], meta: &flit_core::listing::Meta, launchers: Option<&(Vec<PathBuf>, &str, String)>) -> Label {
    match launchers {
        Some((data, lang, system)) if name.ends_with(b".desktop") && meta.attrs & flit_core::listing::attr::DIR == 0 => crate::desktop::label(&dir.join(OsStr::from_bytes(name)), data, lang, system).map_or(Label::Clear, Label::Set),
        _ => Label::Keep,
    }
}

fn flush<K: Clone>(watches: &Mutex<Watches<K>>, pending: HashMap<i32, Pending>, overflow: bool, delivery: Delivery, emit: &dyn Fn(K, Notice)) {
    if overflow {
        let keys: Vec<_> = lock(watches).keys.keys().cloned().collect();
        for key in keys {
            emit(key, Notice::Rescan);
        }
        return;
    }
    let targets: Vec<(PathBuf, Vec<K>, Pending)> = {
        let w = lock(watches);
        pending.into_iter().filter_map(|(wd, p)| w.dirs.get(&wd).map(|(d, k)| (d.clone(), k.clone(), p))).collect()
    };
    for (dir, keys, p) in targets {
        if p.rescan || p.seen.contains(HIDDEN_LIST.to_bytes()) {
            keys.into_iter().for_each(|k| emit(k, Notice::Rescan));
            continue;
        }
        let mut names = p.names;
        names.retain(|name| !flit_platform::pending::is_stage_name(name));
        if names.is_empty() {
            continue;
        }
        if delivery == Delivery::Dirty {
            keys.into_iter().for_each(|k| emit(k, Notice::Rescan));
            continue;
        }
        let hidden = hidden_list_in(&dir);
        let launchers = names.iter().any(|name| name.ends_with(b".desktop")).then(|| (crate::desktop::data_dirs(), flit_core::i18n::lang().code(), std::env::var("LANG").unwrap_or_default()));
        let changes: Vec<DirChange> = names
            .into_iter()
            .map(|name| match stat_path(&dir.join(OsStr::from_bytes(&name))) {
                Ok(mut meta) => {
                    mark_listed_hidden(&mut meta, &name, &hidden);
                    let label = launcher_label(&dir, &name, &meta, launchers.as_ref());
                    DirChange { label, kind: ChangeKind::Added, name, meta: Some(meta) }
                }
                Err(_) => DirChange { label: Label::Keep, kind: ChangeKind::Removed, name, meta: None },
            })
            .collect();
        let mut keys = keys.into_iter();
        if let Some(last) = keys.next_back() {
            for key in keys {
                emit(key, Notice::Changes(changes.clone()));
            }
            emit(last, Notice::Changes(changes));
        }
    }
}

fn read_loop<K: Clone>(mut fd: &File, shutdown: io::PipeReader, watches: &Mutex<Watches<K>>, window: Duration, delivery: Delivery, emit: &dyn Fn(K, Notice)) {
    let mut buf = vec![0u8; 64 << 10];
    let mut pending = HashMap::new();
    let mut overflow = false;
    let mut deadline: Option<Instant> = None;
    let mut fds = [PollFd::new(fd, PollFlags::IN), PollFd::new(&shutdown, PollFlags::IN)];
    loop {
        let ms = deadline.map_or(-1, |d| d.saturating_duration_since(Instant::now()).as_micros().div_ceil(1000) as i32);
        let timeout = (ms >= 0).then(|| Timespec { tv_sec: (ms / 1000).into(), tv_nsec: ((ms % 1000) * 1_000_000).into() });
        let ready = match poll(&mut fds, timeout.as_ref()) {
            Ok(n) => n,
            Err(rustix::io::Errno::INTR) => 0,
            Err(_) => return,
        };
        if ready > 0 {
            if !fds[1].revents().is_empty() || !fds[0].revents().contains(PollFlags::IN) {
                return;
            }
            let n = match fd.read(&mut buf) {
                Ok(0) => return,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return,
            };
            parse(&buf[..n], &mut pending, &mut overflow);
            deadline.get_or_insert_with(|| Instant::now() + window);
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            flush(watches, std::mem::take(&mut pending), std::mem::take(&mut overflow), delivery, emit);
            deadline = None;
        }
    }
}

pub struct Inotify {
    notify: Notify<(TabId, u64)>,
    current: HashMap<TabId, u64>,
}

impl Watcher for Inotify {
    fn new(events: Sender<ProviderEvent>, wake: Wake) -> Result<Self, PlatformError> {
        let notify = Notify::new(move |(tab, gen), notice| {
            let _ = events.send(match notice {
                Notice::Changes(changes) => ProviderEvent::Changes { tab, gen, changes },
                Notice::Rescan => ProviderEvent::Rescan { tab, gen },
            });
            wake();
        })
        .map_err(|e| PlatformError::from_io(&e, format!("inotify: {e}")))?;
        Ok(Self { notify, current: HashMap::new() })
    }

    fn watch(&mut self, tab: TabId, gen: u64, dir: Option<&FsPath>) {
        if let Some(old) = self.current.remove(&tab) {
            self.notify.unwatch(&(tab, old));
        }
        let Some(path) = dir.and_then(host) else { return };
        match self.notify.watch((tab, gen), path) {
            Ok(()) => {
                self.current.insert(tab, gen);
            }
            Err(e) => eprintln!("flit: cannot watch {}: {e}", path.display()),
        }
    }
}

#[cfg(feature = "bench")]
#[path = "../benches/watches/inotify.rs"]
pub mod workload;

#[cfg(test)]
#[path = "../test/inotify.rs"]
mod tests;
