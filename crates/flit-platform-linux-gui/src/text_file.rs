use std::io::{ErrorKind, Result, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) fn read(file: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(file) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(crate) fn update(file: &Path, current: Option<&str>, text: &str) -> Result<()> {
    if current == Some(text) {
        return Ok(());
    }
    write(file, text)
}

pub(crate) fn write(file: &Path, text: &str) -> Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let target = match std::fs::canonicalize(file) {
        Err(e) if e.kind() == ErrorKind::NotFound => std::fs::read_link(file).map_or_else(|_| file.to_path_buf(), |link| file.with_file_name(link)),
        found => found?,
    };
    let perms = match std::fs::metadata(&target) {
        Ok(m) => Some(m.permissions()),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    if let (None, Some(folder)) = (&perms, target.parent()) {
        std::fs::create_dir_all(folder)?;
    }
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let temp = target.with_file_name(format!(".{name}.flit-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_file(&temp);
    let mut out = std::fs::OpenOptions::new().write(true).create_new(true).mode(if perms.is_some() { 0o600 } else { 0o666 }).open(&temp)?;
    let written = out.write_all(text.as_bytes()).and_then(|_| out.sync_all()).and_then(|_| perms.map_or(Ok(()), |p| std::fs::set_permissions(&temp, p)));
    drop(out);
    if let Err(e) = written.and_then(|_| std::fs::rename(&temp, &target)) {
        let _ = std::fs::remove_file(&temp);
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
#[path = "../test/text_file.rs"]
mod tests;
