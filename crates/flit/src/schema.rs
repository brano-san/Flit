use std::io;
use std::path::{Path, PathBuf};

pub type Step = fn(Vec<u8>) -> Option<Vec<u8>>;

pub const NEWER: &str = "newer";
pub const BAD: &str = "bad";
pub const PLAUSIBLE_NEWER: u32 = 16;

pub fn aside(path: &Path, kind: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".");
    name.push(kind);
    path.with_file_name(name)
}

pub type Loaded<T> = io::Result<Option<T>>;

pub fn read(path: &Path) -> Loaded<Vec<u8>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound && path.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound) => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn lock(path: &Path) -> io::Result<std::fs::File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let lock = std::fs::File::options().create(true).truncate(false).read(true).write(true).open(path.with_extension("lock"))?;
    lock.lock()?;
    Ok(lock)
}

pub fn preserve(path: &Path, first: &Path) -> io::Result<PathBuf> {
    preserve_with(path, first, |from, to| std::fs::hard_link(from, to))
}

fn copy_new(path: &Path, to: &Path) -> io::Result<()> {
    let mut source = std::fs::File::open(path)?;
    let mut copy = std::fs::File::create_new(to)?;
    if let Err(error) = io::copy(&mut source, &mut copy).and_then(|_| copy.sync_all()) {
        drop(copy);
        let _ = std::fs::remove_file(to);
        return Err(error);
    }
    Ok(())
}

fn preserve_with(path: &Path, first: &Path, link: impl Fn(&Path, &Path) -> io::Result<()>) -> io::Result<PathBuf> {
    let mut to = first.to_owned();
    for index in 2u64.. {
        let result = match link(path, &to) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => copy_new(path, &to),
            result => result,
        };
        match result {
            Ok(()) => return Ok(to),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && to.is_file() => to = aside(first, &index.to_string()),
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

fn set_aside(path: &Path, kind: &str) -> io::Result<()> {
    let to = preserve(path, &aside(path, kind))?;
    std::fs::remove_file(path)?;
    tracing::warn!("{} is kept as {}", path.display(), to.display());
    Ok(())
}

pub fn version(bytes: &[u8]) -> Option<u32> {
    postcard::take_from_bytes::<u32>(bytes).ok().map(|(v, _)| v)
}

pub fn migrate(mut bytes: Vec<u8>, from: u32, current: u32, steps: &[Step]) -> Option<Vec<u8>> {
    let oldest = current.checked_sub(steps.len() as u32)?;
    let first = from.checked_sub(oldest)? as usize;
    for step in steps.get(first..)? {
        bytes = step(bytes)?;
    }
    Some(bytes)
}

pub fn load<T>(path: &Path, current: u32, steps: &[Step], decode: impl FnOnce(&[u8]) -> Option<T>) -> Loaded<T> {
    let Some(bytes) = read(path)? else { return Ok(None) };
    if let Some(v) = version(&bytes) {
        if v > current && v - current <= PLAUSIBLE_NEWER {
            set_aside(path, NEWER)?;
            return Ok(None);
        }
        if let Some(value) = migrate(bytes, v, current, steps).as_deref().and_then(decode) {
            return Ok(Some(value));
        }
    }
    set_aside(path, BAD)?;
    Ok(None)
}

#[cfg(test)]
#[path = "../test/schema.rs"]
pub mod tests;
