use crate::index::{self, lzh_error, rar_error, sevenz_error, Index, Item};
use crate::names::fold;
use crate::tarball::{Entries, Tarball};
use crate::{corrupt, io_error, password_error, std_path, Env};
use flit_core::archive::{self, Format, Place, Secret};
use flit_core::listing::{attr, Meta};
use flit_core::path::FsPath;
use flit_core::provider::{Conflict, Resolve, Stage};
use flit_platform::{Job, PlatformError, CANCELLED};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const BOMB_RATIO: u64 = 10_000;
const BOMB_FLOOR: u64 = 1 << 30;
const CHUNK: usize = 256 * 1024;
const DIRECT: u64 = 1 << 20;

pub type Pairs = Vec<(FsPath, FsPath)>;
pub type Outcome = Result<Pairs, (Pairs, PlatformError)>;

static PART: AtomicU32 = AtomicU32::new(0);

pub fn next_part() -> u32 {
    PART.fetch_add(1, Ordering::Relaxed)
}

pub fn bomb() -> PlatformError {
    PlatformError::new(-1, "Extraction stopped: the archive expands far beyond its size and looks like a decompression bomb")
}

pub fn cancelled() -> PlatformError {
    PlatformError::cancelled(-1, CANCELLED)
}

pub fn system_time(ticks: i64) -> Option<SystemTime> {
    let secs = ticks / 10_000_000 - 11_644_473_600;
    (ticks > 0 && secs > 0).then(|| UNIX_EPOCH + Duration::from_secs(secs as u64) + Duration::from_nanos((ticks % 10_000_000) as u64 * 100))
}

pub fn ticks(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| (d.as_secs() as i64 + 11_644_473_600) * 10_000_000 + d.subsec_nanos() as i64 / 100)
}

pub fn meta_of(p: &Path) -> Option<Meta> {
    let m = fs::symlink_metadata(p).ok()?;
    let attrs = if m.is_dir() { attr::DIR } else { 0 };
    Some(Meta { size: m.len(), modified: m.modified().map_or(0, ticks), created: 0, attrs })
}

pub fn numbered_by(name: &str, is_dir: bool, taken: impl Fn(&str) -> bool) -> String {
    let ext = if is_dir { 0 } else { flit_core::name::ext_len(name.as_bytes()) };
    let (stem, ext) = if ext == 0 || ext + 1 >= name.len() { (name, "") } else { name.split_at(name.len() - ext - 1) };
    (2u32..).map(|k| format!("{stem} ({k}){ext}")).find(|n| !taken(n)).unwrap_or_default()
}

pub fn numbered(dir: &Path, name: &str, is_dir: bool) -> String {
    numbered_by(name, is_dir, |n| dir.join(n).symlink_metadata().is_ok())
}

fn first(rel: &str) -> &str {
    rel.split('/').next().unwrap_or(rel)
}

fn existing_ancestor(p: &Path) -> Option<&Path> {
    p.ancestors().find(|a| a.exists())
}

fn directory_exists(path: &Path) -> io::Result<bool> {
    #[cfg(test)]
    crate::tests::DIRECTORY_CHECKS.with(|count| count.set(count.get() + 1));
    let meta = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        result => result?,
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    if !meta.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    Ok(true)
}

struct Plan<'a> {
    archive: &'a FsPath,
    index: &'a Index,
    steps: Vec<(usize, String)>,
    target: FsPath,
    modes: u32,
}

impl Plan<'_> {
    fn declared(&self) -> Option<u64> {
        self.steps.iter().try_fold(0u64, |total, &(i, _)| total.checked_add(self.index.items[i].size))
    }
}

struct Destination {
    path: PathBuf,
    replace: Option<(FsPath, crate::security::Version)>,
}

