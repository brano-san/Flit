use crate::replay::FileSystem;
use flit_core::i18n::S;
use flit_core::undo::Stamp;
use flit_core::FsPath;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        LazyLock, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

const FORMAT: &[u8; 8] = b"FLITPD1\0";
const DELETE_FORMAT: &[u8; 8] = b"FLITPD2\0";
const DELETE_PREFIX: &[u8] = b".flit-deleting-";
const MAX_RECORD: u64 = 131_072;
const MAX_OBJECTS: usize = 1_000_000;
const MAX_INVENTORY: u64 = 256 << 20;
const CHUNK_SIZE: usize = 1 << 20;
const CHUNK_ENTRIES: usize = 4096;
const CHUNKED: &[u8; 4] = b"INV2";
const COMPLETE: &[u8; 4] = b"DONE";
type Objects = HashMap<FsPath, (u64, u64)>;
type RecoveryReporter = Box<dyn Fn(String) + Send + Sync>;

static RECOVERY_REPORTER: OnceLock<RecoveryReporter> = OnceLock::new();

pub fn set_recovery_reporter(report: impl Fn(String) + Send + Sync + 'static) {
    let _ = RECOVERY_REPORTER.set(Box::new(report));
}

pub fn is_stage_name(name: &[u8]) -> bool {
    (name.starts_with(DELETE_PREFIX) && active_deletes().contains(name)) || (name.starts_with(b".flit-stage-") && name.ends_with(b".flit-partial"))
}

pub fn is_delete_name(name: &[u8]) -> bool {
    flit_core::name::is_delete_stage(name)
}

fn active_deletes() -> std::sync::MutexGuard<'static, HashSet<Vec<u8>>> {
    static ACTIVE: LazyLock<Mutex<HashSet<Vec<u8>>>> = LazyLock::new(Mutex::default);
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner())
}

static NEXT: AtomicU64 = AtomicU64::new(0);

fn id() -> String {
    let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{}-{time:x}-{n:x}", std::process::id())
}

#[derive(Debug)]
pub struct Record {
    log: PathBuf,
    identity: (u64, u64),
    active: Option<Vec<u8>>,
}

impl Drop for Record {
    fn drop(&mut self) {
        if let Some(name) = &self.active {
            active_deletes().remove(name);
        }
    }
}

pub enum Preparation {
    Skipped,
    Ready(Option<Inventory>),
}

pub fn start_recovery(recover: impl FnOnce() + Send + 'static, failed: impl FnOnce(io::Error)) {
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| {
        if let Err(error) = std::thread::Builder::new().name("flit-pending-deletes".into()).spawn(recover) {
            failed(error);
        }
    });
}

impl Record {
    pub fn matches_path(&self, path: &FsPath, fs: FileSystem) -> bool {
        (fs.stamp)(path).is_ok_and(|(stamp, _)| self.matches(stamp))
    }

