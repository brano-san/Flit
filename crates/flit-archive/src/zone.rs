use std::ffi::OsString;
use std::fs::File;
use std::path::{Path, PathBuf};

fn stream(p: &Path) -> PathBuf {
    let mut s = OsString::from(p.as_os_str());
    s.push(":Zone.Identifier");
    PathBuf::from(s)
}

fn text(bytes: &[u8]) -> String {
    match bytes {
        [0xFF, 0xFE, rest @ ..] => String::from_utf16_lossy(&rest.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

pub fn zone_id(bytes: &[u8]) -> Option<u32> {
    text(bytes).lines().find_map(|l| l.split_once('=').filter(|(k, _)| k.trim().eq_ignore_ascii_case("ZoneId")).and_then(|(_, v)| v.trim().parse().ok()))
}

pub fn read(archive: &Path) -> Option<Vec<u8>> {
    if !cfg!(windows) {
        return None;
    }
    let bytes = std::fs::read(stream(archive)).ok()?;
    zone_id(&bytes).map(|_| bytes)
}

pub fn mark(file: &Path, zone: &[u8]) {
    let Ok(before) = std::fs::metadata(file) else { return };
    let mut writable = before.permissions();
    if writable.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        writable.set_readonly(false);
        let _ = std::fs::set_permissions(file, writable);
    }
    let _ = mark_checked(file, zone);
    if let Ok(modified) = before.modified() {
        let _ = File::options().write(true).open(file).and_then(|f| f.set_modified(modified));
    }
    if before.permissions().readonly() {
        let _ = std::fs::set_permissions(file, before.permissions());
    }
}

pub(crate) fn mark_checked(file: &Path, zone: &[u8]) -> std::io::Result<()> {
    std::fs::write(stream(file), zone)
}