struct Out<'a> {
    created: Created,
    job: &'a Job,
    target: PathBuf,
    target_fs: FsPath,
    archive: &'a FsPath,
    renamed: HashMap<String, String>,
    cap: u64,
    free: u64,
    written: u64,
    buffer: Vec<u8>,
    skipped: Vec<String>,
    made: HashSet<PathBuf>,
    zone: Option<Vec<u8>>,
    modes: u32,
}

impl Out<'_> {
    fn dest(&self, rel: &str) -> (String, PathBuf, FsPath) {
        let root = first(rel);
        let rel = match self.renamed.get(root) {
            Some(new) => format!("{new}{}", &rel[root.len()..]),
            None => rel.to_owned(),
        };
        let mut p = self.target.clone();
        let mut f = self.target_fs.clone();
        for c in rel.split('/') {
            p.push(c);
            f = f.join(c.as_bytes());
        }
        (rel, p, f)
    }

    fn ensure_dir(&mut self, dir: &Path) -> Result<(), PlatformError> {
        if dir == self.target || self.made.contains(dir) {
            return Ok(());
        }
        let mut parents = Vec::new();
        let mut path = dir;
        loop {
            let Some(parent) = path.parent().filter(|_| path.file_name().is_some()) else { return Err(io_error(io::ErrorKind::InvalidInput.into())) };
            if parent == self.target || self.made.contains(parent) {
                break;
            }
            parents.push(parent);
            path = parent;
        }
        for path in parents.into_iter().rev().chain([dir]) {
            if !directory_exists(path).map_err(io_error)? {
                fs::create_dir(path).map_err(io_error)?;
                self.record(path);
            }
            self.made.insert(path.to_owned());
        }
        Ok(())
    }

    fn dir(&mut self, rel: &str) -> Result<(), PlatformError> {
        let (_, p, _) = self.dest(rel);
        self.ensure_dir(&p)?;
        self.job.update(|pr| pr.items += 1);
        Ok(())
    }

    fn record(&mut self, path: &Path) {
        if path.parent() == Some(&self.target) {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                let old = self.renamed.iter().find_map(|(old, new)| (new == name).then_some(old.as_str())).unwrap_or(name);
                self.created.push((old.to_owned(), name.to_owned()));
            }
        }
    }

    fn prepare(&mut self, item: &Item, rel: &str) -> Result<Option<Destination>, PlatformError> {
        let (rel, dest, dest_fs) = self.dest(rel);
        let parent = dest.parent().map(Path::to_path_buf).unwrap_or_else(|| self.target.clone());
        self.ensure_dir(&parent)?;
        let Some(existing) = meta_of(&dest) else { return Ok(Some(Destination { path: dest, replace: None })) };
        if existing.attrs & attr::DIR != 0 {
            self.skipped.push(rel);
            return Ok(None);
        }
        let from = Meta { size: item.size, modified: item.modified, created: 0, attrs: 0 };
        let source = self.archive.join(item.path.as_bytes());
        let expected = crate::security::current(&dest);
        match self.job.resolve(Conflict { source, target: dest_fs.clone(), from, to: existing }) {
            Some(Resolve::Replace) => Ok(Some(Destination { path: dest, replace: Some((dest_fs, expected.map_err(io_error)?)) })),
            Some(Resolve::KeepBoth) => {
                let name = numbered(&parent, dest.file_name().and_then(|n| n.to_str()).unwrap_or("file"), false);
                if !rel.contains('/') {
                    self.renamed.insert(rel, name.clone());
                }
                Ok(Some(Destination { path: parent.join(name), replace: None }))
            }
            Some(Resolve::Skip | Resolve::SkipSame | Resolve::ReplaceOlder) => {
                self.skip(rel, item);
                Ok(None)
            }
            None => Err(cancelled()),
        }
    }

    fn skip(&mut self, rel: String, item: &Item) {
        self.skipped.push(rel);
        self.job.update(|p| {
            p.items += 1;
            p.bytes = p.bytes.saturating_add(item.size);
        });
    }

    fn part(dest: &Path) -> PathBuf {
        dest.with_file_name(format!("~{}-{}.flit-part", std::process::id(), PART.fetch_add(1, Ordering::Relaxed)))
    }

    fn commit(&mut self, part: &Path, destination: Destination, result: Result<(), PlatformError>) -> Result<(), PlatformError> {
        let dest = &destination.path;
        let result = result.and_then(|()| {
            if self.job.cancelled() {
                return Err(cancelled());
            }
            if let Some((target, expected)) = destination.replace {
                crate::security::check(dest, expected).map_err(io_error)?;
                fs::rename(part, dest).map_err(io_error)?;
                self.job.replaced(target, None);
            } else {
                if part != dest {
                    crate::security::publish(part, dest).map_err(io_error)?;
                }
                self.record(dest);
            }
            Ok(())
        });
        if result.is_err() {
            let _ = fs::remove_file(part);
        }
        result?;
        if let Some(zone) = &self.zone {
            crate::zone::mark(dest, zone);
        }
        self.job.update(|p| p.items += 1);
        Ok(())
    }

    fn file(&mut self, item: &Item, rel: &str, declared: bool, reader: &mut dyn Read, read_failure: fn(io::Error) -> PlatformError) -> Result<(), PlatformError> {
        let Some(dest) = self.prepare(item, rel)? else { return Ok(()) };
        let part = if dest.replace.is_none() && declared && item.size <= DIRECT { dest.path.clone() } else { Self::part(&dest.path) };
        let mode = item.mode.map_or(0, |m| u32::from(m) & 0o777);
        let file = crate::security::create(&part, if mode == 0 { 0o666 } else { (mode | 0o600) & self.modes }).map_err(io_error)?;
        let result = self.write(file, item, declared, reader, read_failure);
        self.commit(&part, dest, result)
    }

    fn write(&mut self, mut f: File, item: &Item, declared: bool, reader: &mut dyn Read, read_failure: fn(io::Error) -> PlatformError) -> Result<(), PlatformError> {
        self.buffer.resize(CHUNK, 0);
        let mut total = 0u64;
        loop {
            if self.job.cancelled() {
                return Err(cancelled());
            }
            let n = match reader.read(&mut self.buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(read_failure(e)),
            };
            total += n as u64;
            self.written += n as u64;
            if !declared && self.written > self.free {
                return Err(no_space(self.written, self.free));
            }
            if (declared && total > item.size) || (!declared && self.written > self.cap) {
                return Err(bomb());
            }
            f.write_all(&self.buffer[..n]).map_err(io_error)?;
            self.job.update(|p| p.bytes = p.bytes.saturating_add(n as u64));
        }
        if declared && total != item.size {
            return Err(read_failure(io::ErrorKind::UnexpectedEof.into()));
        }
        stamp(&f, item.modified);
        Ok(())
    }
}

