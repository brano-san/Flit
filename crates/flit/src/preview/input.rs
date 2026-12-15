use flit_core::{preview::TEXT_BYTES, FsPath};
use flit_platform::std_path;
use std::fs::File;
use std::io::Read;
use std::path::Path;

pub(super) fn head(path: &FsPath, limit: usize) -> Option<Vec<u8>> {
    let (file, meta) = regular_file(&std_path(path))?;
    let capacity = meta.len().saturating_add(1).min(limit.min(1 << 20) as u64) as usize;
    let mut buf = Vec::with_capacity(capacity);
    file.take(limit as u64).read_to_end(&mut buf).ok()?;
    Some(buf)
}

pub(super) fn regular_file(path: &Path) -> Option<(File, std::fs::Metadata)> {
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    meta.is_file().then_some((file, meta))
}

pub(super) fn signature(path: &FsPath, image: bool) -> Vec<u8> {
    const PNG_FORMAT_END: usize = 26;
    head(path, if image { PNG_FORMAT_END } else { 4 }).unwrap_or_default()
}

pub(super) fn dimensions(path: &FsPath, magic: &[u8]) -> Option<(u32, u32, u8)> {
    if flit_fileinfo::picture::sniff(magic) == Some("jpeg") {
        return flit_fileinfo::picture::dimensions(&head(path, TEXT_BYTES)?);
    }
    flit_fileinfo::picture::dimensions(magic)
}
