mod compress;
mod extract;
mod index;
mod member;
mod names;
mod pzip;
mod security;
pub mod zstd;
pub mod zone;

pub use index::{days_from_civil, dos_ticks};
pub use member::{members, read_member, Member};
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub use index::fuzz_archive_headers;
pub use names::{decode, detect, safe_path};

use flit_core::archive::{self, ArchiveOp, PASSWORD_CODE};
use flit_core::listing::{attr, FsError, FsErrorKind, ListingBuilder, Meta};
use flit_core::path::FsPath;
use flit_core::preview::{ArchivePreview, ArchiveRow, TEXT_CHARS};
use flit_core::provider::FileOp;
use flit_platform::{Job, OpOutcome, PlatformError, PlatformErrorKind};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub struct Env<'a> {
    pub utc_offset: i32,
    pub free_space: &'a dyn Fn(&Path) -> Option<u64>,
}

pub use flit_platform::std_path;

pub(crate) fn io_error(e: std::io::Error) -> PlatformError {
    PlatformError::from_io(&e, e.to_string())
}

pub(crate) fn corrupt(message: &str) -> PlatformError {
    PlatformError::new(-1, message)
}

pub(crate) fn password_error(had_password: bool) -> PlatformError {
    use flit_core::i18n::S;
    let (kind, message) = if had_password { (PlatformErrorKind::WrongPassword, S::ErrorsArchiveWrongPassword) } else { (PlatformErrorKind::PasswordNeeded, S::ErrorsArchivePasswordNeeded) };
    PlatformError::new(PASSWORD_CODE, message.en()).with_kind(kind)
}

pub fn locate(path: &FsPath) -> Option<(FsPath, String)> {
    archive::splits(path).into_iter().find(|(a, _)| std::fs::metadata(std_path(a)).is_ok_and(|m| m.is_file())).map(|(a, inner)| (a, String::from_utf8_lossy(&inner).into_owned()))
}

pub fn inside(path: &FsPath) -> bool {
    locate(path).is_some_and(|(_, inner)| !inner.is_empty())
}

fn fs_error(e: PlatformError) -> FsError {
    let os = i32::try_from(e.code).map(|c| std::io::Error::from_raw_os_error(c).kind());
    let kind = match os {
        _ if e.code == PASSWORD_CODE => FsErrorKind::AccessDenied,
        Ok(std::io::ErrorKind::NotFound) => FsErrorKind::NotFound,
        Ok(std::io::ErrorKind::PermissionDenied) => FsErrorKind::AccessDenied,
        _ => FsErrorKind::Other,
    };
    FsError { kind, code: e.code }
}

pub fn read_dir(dir: &FsPath, out: &mut ListingBuilder<'_>, utc_offset: i32) -> Option<Result<(), FsError>> {
    let (archive, inner) = locate(dir)?;
    Some(list(&archive, &inner, out, utc_offset))
}

struct Child<'a> {
    name: &'a str,
    size: u64,
    modified: i64,
    dir: bool,
}

fn list(archive: &FsPath, inner: &str, out: &mut ListingBuilder<'_>, utc_offset: i32) -> Result<(), FsError> {
    let index = index::open(archive, utc_offset).map_err(fs_error)?;
    let prefix = if inner.is_empty() { String::new() } else { format!("{}/", names::fold(inner)) };
    let mut children = Vec::new();
    let mut at = HashMap::<&str, usize>::new();
    let mut found = inner.is_empty();
    for item in &index.items {
        let Some(rest) = item.key.strip_prefix(prefix.as_str()) else {
            found |= item.key == prefix.trim_end_matches('/') && item.dir;
            continue;
        };
        found = true;
        let cut = rest.find('/');
        let name_len = cut.unwrap_or(rest.len());
        let key = &rest[..name_len];
        let name = &item.path[prefix.len()..prefix.len() + name_len];
        let k = *at.entry(key).or_insert_with(|| {
            children.push(Child { name, size: 0, modified: 0, dir: cut.is_some() });
            children.len() - 1
        });
        let c = &mut children[k];
        c.size = c.size.saturating_add(item.size);
        c.dir |= cut.is_some() || item.dir;
        c.modified = c.modified.max(item.modified);
    }
    if !found {
        return Err(FsError { kind: FsErrorKind::NotFound, code: 3 });
    }
    out.listing.archived = true;
    let known = if index.declared { attr::SIZE_KNOWN } else { 0 };
    for c in children {
        let attrs = attr::ARCHIVED | known | if c.dir { attr::DIR | attr::SIZE_KNOWN } else { 0 };
        out.push(c.name.as_bytes(), Meta { size: c.size, modified: c.modified, created: 0, attrs });
    }
    out.batch_done();
    Ok(())
}