fn stamp(f: &File, modified: i64) {
    if let Some(t) = system_time(modified) {
        let _ = f.set_modified(t);
    }
}

const DAMAGED: &str = "The archive data is damaged";

fn read_error(e: io::Error) -> PlatformError {
    PlatformError::new(-1, format!("{DAMAGED}: {e}"))
}

fn zip_error(e: zip::result::ZipError, had_password: bool) -> PlatformError {
    use zip::result::ZipError;
    match e {
        ZipError::UnsupportedArchive(m) if m == ZipError::PASSWORD_REQUIRED => password_error(had_password),
        ZipError::InvalidPassword => password_error(true),
        ZipError::Io(e) => io_error(e),
        e => corrupt(&format!("The ZIP archive cannot be read: {e}")),
    }
}

fn stream(plan: &Plan<'_>, out: &mut Out<'_>, password: Option<&Secret>) -> Result<(), PlatformError> {
    let path = std_path(plan.archive);
    let open = || File::open(&path).map_err(io_error).map(BufReader::new);
    let by_ordinal: HashMap<usize, (usize, &str)> = plan.steps.iter().map(|(i, rel)| (plan.index.items[*i].ordinal, (*i, rel.as_str()))).collect();
    let last = by_ordinal.keys().copied().max().unwrap_or(0);
    let put_or = |out: &mut Out<'_>, i: usize, rel: &str, reader: &mut dyn Read, read_failure: fn(io::Error) -> PlatformError| {
        let item = &plan.index.items[i];
        if item.dir {
            out.dir(rel)
        } else {
            out.file(item, rel, plan.index.declared, reader, read_failure)
        }
    };
    let put = |out: &mut Out<'_>, i: usize, rel: &str, reader: &mut dyn Read| put_or(out, i, rel, reader, read_error);
    match plan.index.format {
        Format::Zip => {
            let mut zip = zip::ZipArchive::new(crate::member::ArchiveReader::new(open()?)).map_err(|e| zip_error(e, false))?;
            if zip.len() != plan.index.entries {
                return Err(corrupt("The ZIP central directory is damaged"));
            }
            let pw = password.map(|p| p.0.as_bytes());
            for (i, rel) in &plan.steps {
                let item = &plan.index.items[*i];
                if item.dir {
                    out.dir(rel)?;
                    continue;
                }
                let mut f = zip.by_index_with_options(item.ordinal, zip::ZipReadOptions::new().password(pw)).map_err(|e| zip_error(e, pw.is_some()))?;
                let read_failure: fn(io::Error) -> PlatformError = if f.encrypted() { |_| password_error(true) } else { read_error };
                out.file(item, rel, true, &mut f, read_failure)?;
            }
        }
        Format::SevenZ => {
            let a = plan.index.sevenz.as_ref().ok_or_else(|| corrupt("The 7z archive cannot be read"))?;
            let pw = password.map_or_else(sevenz_rust2::Password::empty, |p| sevenz_rust2::Password::new(&p.0));
            let mut src = open()?;
            let mut blocks: Vec<usize> = by_ordinal.keys().filter_map(|&o| a.stream_map.file_block_index.get(o).copied().flatten()).collect();
            blocks.sort_unstable();
            blocks.dedup();
            for (&o, &(i, rel)) in &by_ordinal {
                if a.stream_map.file_block_index.get(o).copied().flatten().is_none() {
                    put(out, i, rel, &mut io::empty())?;
                }
            }
            let threads = std::thread::available_parallelism().map_or(1, |n| n.get() as u32);
            let mut failure: Option<PlatformError> = None;
            for b in blocks {
                let mut o = a.stream_map.block_first_file_index[b];
                let read_failure: fn(io::Error) -> PlatformError = if index::sevenz_encrypted(&a.blocks[b]) { |_| password_error(true) } else { read_error };
                let decoder = sevenz_rust2::BlockDecoder::new_with_memory_limit(threads, crate::index::SEVENZ_UNLIMITED_KB, b, a, &pw, &mut src);
                let result = decoder.for_each_entries(&mut |_, reader| {
                    let cur = o;
                    o += 1;
                    if let Some(&(i, rel)) = by_ordinal.get(&cur) {
                        if let Err(e) = put_or(out, i, rel, reader, read_failure) {
                            failure = Some(e);
                            return Ok(false);
                        }
                    }
                    Ok(cur < last)
                });
                if let Some(e) = failure.take() {
                    return Err(e);
                }
                result.map_err(|e| sevenz_error(e, password.is_some()))?;
            }
        }
        Format::Tar | Format::TarGz | Format::TarZst | Format::TarXz | Format::TarBz2 => {
            if by_ordinal.is_empty() {
                return Ok(());
            }
            let mut visit = |o: usize, e: &mut dyn Read| {
                if let Some(&(i, rel)) = by_ordinal.get(&o) {
                    put(out, i, rel, e)?;
                }
                Ok(())
            };
            match plan.index.format {
                Format::Tar => extract_tar(crate::member::seekable_tar(&path)?.entries_with_seek(), last, &mut visit)?,
                Format::TarZst => extract_tar(Tarball::new(crate::zstd::reader(open()?)).entries(), last, &mut visit)?,
                Format::TarXz | Format::TarBz2 => extract_tar(Tarball::new(crate::index::stream(plan.index.format, open()?)).entries(), last, &mut visit)?,
                _ => extract_tar(Tarball::new(flate2::read::MultiGzDecoder::new(open()?)).entries(), last, &mut visit)?,
            }
        }
        Format::Gz => {
            if let Some(&(i, rel)) = by_ordinal.get(&0) {
                put(out, i, rel, &mut flate2::read::MultiGzDecoder::new(open()?))?;
            }
        }
        Format::Zst => {
            if let Some(&(i, rel)) = by_ordinal.get(&0) {
                put(out, i, rel, &mut crate::zstd::reader(std::io::BufReader::new(open()?)))?;
            }
        }
        Format::Xz | Format::Bz2 => {
            if let Some(&(i, rel)) = by_ordinal.get(&0) {
                put(out, i, rel, &mut crate::index::stream(plan.index.format, open()?))?;
            }
        }
        Format::Rar => rar(plan, out, &by_ordinal, last, password)?,
        Format::Lzh => {
            let mut r = delharc::parse_file(&path).map_err(lzh_error)?;
            for o in 0..=last {
                if let Some(&(i, rel)) = by_ordinal.get(&o) {
                    if !plan.index.items[i].dir && !r.is_decoder_supported() {
                        return Err(corrupt("This LZH compression method is not supported"));
                    }
                    put(out, i, rel, &mut Checked(&mut r))?;
                }
                if !r.seek_next_file().map_err(lzh_error)? {
                    break;
                }
            }
        }
    }
    Ok(())
}