    pub fn finish(self) {
        self.keep();
        let _ = fs::remove_file(self.log.with_extension("objects"));
        match fs::remove_file(&self.log) {
            Ok(()) => {
                let _ = fs::remove_file(self.log.with_extension("restore"));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => tracing::warn!(?error, record = ?self.log, "Flit could not remove a pending-delete record"),
        }
    }

    pub fn matches(&self, stamp: Stamp) -> bool {
        self.identity == (stamp.device, stamp.file)
    }

    pub fn begin_delete(&self) -> io::Result<()> {
        fs::File::create_new(self.log.with_extension("delete"))?.sync_all()?;
        sync_parent(&self.log)
    }

    pub fn keep(&self) {
        if let Err(error) = self.disarm() {
            let restore = self.log.with_extension("restore");
            if let Err(mark_error) = fs::File::create_new(&restore).and_then(|file| file.sync_all()) {
                if !restore.is_file() {
                    tracing::warn!(?error, ?mark_error, record = ?self.log, "Flit could not disarm a pending delete");
                }
            }
        }
    }

    fn disarm(&self) -> io::Result<()> {
        match fs::remove_file(self.log.with_extension("delete")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    pub fn prepare(&self, path: &FsPath, directory: bool, fs: FileSystem, cancelled: impl Fn() -> bool) -> io::Result<Preparation> {
        if !self.matches_path(path, fs) || cancelled() {
            return Ok(Preparation::Skipped);
        }
        let inventory = directory.then(|| self.checked_inventory(path, fs, &cancelled)).transpose()?;
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.begin_delete()?;
        Ok(Preparation::Ready(inventory))
    }

    fn checked_inventory(&self, path: &FsPath, fs: FileSystem, cancelled: impl Fn() -> bool) -> io::Result<Inventory> {
        self.inventory(path, fs, cancelled)?;
        let entries = recorded_objects(&self.log).ok_or(io::ErrorKind::InvalidData)?;
        if entries.get(path) != Some(&self.identity) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(Inventory(entries))
    }

    pub fn inventory(&self, path: &FsPath, file_system: FileSystem, cancelled: impl Fn() -> bool) -> io::Result<()> {
        let manifest = self.log.with_extension("objects");
        let mut writer = fs::File::create_new(&manifest)?;
        writer.write_all(CHUNKED)?;
        let mut chunk = Vec::new();
        let mut count = 0usize;
        let mut total = 0usize;
        let mut chunks = 0u32;
        let mut flush = |writer: &mut fs::File, data: &mut Vec<u8>, count: &mut usize| -> io::Result<()> {
            writer.write_all(&chunks.to_le_bytes())?;
            writer.write_all(&(*count as u32).to_le_bytes())?;
            writer.write_all(&(data.len() as u32).to_le_bytes())?;
            writer.write_all(&crc32fast::hash(data).to_le_bytes())?;
            writer.write_all(data)?;
            data.clear();
            *count = 0;
            chunks += 1;
            Ok(())
        };
        walk(path, file_system, &cancelled, |item, identity| {
            if total == 0 && identity != self.identity {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            let name = item.as_bytes();
            if name.len() + 20 > CHUNK_SIZE {
                return Err(io::Error::new(io::ErrorKind::FileTooLarge, InventoryLimit));
            }
            if count == CHUNK_ENTRIES || chunk.len() + 20 + name.len() > CHUNK_SIZE {
                flush(&mut writer, &mut chunk, &mut count)?;
            }
            chunk.extend_from_slice(&(name.len() as u32).to_le_bytes());
            chunk.extend_from_slice(name);
            chunk.extend_from_slice(&identity.0.to_le_bytes());
            chunk.extend_from_slice(&identity.1.to_le_bytes());
            count += 1;
            total += 1;
            Ok(())
        })?;
        flush(&mut writer, &mut chunk, &mut count)?;
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        writer.write_all(COMPLETE)?;
        writer.write_all(&chunks.to_le_bytes())?;
        writer.write_all(&(total as u32).to_le_bytes())?;
        writer.sync_all()?;
        sync_parent(&manifest)
    }
}

fn sync_parent(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        fs::File::open(parent)?.sync_all()?;
    }
    #[cfg(windows)]
    let _ = path;
    Ok(())
}

pub struct Inventory(Objects);

impl Inventory {
    pub fn contains(&self, path: &FsPath, device: u64, file: u64) -> bool {
        self.0.get(path) == Some(&(device, file))
    }
}

#[derive(Debug)]
struct InventoryLimit;

impl std::fmt::Display for InventoryLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("pending delete inventory limit exceeded")
    }
}

impl std::error::Error for InventoryLimit {}

#[derive(Debug)]
struct NestedMount(String);

impl std::fmt::Display for NestedMount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&flit_core::tr_en!(S::ErrorsOpsDeleteNestedMount, path = self.0))
    }
}

impl std::error::Error for NestedMount {}

pub fn inventory_error(error: &io::Error, lang: flit_core::i18n::Lang) -> Option<String> {
    let error = error.get_ref()?;
    if let Some(NestedMount(path)) = error.downcast_ref() {
        return Some(flit_core::i18n::fill(S::ErrorsOpsDeleteNestedMount.in_lang(lang), &[("path", path)]));
    }
    error.downcast_ref::<InventoryLimit>()?;
    Some(flit_core::i18n::fill(S::ErrorsOpsDeleteInventoryLimit.in_lang(lang), &[("count", &MAX_OBJECTS), ("mib", &(MAX_INVENTORY >> 20))]))
}