fn paths_of(op: &FileOp) -> Vec<FsPath> {
    let seen = RefCell::new(Vec::new());
    op.map_paths(|p| {
        seen.borrow_mut().push(p.clone());
        Some(p.clone())
    });
    seen.into_inner()
}

pub fn file_op(op: &FileOp, job: &Job, env: &Env<'_>) -> Option<OpOutcome> {
    let done = |r: extract::Outcome| match r {
        Ok(items) => OpOutcome { items, error: None },
        Err((items, e)) => OpOutcome { items, error: Some(e) },
    };
    match op {
        FileOp::Archive(ArchiveOp::Compress { items, archive, options }) => Some(done(compress::compress(items, archive, options, job, env))),
        FileOp::Archive(ArchiveOp::Extract { archives, dest, place }) => Some(done(extract::archives(archives, dest.as_ref(), *place, job, env))),
        FileOp::Archive(ArchiveOp::Open { item }) => Some(done(open(item, job, env))),
        FileOp::Copy { items, dest } => {
            if let Some((archive, inner)) = locate(dest) {
                return Some(done(compress::add(items, &archive, &inner, job, env)));
            }
            let mut located = items.iter().filter_map(|i| locate(i).filter(|(_, inner)| !inner.is_empty()));
            let (archive, _) = located.next()?;
            Some(done(extract::entries(&archive, items, dest, job, env)))
        }
        op => paths_of(op).iter().any(inside).then(|| OpOutcome { items: Vec::new(), error: Some(PlatformError::new(-1, flit_core::i18n::S::ErrorsArchiveInside.en())) }),
    }
}

fn open(item: &FsPath, job: &Job, env: &Env<'_>) -> extract::Outcome {
    static OPENED: AtomicU64 = AtomicU64::new(0);
    let Some((archive, _)) = locate(item).filter(|(_, inner)| !inner.is_empty()) else { return Err((Vec::new(), PlatformError::new(2, "The item is not inside an archive"))) };
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let dir = std::env::temp_dir().join("Flit").join(format!("{}-{stamp}-{}", std::process::id(), OPENED.fetch_add(1, Ordering::Relaxed)));
    let dest = FsPath::parse(&dir.to_string_lossy()).ok_or_else(|| (Vec::new(), PlatformError::new(-1, "The temporary folder cannot be used")))?;
    extract::entries(&archive, std::slice::from_ref(item), &dest, job, env)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewError {
    Failed,
    TooLarge,
    PasswordRequired,
}

fn stream_size(input: impl std::io::Read) -> Result<Option<u64>, PreviewError> {
    const LIMIT: u64 = 256 << 20;
    let size = std::io::copy(&mut input.take(LIMIT + 1), &mut std::io::sink()).map_err(|_| PreviewError::Failed)?;
    Ok((size <= LIMIT).then_some(size))
}

pub fn preview(path: &FsPath) -> Result<ArchivePreview, PreviewError> {
    let meta = std::fs::metadata(std_path(path)).map_err(|_| PreviewError::Failed)?;
    const MAX_PREVIEW_ARCHIVE: u64 = 256 << 20;
    if !meta.is_file() {
        return Err(PreviewError::Failed);
    }
    if meta.len() > MAX_PREVIEW_ARCHIVE {
        return Err(PreviewError::TooLarge);
    }
    let index = index::open(path, 0).map_err(|error| if archive::needs_password(error.kind) { PreviewError::PasswordRequired } else { PreviewError::Failed })?;
    let unpacked = match index.format {
        archive::Format::Xz | archive::Format::Bz2 => stream_size(index::stream_file(index.format, &std_path(path)).map_err(|_| PreviewError::Failed)?)?,
        archive::Format::Zst => stream_size(index::zst_file(&std_path(path)).map_err(|_| PreviewError::Failed)?)?,
        archive::Format::Gz => stream_size(flate2::read::MultiGzDecoder::new(std::fs::File::open(std_path(path)).map_err(|_| PreviewError::Failed)?))?,
        _ => (index.unpacked != u64::MAX).then_some(index.unpacked),
    };
    let mut remaining = TEXT_CHARS;
    let mut rows = Vec::new();
    for item in &index.items {
        let Some(left) = remaining.checked_sub(item.path.chars().count() + 1 + usize::from(item.dir)) else { break };
        remaining = left;
        let size = if item.dir {
            None
        } else if index.declared {
            Some(item.size)
        } else {
            unpacked
        };
        rows.push(ArchiveRow { name: item.path.replace(['\r', '\n'], "�"), dir: item.dir, size, mode: item.mode });
    }
    Ok(ArchivePreview { format: index.format, packed: index.packed, unpacked, truncated: rows.len() < index.items.len(), rows })
}

pub fn forget(archive: &FsPath) {
    index::forget(archive);
}

#[cfg(test)]
#[path = "../test/lib.rs"]
mod tests;