fn extract_tar<R: Read>(entries: io::Result<Entries<'_, R>>, last: usize, mut visit: impl FnMut(usize, &mut dyn Read) -> Result<(), PlatformError>) -> Result<(), PlatformError> {
    for (ordinal, entry) in entries.map_err(io_error)?.enumerate() {
        visit(ordinal, &mut entry.map_err(read_error)?)?;
        if ordinal == last {
            return Ok(());
        }
    }
    Err(read_error(io::ErrorKind::UnexpectedEof.into()))
}

struct Checked<'a>(&'a mut delharc::LhaDecodeReader<File>);

impl Read for Checked<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buf)?;
        if n == 0 && !buf.is_empty() && !self.0.crc_is_ok() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "CRC mismatch"));
        }
        Ok(n)
    }
}

fn stored_by_reference(entry: &unrar_ng::FileHeader) -> bool {
    const EMPTY_CRC32: u32 = 0;
    const EMPTY_BLAKE2SP: u32 = 0x1789_0EDD;
    entry.unpacked_size > 0 && matches!(entry.file_crc, EMPTY_CRC32 | EMPTY_BLAKE2SP)
}

type RarEntry = unrar_ng::OpenArchive<unrar_ng::Process, unrar_ng::CursorBeforeFile>;
type RarCursor = unrar_ng::OpenArchive<unrar_ng::Process, unrar_ng::CursorBeforeHeader>;