fn check_inventory(count: usize, bytes: u64, cancelled: bool) -> io::Result<()> {
    if cancelled {
        return Err(io::ErrorKind::Interrupted.into());
    }
    if count > MAX_OBJECTS || bytes >= MAX_INVENTORY {
        return Err(io::Error::new(io::ErrorKind::FileTooLarge, InventoryLimit));
    }
    Ok(())
}

fn walk(root: &FsPath, fs: FileSystem, cancelled: impl Fn() -> bool, mut visit: impl FnMut(FsPath, (u64, u64)) -> io::Result<()>) -> io::Result<()> {
    let mut count = 0;
    let mut paths = vec![root.clone()];
    let mut bytes = 0u64;
    let mut device = None;
    while let Some(path) = paths.pop() {
        bytes += path.as_bytes().len() as u64 + 20;
        count += 1;
        check_inventory(count, bytes, cancelled())?;
        let (stamp, directory) = (fs.stamp)(&path)?;
        let same = *device.get_or_insert(stamp.device) == stamp.device;
        if (directory || !same) && (fs.mounted)(&path, same)? {
            let inside = path.display().chars().skip(root.display().chars().count() + 1).collect();
            return Err(io::Error::other(NestedMount(inside)));
        }
        if directory {
            paths.extend((fs.children)(&path)?);
        }
        visit(path, (stamp.device, stamp.file))?;
    }
    Ok(())
}