fn rar_data_error(e: unrar_ng::error::UnrarError, encrypted: bool, had_password: bool) -> PlatformError {
    if encrypted && had_password && e.code == unrar_ng::error::Code::BadData {
        password_error(true)
    } else {
        rar_error(e, had_password)
    }
}

fn rar_file(entry: RarEntry, item: &Item, rel: &str, dest: Destination, out: &mut Out<'_>, had_password: bool) -> Result<RarCursor, PlatformError> {
    let part = Out::part(&dest.path);
    let created = crate::security::create(&part, out.modes).and_then(|f| f.metadata()).map_err(io_error)?;
    let encrypted = entry.entry().is_encrypted();
    let extracted = entry.extract_to(&part).map_err(|e| rar_data_error(e, encrypted, had_password));
    let checked = extracted.and_then(|next| Ok((next, crate::security::own_file(&part, &created).map_err(io_error)?)));
    let Ok((next, true)) = checked else {
        let _ = fs::remove_file(&part).or_else(|_| fs::remove_dir(&part));
        return checked.map(|(next, _)| {
            out.skip(rel.to_owned(), item);
            next
        });
    };
    if let Ok(f) = File::options().write(true).open(&part) {
        stamp(&f, item.modified);
    }
    out.job.update(|p| p.bytes = p.bytes.saturating_add(item.size));
    out.commit(&part, dest, Ok(()))?;
    Ok(next)
}

fn rar(plan: &Plan<'_>, out: &mut Out<'_>, by_ordinal: &HashMap<usize, (usize, &str)>, last: usize, password: Option<&Secret>) -> Result<(), PlatformError> {
    let path = index::rar_path(&std_path(plan.archive));
    let had = password.is_some();
    let skip = |entry: RarEntry| {
        let encrypted = entry.entry().is_encrypted();
        entry.skip().map_err(|e| rar_data_error(e, encrypted, had))
    };
    let mut cursor = match password {
        Some(p) => unrar_ng::Archive::with_password(&path, p.0.as_bytes()).open_for_processing(),
        None => unrar_ng::Archive::new(&path).open_for_processing(),
    }
    .map_err(|e| rar_error(e, had))?;
    let mut o = 0usize;
    while let Some(header) = cursor.read_header().map_err(|e| rar_error(e, had))? {
        if o > last {
            break;
        }
        let entry = header.entry();
        if entry.is_split_before() {
            cursor = skip(header)?;
            continue;
        }
        let step = by_ordinal.get(&o).map(|&(i, rel)| (&plan.index.items[i], rel));
        if step.is_some_and(|(item, _)| crate::names::safe_path(&entry.filename.to_string_lossy()).as_ref() != Some(&item.path)) {
            return Err(corrupt(DAMAGED));
        }
        cursor = match step {
            Some((item, rel)) if item.dir => {
                out.dir(rel)?;
                skip(header)?
            }
            Some((item, rel)) if stored_by_reference(entry) => {
                out.skip(rel.to_owned(), item);
                skip(header)?
            }
            Some((item, rel)) => match out.prepare(item, rel)? {
                Some(dest) => rar_file(header, item, rel, dest, out, had)?,
                None => skip(header)?,
            },
            None => skip(header)?,
        };
        if out.job.cancelled() {
            return Err(cancelled());
        }
        o += 1;
    }
    Ok(())
}

fn no_space(need: u64, free: u64) -> PlatformError {
    let (mut a, mut b) = (String::new(), String::new());
    flit_core::fmt::size(&mut a, need);
    flit_core::fmt::size(&mut b, free);
    PlatformError::new(112, format!("Not enough free space: the archive needs {a}, the drive has {b}")).with_kind(flit_platform::PlatformErrorKind::NoSpace)
}

fn check(plan: &Plan<'_>, env: &Env<'_>) -> Result<(u64, u64), PlatformError> {
    let declared = plan.declared().ok_or_else(bomb)?;
    if plan.index.declared && declared > BOMB_FLOOR && declared / plan.index.packed.max(1) > BOMB_RATIO {
        return Err(bomb());
    }
    let target = std_path(&plan.target);
    let free = existing_ancestor(&target).and_then(|a| (env.free_space)(a)).unwrap_or(u64::MAX);
    if plan.index.declared && declared > free {
        return Err(no_space(declared, free));
    }
    Ok((BOMB_FLOOR.max(plan.index.packed.saturating_mul(BOMB_RATIO)), free))
}

type Created = Vec<(String, String)>;