fn word(input: &mut impl Read) -> Option<u32> {
    let mut bytes = [0; 4];
    input.read_exact(&mut bytes).ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn recorded_objects(log: &Path) -> Option<Objects> {
    let mut input = io::BufReader::new(fs::File::open(log.with_extension("objects")).ok()?);
    let header = word(&mut input)?;
    let mut entries = HashMap::new();
    if header != u32::from_le_bytes(*CHUNKED) {
        if header == 0 || header > 100_000 {
            return None;
        }
        let mut bytes = Vec::new();
        input.take(64 << 20).read_to_end(&mut bytes).ok()?;
        if bytes.len() >= 64 << 20 {
            return None;
        }
        decode_chunk(&bytes, header as usize, &mut entries)?;
        return Some(entries);
    }
    let mut chunk = Vec::new();
    let mut total = 0u64;
    for index in 0u32.. {
        let marker = word(&mut input)?;
        if marker == u32::from_le_bytes(*COMPLETE) {
            if index == 0 || word(&mut input)? != index || word(&mut input)? as usize != entries.len() || input.read(&mut [0]).ok()? != 0 {
                return None;
            }
            return Some(entries);
        }
        let count = word(&mut input)? as usize;
        let size = word(&mut input)? as usize;
        let crc = word(&mut input)?;
        total += size as u64;
        if marker != index || count == 0 || count > CHUNK_ENTRIES || size > CHUNK_SIZE || check_inventory(entries.len() + count, total, false).is_err() {
            return None;
        }
        chunk.resize(size, 0);
        input.read_exact(&mut chunk).ok()?;
        if crc32fast::hash(&chunk) != crc {
            return None;
        }
        decode_chunk(&chunk, count, &mut entries)?;
    }
    None
}

fn decode_chunk(mut data: &[u8], count: usize, entries: &mut Objects) -> Option<()> {
    for _ in 0..count {
        let len = u32::from_le_bytes(data.get(..4)?.try_into().ok()?) as usize;
        let end = len.checked_add(4)?;
        let path = FsPath::parse_exact(data.get(4..end)?)?;
        data = data.get(end..)?;
        let device = u64::from_le_bytes(data.get(..8)?.try_into().ok()?);
        let file = u64::from_le_bytes(data.get(8..16)?.try_into().ok()?);
        data = data.get(16..)?;
        if entries.insert(path, (device, file)).is_some() {
            return None;
        }
    }
    data.is_empty().then_some(())
}

fn remember(state: &Path, id: &str, path: &FsPath, stamp: Stamp, hidden: Option<bool>) -> io::Result<Record> {
    let dir = state.join("pending-deletes");
    fs::create_dir_all(&dir)?;
    let log = dir.join(id);
    let mut file = fs::File::create_new(&log)?;
    let result = (|| {
        file.write_all(if hidden.is_some() { DELETE_FORMAT } else { FORMAT })?;
        file.write_all(&stamp.device.to_le_bytes())?;
        file.write_all(&stamp.file.to_le_bytes())?;
        if let Some(hidden) = hidden {
            file.write_all(&[u8::from(hidden)])?;
        }
        file.write_all(path.as_bytes())?;
        file.sync_all()?;
        sync_parent(&log)
    })();
    drop(file);
    let record = Record { log, identity: (stamp.device, stamp.file), active: None };
    match result {
        Ok(()) => Ok(record),
        Err(error) => {
            record.finish();
            Err(error)
        }
    }
}

pub fn in_place(state: Option<&Path>, path: &FsPath, fs: FileSystem, cancelled: impl Fn() -> bool) -> io::Result<(Record, Inventory)> {
    let state = state.ok_or(io::ErrorKind::NotFound)?;
    let (stamp, directory) = (fs.stamp)(path)?;
    if !directory {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    let record = remember(state, &id(), path, stamp, Some(false))?;
    match record.checked_inventory(path, fs, cancelled) {
        Ok(inventory) => Ok((record, inventory)),
        Err(error) => {
            record.finish();
            Err(error)
        }
    }
}

pub fn stage_delete(state: &Path, original: &FsPath, stamp: Stamp, hidden: bool, rename: impl Fn(&FsPath, &FsPath) -> io::Result<()>) -> io::Result<(FsPath, Record)> {
    let parent = original.parent().ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let id = id();
    let staged = parent.join(&[DELETE_PREFIX, id.as_bytes()].concat());
    let mut record = remember(state, &id, original, stamp, Some(hidden))?;
    let name = staged.file_name().to_vec();
    active_deletes().insert(name.clone());
    record.active = Some(name);
    match rename(original, &staged) {
        Ok(()) => Ok((staged, record)),
        Err(error) => {
            record.finish();
            Err(error)
        }
    }
}

pub fn set_aside(original: &FsPath, rename: impl Fn(&FsPath, &FsPath) -> io::Result<()>) -> io::Result<FsPath> {
    let parent = original.parent().ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let aside = parent.join(&[DELETE_PREFIX, id().as_bytes()].concat());
    rename(original, &aside)?;
    Ok(aside)
}

pub fn partial(state: &Path, staged: &FsPath, stamp: Stamp) -> io::Result<Record> {
    if !staged.file_name().ends_with(b".flit-partial") {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    remember(state, &id(), staged, stamp, None)
}

struct Saved {
    staged: FsPath,
    identity: (u64, u64),
    original: Option<(FsPath, bool)>,
}

fn read(path: &Path, name: &str) -> Option<Saved> {
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(fs::File::open(path).ok()?, MAX_RECORD), &mut bytes).ok()?;
    if bytes.len() as u64 == MAX_RECORD {
        return None;
    }
    let device = u64::from_le_bytes(bytes.get(8..16)?.try_into().ok()?);
    let file = u64::from_le_bytes(bytes.get(16..24)?.try_into().ok()?);
    let identity = (device, file);
    let format = bytes.get(..8)?;
    if format == DELETE_FORMAT {
        let hidden = match *bytes.get(24)? {
            0 => false,
            1 => true,
            _ => return None,
        };
        let original = FsPath::parse_exact(bytes.get(25..)?)?;
        let staged = original.parent()?.join(&[DELETE_PREFIX, name.as_bytes()].concat());
        return (!staged.same(&original) && is_delete_name(staged.file_name())).then_some(Saved { staged, identity, original: Some((original, hidden)) });
    }
    if format != FORMAT {
        return None;
    }
    let path = FsPath::parse_exact(bytes.get(24..)?)?;
    let leaf = path.file_name();
    if leaf.strip_prefix(DELETE_PREFIX) != Some(name.as_bytes()) && !leaf.ends_with(b".flit-partial") {
        return None;
    }
    Some(Saved { staged: path, identity, original: None })
}

pub fn recover(state: &Path, live: impl Fn(u32) -> bool, fs: FileSystem, remove: impl Fn(&FsPath) -> io::Result<()>, restore: impl Fn(&FsPath, &FsPath, bool) -> io::Result<()>, reveal: impl Fn(&FsPath) -> io::Result<()>) {
    let entries = match fs::read_dir(state.join("pending-deletes")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => {
            tracing::warn!(?error, "Flit could not read the pending-delete directory");
            return;
        }
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.contains('.') {
            continue;
        }
        let Some(pid) = name.split_once('-').and_then(|(pid, _)| pid.parse::<u32>().ok()).filter(|&pid| pid != 0) else { continue };
        if live(pid) {
            continue;
        }
        let log = entry.path();
        let Some(Saved { staged: path, identity, original }) = read(&log, name) else {
            tracing::warn!(?log, "Flit could not read a pending-delete record");
            continue;
        };
        let record = Record { log, identity, active: None };
        let deleting = path.file_name().starts_with(DELETE_PREFIX);
        let result = match (fs.stamp)(&path) {
            Ok((stamp, _)) if stamp.file != identity.1 => {
                if deleting {
                    Err(io::Error::from(io::ErrorKind::WouldBlock))
                } else {
                    Ok(())
                }
            }
            Ok((stamp, directory)) => {
                let armed = record.log.with_extension("delete").is_file() && !record.log.with_extension("restore").is_file();
                match &original {
                    Some((original, hidden)) if !armed => restore(&path, original, *hidden),
                    _ if deleting && directory => match recorded_objects(&record.log) {
                        Some(entries) if entries.get(&path) == Some(&record.identity) => remove_tree(entries, &path, HashMap::from([(identity.0, stamp.device)]), fs, &remove),
                        _ => match &original {
                            Some((original, hidden)) => {
                                record.keep();
                                restore(&path, original, *hidden)
                            }
                            None => Err(io::ErrorKind::InvalidData.into()),
                        },
                    },
                    Some(_) => remove(&path),
                    None if deleting => Err(io::Error::from(io::ErrorKind::Unsupported)),
                    None => remove(&path),
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if !volume_present(&path, identity.0, fs) {
                    continue;
                }
                Ok(())
            }
            Err(error) => Err(error),
        };
        match result {
            Ok(()) => record.finish(),
            Err(error) => {
                if deleting {
                    if let Err(error) = reveal(&path) {
                        tracing::warn!(?error, path = %path.display(), "Flit could not show an item left by a pending delete");
                    }
                }
                tracing::warn!(?error, path = %path.display(), original = ?original.as_ref().map(|(path, _)| path.display()), "Flit could not recover a pending delete");
                if let (Some((original, _)), Some(report)) = (original, RECOVERY_REPORTER.get()) {
                    report(flit_core::tr_en!(S::ErrorsOpsSavedFile, original = original.display(), saved = path.display(), error = flit_core::fmt::io_reason(&error)));
                }
            }
        }
    }
}

fn volume_present(path: &FsPath, device: u64, fs: FileSystem) -> bool {
    for folder in std::iter::successors(path.parent(), |folder| folder.parent().filter(|_| !folder.is_root())) {
        match (fs.stamp)(&folder) {
            Ok((stamp, _)) => return stamp.device == device,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return error.kind() == io::ErrorKind::Unsupported,
        }
    }
    false
}

fn is_device(devices: &mut HashMap<u64, u64>, recorded: u64, now: u64) -> bool {
    match devices.get(&recorded) {
        Some(&known) => known == now,
        None => !devices.values().any(|&other| other == now) && devices.insert(recorded, now).is_none(),
    }
}

fn remove_tree(mut before: Objects, path: &FsPath, mut devices: HashMap<u64, u64>, fs: FileSystem, remove: &impl Fn(&FsPath) -> io::Result<()>) -> io::Result<()> {
    let changed = || io::Error::other("the staged tree contains objects outside its original inventory");
    let mut entries = Vec::new();
    walk(
        path,
        fs,
        || false,
        |path, identity| {
            if !before.remove(&path).is_some_and(|(device, file)| file == identity.1 && is_device(&mut devices, device, identity.0)) {
                return Err(changed());
            }
            entries.push((path, identity));
            Ok(())
        },
    )?;
    drop(before);
    entries.sort_unstable_by_key(|(path, _)| std::cmp::Reverse(path.as_bytes().len()));
    for (path, identity) in entries {
        match (fs.stamp)(&path) {
            Ok((stamp, _)) if identity == (stamp.device, stamp.file) => remove(&path)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(changed()),
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "../test/pending.rs"]
mod tests;