fn run(plan: &Plan<'_>, job: &Job, env: &Env<'_>, own: bool, made_target: &mut bool) -> Result<(Created, Option<PlatformError>), (Created, PlatformError)> {
    let (cap, free) = check(plan, env).map_err(|e| (Vec::new(), e))?;
    let target = std_path(&plan.target);
    if own && !directory_exists(&target).map_err(|e| (Vec::new(), io_error(e)))? {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| (Vec::new(), io_error(e)))?;
        }
        fs::create_dir(&target).map_err(|e| (Vec::new(), io_error(e)))?;
        *made_target = true;
    }
    let zone = crate::zone::read(&std_path(plan.archive));
    let mut out = Out { created: Vec::new(), job, target: target.clone(), target_fs: plan.target.clone(), archive: plan.archive, renamed: HashMap::new(), cap, free, written: 0, buffer: Vec::new(), skipped: Vec::new(), made: HashSet::new(), zone, modes: plan.modes };
    let result = fs::create_dir_all(&target).map_err(io_error).and_then(|()| stream(plan, &mut out, archive::password(plan.archive).as_ref()));
    let created = out.created;
    match result {
        Err(e) => Err((created, e)),
        Ok(()) => {
            let skipped = (!out.skipped.is_empty()).then(|| PlatformError::new(-1, format!("Skipped {} items: {}", out.skipped.len(), out.skipped.join(", "))));
            Ok((created, skipped))
        }
    }
}

fn named(a: &FsPath, e: PlatformError) -> PlatformError {
    if e.code == archive::PASSWORD_CODE {
        return e;
    }
    PlatformError::new(e.code, format!("{}: {}", flit_core::name::display(a.file_name()), e.message)).with_kind(e.kind)
}

fn first_names(names: &[String]) -> String {
    names.iter().take(5).map(String::as_str).collect::<Vec<_>>().join(", ")
}

fn roots_of(index: &Index) -> usize {
    index.items.iter().map(|i| fold(first(&i.path))).collect::<HashSet<_>>().len()
}

pub fn archives(list: &[FsPath], dest: Option<&FsPath>, place: Place, job: &Job, env: &Env<'_>) -> Outcome {
    let mut work = Vec::new();
    for a in list {
        let index = index::open(a, env.utc_offset).map_err(|e| (Vec::new(), named(a, e)))?;
        let base = dest.cloned().or_else(|| a.parent()).ok_or_else(|| (Vec::new(), corrupt("No destination folder")))?;
        let own = match place {
            Place::Here => false,
            Place::OwnFolder => true,
            Place::Smart => roots_of(&index) > 1,
        };
        let target = if own {
            let stem = archive::stem(a.file_name());
            if matches!(stem, b"" | b"." | b"..") || cfg!(windows) && !crate::names::safe_component(&flit_core::name::display(stem), true) {
                return Err((Vec::new(), named(a, io_error(io::ErrorKind::InvalidInput.into()))));
            }
            base.join(stem)
        } else {
            base
        };
        work.push((a, index, target, own));
    }
    job.update(|p| {
        p.stage = Stage::Running;
        p.total_items = work.iter().map(|(_, i, ..)| i.items.len() as u64).sum();
        p.total_bytes = work.iter().flat_map(|(_, i, ..)| &i.items).fold(0u64, |total, item| total.saturating_add(item.size));
    });
    let mut done = Vec::new();
    let mut notes = Vec::new();
    for (a, index, target, own) in &work {
        let mut made_target = false;
        let plan = Plan { archive: a, index, steps: index.items.iter().enumerate().map(|(i, it)| (i, it.path.clone())).collect(), target: target.clone(), modes: crate::security::RESTORED };
        let result = run(&plan, job, env, *own, &mut made_target);
        let (created, outcome) = match result {
            Ok((created, skipped)) => (created, Ok(skipped)),
            Err((created, e)) => (created, Err(e)),
        };
        if made_target {
            done.push(((*a).clone(), target.clone()));
        } else {
            done.extend(created.into_iter().map(|(_, new)| ((*a).clone(), target.join(new.as_bytes()))));
        }
        match outcome {
            Err(e) => return Err((done, named(a, e))),
            Ok(skipped) => notes.extend(skipped.map(|e| named(a, e).message)),
        }
        if !index.rejected.is_empty() {
            notes.push(named(a, PlatformError::new(-1, format!("Skipped {} entries with unsafe names: {}", index.rejected.len(), first_names(&index.rejected)))).message);
        }
        if !index.links.is_empty() {
            notes.push(flit_core::tr_en!(flit_core::i18n::S::ErrorsArchiveLinksSkipped, path = flit_core::name::display(a.file_name()), names = first_names(&index.links)));
        }
    }
    if notes.is_empty() {
        Ok(done)
    } else {
        Err((done, PlatformError::new(-1, notes.join("; "))))
    }
}

struct Selection {
    steps: Vec<(usize, String)>,
    sources: HashMap<String, FsPath>,
}

fn select(archive: &FsPath, items: &[FsPath], members: &[Item], job: &Job) -> Result<Selection, PlatformError> {
    let mut requests = HashMap::<String, Vec<(usize, usize)>>::new();
    let mut missing = Vec::with_capacity(items.len());
    let mut sources = HashMap::new();
    for (slot, item) in items.iter().enumerate() {
        if job.cancelled() {
            return Err(cancelled());
        }
        let Some((_, inner)) = archive::splits(item).into_iter().find(|(a, inner)| a == archive && !inner.is_empty()) else { break };
        let inner = String::from_utf8_lossy(&inner).into_owned();
        let cut = inner.rfind('/').map_or(0, |k| k + 1);
        requests.entry(fold(&inner)).or_default().push((slot, cut));
        sources.insert(inner[cut..].to_owned(), item.clone());
        missing.push(Some(inner));
    }
    let mut steps = Vec::new();
    let mut hits = Vec::new();
    for (i, it) in members.iter().enumerate() {
        if job.cancelled() {
            return Err(cancelled());
        }
        for end in it.key.match_indices('/').map(|(at, _)| at).chain(std::iter::once(it.key.len())) {
            if let Some(selected) = requests.get(&it.key[..end]) {
                hits.extend_from_slice(selected);
            }
        }
        hits.sort_unstable();
        for (slot, cut) in hits.drain(..) {
            missing[slot] = None;
            steps.push((i, it.path[cut..].to_owned()));
        }
    }
    if let Some(inner) = missing.iter().flatten().next() {
        return Err(PlatformError::new(2, format!("{inner} is not in the archive")));
    }
    if missing.len() != items.len() {
        return Err(PlatformError::new(-1, "Items from different archives cannot be copied together"));
    }
    Ok(Selection { steps, sources })
}

pub fn entries(archive: &FsPath, items: &[FsPath], dest: &FsPath, modes: u32, job: &Job, env: &Env<'_>) -> Outcome {
    let index = index::open(archive, env.utc_offset).map_err(|e| (Vec::new(), named(archive, e)))?;
    let Selection { steps, sources } = select(archive, items, &index.items, job).map_err(|e| (Vec::new(), e))?;
    let plan = Plan { archive, index: &index, steps, target: dest.clone(), modes };
    job.update(|p| {
        p.stage = Stage::Running;
        p.total_items = plan.steps.len() as u64;
        p.total_bytes = plan.declared().unwrap_or(u64::MAX);
    });
    let pairs = |c: Vec<(String, String)>| c.into_iter().map(|(old, new)| (sources.get(&old).cloned().unwrap_or_else(|| archive.clone()), dest.join(new.as_bytes()))).collect::<Pairs>();
    match run(&plan, job, env, false, &mut false) {
        Ok((c, None)) => Ok(pairs(c)),
        Ok((c, Some(skipped))) => Err((pairs(c), skipped)),
        Err((c, e)) => Err((pairs(c), e)),
    }
}

#[cfg(test)]
#[path = "../test/extract.rs"]
mod tests;
