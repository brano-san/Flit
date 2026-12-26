use crate::extract::{cancelled, meta_of, numbered, numbered_by, ticks, Outcome};
use crate::index;
use crate::security;
use crate::names::fold;
use crate::tarball::{stored_size, Tarball};
use crate::{corrupt, io_error, std_path, Env};
use flit_core::archive::{self, Compression, Format};
use flit_core::listing::Meta;
use flit_core::path::FsPath;
use flit_core::provider::{Conflict, Failure, Recover, Resolve, Stage};
use flit_platform::{Job, PlatformError, CANCELLED};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const LZMA_DICT: [u32; 10] = [256 << 10, 1 << 20, 2 << 20, 4 << 20, 4 << 20, 8 << 20, 8 << 20, 16 << 20, 32 << 20, 64 << 20];

pub(crate) struct Source {
    pub(crate) path: PathBuf,
    pub(crate) from: FsPath,
    pub(crate) name: String,
    pub(crate) dir: bool,
    pub(crate) size: u64,
    pub(crate) modified: i64,
    pub(crate) mode: u32,
    required: bool,
}

fn collect(items: &[FsPath], prefix: &str, whole_roots: bool, occupied: &dyn Fn(&str) -> bool, job: &Job) -> Result<Vec<Source>, PlatformError> {
    let key = |name: &str| if cfg!(windows) { fold(name) } else { name.to_owned() };
    let mut taken: HashSet<String> = items.iter().map(|i| key(&flit_core::name::display(i.file_name()))).collect();
    let mut used = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let mut name = flit_core::name::display(item.file_name()).into_owned();
        let before = out.len();
        let root = std_path(item);
        if !used.insert(key(&name)) {
            name = numbered_by(&name, root.is_dir(), |n| taken.contains(&key(n)) || occupied(n));
            taken.insert(key(&name));
        }
        while let Err((path, error)) = walk(root.clone(), item.clone(), format!("{prefix}{name}"), !whole_roots, &mut Followed::new(&root), job, &mut out) {
            if !whole_roots {
                return Err(error);
            }
            if job.cancelled() {
                return Err(cancelled());
            }
            out.truncate(before);
            if !retry(path, error, job)? {
                break;
            }
        }
    }
    Ok(out)
}

fn retry(path: FsPath, error: PlatformError, job: &Job) -> Result<bool, PlatformError> {
    if !job.asks_failures() {
        return Err(error);
    }
    match job.fail(Failure { path, error: error.operation_error(), fatal: false }) {
        Some(choice) => Ok(choice == Recover::Retry),
        None => Err(cancelled()),
    }
}

fn children(entries: io::Result<impl Iterator<Item = io::Result<fs::DirEntry>>>) -> io::Result<Vec<std::ffi::OsString>> {
    entries?.map(|entry| entry.map(|e| e.file_name())).collect()
}

struct Followed<'a> {
    root: &'a Path,
    folders: Vec<PathBuf>,
}

impl<'a> Followed<'a> {
    fn new(root: &'a Path) -> Self {
        Self { root, folders: Vec::new() }
    }

    fn target(&mut self, link: &Path) -> Result<PathBuf, Missed> {
        let target = fs::canonicalize(link)?;
        if link == self.root {
            return Ok(target);
        }
        if self.folders.is_empty() {
            self.folders.push(fs::canonicalize(self.root)?);
        }
        if self.folders.iter().any(|f| target.starts_with(f) || f.starts_with(&target)) {
            return Err(Missed::LinkLoop);
        }
        Ok(target)
    }
}

enum Missed {
    LinkLoop,
    Unreadable(io::Error),
}

impl From<io::Error> for Missed {
    fn from(e: io::Error) -> Self {
        Self::Unreadable(e)
    }
}

fn walk(path: PathBuf, from: FsPath, name: String, skip_alone: bool, followed: &mut Followed<'_>, job: &Job, out: &mut Vec<Source>) -> Result<(), (FsPath, PlatformError)> {
    let children = loop {
        if job.cancelled() {
            return Err((from, cancelled()));
        }
        let (error, skippable) = match visit(&path, &from, &name, followed, out) {
            Ok(children) => break children,
            Err(Missed::LinkLoop) => (PlatformError::new(-1, flit_core::i18n::S::ErrorsArchiveLinkLoop.en()), true),
            Err(Missed::Unreadable(e)) => (io_error(e), skip_alone),
        };
        if !skippable {
            return Err((from, error));
        }
        if !retry(from.clone(), error, job).map_err(|e| (from.clone(), e))? {
            return Ok(());
        }
    };
    for c in children {
        let text = c.to_string_lossy().into_owned();
        walk(path.join(&c), from.join(text.as_bytes()), format!("{name}/{text}"), skip_alone, followed, job, out)?;
    }
    Ok(())
}

fn visit(path: &Path, from: &FsPath, name: &str, followed: &mut Followed<'_>, out: &mut Vec<Source>) -> Result<Vec<std::ffi::OsString>, Missed> {
    let link = fs::symlink_metadata(path)?;
    let symlink = link.file_type().is_symlink();
    let meta = if symlink { fs::metadata(path)? } else { link };
    let dir = meta.is_dir();
    if !dir && !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::Unsupported, flit_core::i18n::S::ErrorsArchiveSpecialFile.en()).into());
    }
    let target = if dir && symlink { Some(followed.target(path)?) } else { None };
    let mut inner = if dir { children(fs::read_dir(path))? } else { Vec::new() };
    followed.folders.extend(target);
    inner.sort();
    out.push(Source { path: path.to_owned(), from: from.clone(), name: name.to_owned(), dir, size: if dir { 0 } else { meta.len() }, modified: meta.modified().map_or(0, ticks), mode: mode_of(&meta), required: false });
    Ok(inner)
}

fn mode_of(meta: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    return std::os::unix::fs::MetadataExt::mode(meta) & 0o777;
    #[cfg(not(unix))]
    if meta.is_dir() {
        0o755
    } else {
        0o644
    }
}

struct Progress<'a, R> {
    inner: R,
    job: &'a Job,
}

impl<R: Read> Read for Progress<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.job.cancelled() {
            return Err(io::Error::other(Cancelled));
        }
        let n = self.inner.read(buf)?;
        self.job.update(|p| p.bytes += n as u64);
        Ok(n)
    }
}

struct Lazy<'a> {
    path: PathBuf,
    file: Option<File>,
    job: &'a Job,
}

impl Read for Lazy<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.job.cancelled() {
            return Err(io::Error::other(Cancelled));
        }
        let f = match &mut self.file {
            Some(f) => f,
            None => self.file.insert(File::open(&self.path)?),
        };
        let n = f.read(buf)?;
        if n == 0 {
            self.file = None;
            self.job.update(|p| p.items += 1);
        }
        self.job.update(|p| p.bytes += n as u64);
        Ok(n)
    }
}

pub(crate) fn unreadable(s: &Source, job: &Job) -> Result<(), PlatformError> {
    let meta = Meta { size: s.size, modified: s.modified, created: 0, attrs: 0 };
    match job.resolve(archive::unreadable(&s.from, meta)) {
        Some(_) => {
            job.update(|p| {
                p.items += 1;
                p.bytes += s.size;
            });
            Ok(())
        }
        None => Err(cancelled()),
    }
}

#[derive(Debug)]
struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(CANCELLED)
    }
}

impl std::error::Error for Cancelled {}

pub(crate) fn write_error(e: io::Error) -> PlatformError {
    if e.get_ref().is_some_and(|e| e.is::<Cancelled>()) {
        cancelled()
    } else {
        io_error(e)
    }
}

struct Split {
    base: PathBuf,
    size: u64,
    parts: Vec<File>,
    pos: u64,
    len: u64,
}

impl Split {
    fn name(base: &Path, k: usize) -> PathBuf {
        let mut s = base.as_os_str().to_owned();
        s.push(format!(".{:03}", k + 1));
        PathBuf::from(s)
    }
}

impl Drop for Split {
    fn drop(&mut self) {
        for (k, file) in self.parts.drain(..).enumerate() {
            let path = Self::name(&self.base, k);
            if security::version(&file).and_then(|v| security::check(&path, v)).is_ok() {
                let _ = fs::remove_file(path);
            }
        }
    }
}

fn volume(target: &FsPath, k: usize) -> FsPath {
    let mut name = target.as_bytes().to_vec();
    name.extend_from_slice(format!(".{:03}", k + 1).as_bytes());
    FsPath::parse_exact(&name).unwrap_or_else(|| target.clone())
}

fn publish_split(mut split: Split, source: &FsPath, archive: &FsPath, job: &Job) -> Result<Vec<(FsPath, FsPath)>, PlatformError> {
    let count = split.parts.len();
    let mut target = archive.clone();
    let mut replace = HashMap::new();
    for file in &split.parts {
        if job.cancelled() {
            return Err(cancelled());
        }
        file.sync_all().map_err(io_error)?;
    }
    for (k, file) in split.parts.iter().enumerate() {
        let dest = volume(archive, k);
        let path = std_path(&dest);
        let Some(to) = meta_of(&path) else { continue };
        let expected = security::current(&path);
        let from = Meta { size: file.metadata().map_err(io_error)?.len(), ..Meta::default() };
        match job.resolve(Conflict { source: source.clone(), target: dest, from, to }) {
            Some(Resolve::Replace) => {
                replace.insert(k, expected.map_err(io_error)?);
            }
            Some(Resolve::KeepBoth) => {
                let parent = archive.parent().unwrap_or_else(|| archive.clone());
                let name = numbered_by(&flit_core::name::display(archive.file_name()), false, |n| {
                    let base = std_path(&parent.join(n.as_bytes()));
                    (0..count).any(|i| Split::name(&base, i).symlink_metadata().is_ok())
                });
                target = parent.join(name.as_bytes());
                replace.clear();
                break;
            }
            Some(_) => return Ok(Vec::new()),
            None => return Err(cancelled()),
        }
    }
    let mut end = count;
    if !replace.is_empty() {
        loop {
            if job.cancelled() {
                return Err(cancelled());
            }
            match security::current(&std_path(&volume(&target, end))) {
                Ok(expected) => {
                    replace.insert(end, expected);
                    end += 1;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                Err(e) => return Err(io_error(e)),
            }
        }
    }
    let mut backups = Vec::new();
    let mut published = Vec::new();
    let result = (|| {
        for k in (0..end).rev() {
            if job.cancelled() {
                return Err(cancelled());
            }
            let dest = volume(&target, k);
            let path = std_path(&dest);
            if let Some(&expected) = replace.get(&k) {
                let backup = Split::name(&split.base, count + k);
                security::publish(&path, &backup).map_err(io_error)?;
                backups.push((backup.clone(), path.clone()));
                security::check(&backup, expected).map_err(io_error)?;
            }
            if k >= count {
                continue;
            }
            let staged = Split::name(&split.base, k);
            let version = security::version(&split.parts[k]).map_err(io_error)?;
            security::check(&staged, version).map_err(io_error)?;
            security::publish(&staged, &path).map_err(io_error)?;
            let file = split.parts.pop().ok_or_else(|| io_error(io::ErrorKind::InvalidData.into()))?;
            published.push((file, dest));
        }
        Ok(())
    })();
    if let Err(e) = result {
        for (file, dest) in published {
            let path = std_path(&dest);
            if security::version(&file).and_then(|v| security::check(&path, v)).is_ok() {
                let _ = fs::remove_file(path);
            }
        }
        let mut failure = e;
        for (backup, path) in backups {
            if let Err(error) = security::publish(&backup, &path) {
                failure = PlatformError::new(-1, flit_core::tr_en!(flit_core::i18n::S::ErrorsOpsSavedFile, original = path.display(), saved = backup.display(), error = error));
            }
        }
        return Err(failure);
    }
    for (backup, _) in backups {
        let _ = fs::remove_file(backup);
    }
    for k in replace.keys() {
        job.replaced(volume(&target, *k), None);
    }
    Ok(published.into_iter().rev().map(|(_, dest)| (source.clone(), dest)).collect())
}

impl Write for Split {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let k = (self.pos / self.size) as usize;
        while self.parts.len() <= k {
            self.parts.push(File::options().read(true).write(true).create_new(true).open(Self::name(&self.base, self.parts.len()))?);
        }
        let off = self.pos % self.size;
        let n = buf.len().min((self.size - off) as usize);
        let f = &mut self.parts[k];
        f.seek(SeekFrom::Start(off))?;
        f.write_all(&buf[..n])?;
        self.pos += n as u64;
        self.len = self.len.max(self.pos);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.parts.iter_mut().try_for_each(|f| f.flush())
    }
}

impl Seek for Split {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.pos = match to {
            SeekFrom::Start(p) => p,
            SeekFrom::End(d) => self.len.saturating_add_signed(d),
            SeekFrom::Current(d) => self.pos.saturating_add_signed(d),
        };
        Ok(self.pos)
    }
}

enum Sink {
    One(File),
    Split(Split),
}

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Sink::One(f) => f.write(buf),
            Sink::Split(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Sink::One(f) => f.flush(),
            Sink::Split(s) => s.flush(),
        }
    }
}

impl Seek for Sink {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        match self {
            Sink::One(f) => f.seek(to),
            Sink::Split(s) => s.seek(to),
        }
    }
}

pub(crate) fn zip_time(ticks: i64, offset: i32) -> zip::DateTime {
    let secs = ticks / 10_000_000 - 11_644_473_600 + offset as i64 * 60;
    let (y, m, d) = flit_core::fmt::civil_from_days(secs.div_euclid(86_400));
    let rem = secs.rem_euclid(86_400);
    if y < 1980 {
        return zip::DateTime::default();
    }
    zip::DateTime::from_date_and_time(y.min(2107) as u16, m as u8, d as u8, (rem / 3600) as u8, (rem % 3600 / 60) as u8, (rem % 60) as u8).unwrap_or_default()
}

fn open_source(source: &Source, job: &Job) -> Result<Option<File>, PlatformError> {
    match File::open(&source.path) {
        Ok(file) => Ok(Some(file)),
        Err(e) if source.required => Err(io_error(e)),
        Err(_) => {
            unreadable(source, job)?;
            Ok(None)
        }
    }
}

fn zip_entries<W: Write + Seek>(z: &mut zip::ZipWriter<W>, sources: &[Source], level: u8, password: Option<&str>, job: &Job, env: &Env<'_>) -> Result<(), PlatformError> {
    let method = if level == 0 { zip::CompressionMethod::Stored } else { zip::CompressionMethod::Deflated };
    let zerr = |e: zip::result::ZipError| match e {
        zip::result::ZipError::Io(e) => write_error(e),
        e => corrupt(&e.to_string()),
    };
    for s in sources {
        let base = zip::write::SimpleFileOptions::default().compression_method(method).compression_level((level > 0).then_some(level as i64)).last_modified_time(zip_time(s.modified, env.utc_offset)).large_file(s.size >= 0xFFFF_FFFF).unix_permissions(s.mode);
        let opts = match password {
            Some(pw) if !s.dir => base.with_aes_encryption(zip::AesMode::Aes256, pw),
            _ => base,
        };
        if s.dir {
            z.add_directory(&s.name, opts).map_err(zerr)?;
            job.update(|p| p.items += 1);
            continue;
        }
        let Some(file) = open_source(s, job)? else { continue };
        z.start_file(&s.name, opts).map_err(zerr)?;
        io::copy(&mut Progress { inner: file, job }, z).map_err(write_error)?;
        job.update(|p| p.items += 1);
    }
    Ok(())
}

fn write_zip<W: Write + Seek>(w: W, sources: &[Source], options: &Compression, job: &Job, env: &Env<'_>) -> Result<W, PlatformError> {
    let Some(password) = &options.password else { return crate::pzip::write(w, sources, options.level, threads(options) as usize, job, env) };
    let mut z = zip::ZipWriter::new(w);
    zip_entries(&mut z, sources, options.level, Some(password.0.as_str()), job, env)?;
    z.finish().map_err(|e| corrupt(&e.to_string()))
}

fn threads(options: &Compression) -> u32 {
    match options.threads {
        0 => std::thread::available_parallelism().map_or(1, |n| n.get() as u32),
        t => t,
    }
}

fn write_7z<W: Write + Seek>(w: W, sources: Vec<Source>, options: &Compression, job: &Job) -> Result<W, PlatformError> {
    use sevenz_rust2::{encoder_options::Lzma2Options, ArchiveEntry, ArchiveWriter, Password, SourceReader};
    let err = |e: sevenz_rust2::Error| match e {
        sevenz_rust2::Error::Io(e, _) => write_error(e),
        e => corrupt(&e.to_string()),
    };
    let mut kept = Vec::with_capacity(sources.len());
    for s in sources {
        if s.dir || File::open(&s.path).is_ok() {
            kept.push(s);
        } else {
            unreadable(&s, job)?;
        }
    }
    let mut z = ArchiveWriter::new(w).map_err(err)?;
    let level = options.level.min(9) as u32;
    let dict = if options.dictionary > 0 { options.dictionary } else { LZMA_DICT[level as usize] };
    let threads = threads(options);
    let mut lzma = if threads > 1 { Lzma2Options::from_level_mt(level, threads, dict as u64) } else { Lzma2Options::from_level(level) };
    lzma.set_dictionary_size(dict);
    if options.word > 0 {
        lzma.set_nice_len(options.word);
    }
    match &options.password {
        Some(pw) => {
            z.set_content_methods(vec![sevenz_rust2::encoder_options::AesEncoderOptions::new(Password::new(&pw.0)).into(), lzma.into()]);
            z.set_encrypt_header(options.encrypt_names);
        }
        None => {
            z.set_content_methods(vec![lzma.into()]);
            z.set_encrypt_header(false);
        }
    }
    let entry = |s: &Source| {
        let mut e = ArchiveEntry::from_path(&s.path, s.name.clone());
        e.is_directory = s.dir;
        e
    };
    let (files, rest): (Vec<&Source>, Vec<&Source>) = kept.iter().partition(|s| !s.dir && s.size > 0);
    for s in rest {
        z.push_archive_entry::<&[u8]>(entry(s), None).map_err(err)?;
        job.update(|p| p.items += 1);
    }
    if !files.is_empty() {
        let entries = files.iter().map(|s| entry(s)).collect();
        let readers = files.iter().map(|s| SourceReader::new(Lazy { path: s.path.clone(), file: None, job })).collect();
        z.push_archive_entries(entries, readers).map_err(err)?;
    }
    z.finish().map_err(write_error)
}

fn tar_header(s: &Source) -> tar::Header {
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(if s.dir { tar::EntryType::Directory } else { tar::EntryType::Regular });
    h.set_size(if s.dir { 0 } else { s.size });
    h.set_mode(s.mode);
    h.set_mtime((s.modified / 10_000_000 - 11_644_473_600).max(0) as u64);
    h
}

fn write_tar<W: Write>(w: W, sources: &[Source], job: &Job) -> Result<W, PlatformError> {
    let mut t = tar::Builder::new(w);
    tar_entries(&mut t, sources, job)?;
    t.into_inner().map_err(write_error)
}

fn append_tar_file<W: Write>(t: &mut tar::Builder<W>, header: &mut tar::Header, name: &str, reader: impl Read, size: u64) -> io::Result<()> {
    header.set_size(size);
    let mut body = reader.take(size);
    t.append_data(header, name, &mut body)?;
    if body.limit() != 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

fn tar_entries<W: Write>(t: &mut tar::Builder<W>, sources: &[Source], job: &Job) -> Result<(), PlatformError> {
    for s in sources {
        if job.cancelled() {
            return Err(cancelled());
        }
        let mut h = tar_header(s);
        if s.dir {
            t.append_data(&mut h, &s.name, io::empty()).map_err(write_error)?;
        } else {
            let Some(file) = open_source(s, job)? else { continue };
            let size = file.metadata().map_or(s.size, |m| m.len());
            append_tar_file(t, &mut h, &s.name, Progress { inner: file, job }, size).map_err(write_error)?;
        }
        job.update(|p| p.items += 1);
    }
    Ok(())
}

fn write_gz<W: Write>(w: W, s: &Source, level: u8, threads: usize, job: &Job) -> Result<W, PlatformError> {
    let file = File::open(&s.path).map_err(io_error)?;
    let name = s.name.rsplit('/').next().unwrap_or(&s.name).as_bytes().to_vec();
    let mtime = (s.modified / 10_000_000 - 11_644_473_600).clamp(0, u32::MAX as i64) as u32;
    let mut gz = crate::pzip::Gzip::new(w, level, threads, Some(&name), mtime).map_err(write_error)?;
    io::copy(&mut Progress { inner: file, job }, &mut gz).map_err(write_error)?;
    job.update(|p| p.items += 1);
    gz.finish().map_err(write_error)
}

fn write_all(sink: Sink, sources: Vec<Source>, format: Format, options: &Compression, job: &Job, env: &Env<'_>) -> Result<Sink, PlatformError> {
    let flush = |b: BufWriter<Sink>| b.into_inner().map_err(|e| io_error(e.into_error()));
    match format {
        Format::Zip => flush(write_zip(BufWriter::new(sink), &sources, options, job, env)?),
        Format::SevenZ => flush(write_7z(BufWriter::new(sink), sources, options, job)?),
        Format::Tar => flush(write_tar(BufWriter::new(sink), &sources, job)?),
        Format::Gz => flush(write_gz(BufWriter::new(sink), &sources[0], options.level, threads(options) as usize, job)?),
        Format::TarGz => {
            let gz = crate::pzip::Gzip::new(BufWriter::new(sink), options.level, threads(options) as usize, None, 0).map_err(write_error)?;
            flush(write_tar(gz, &sources, job)?.finish().map_err(write_error)?)
        }
        Format::Rar | Format::Lzh | Format::Zst | Format::TarZst | Format::Xz | Format::TarXz | Format::Bz2 | Format::TarBz2 => Err(corrupt("RAR, LZH, Zstandard, XZ and BZip2 archives cannot be created")),
    }
}

pub fn effective(format: Format, items: &[FsPath]) -> Format {
    let single_file = items.len() == 1 && std_path(&items[0]).is_file();
    if format == Format::Gz && !single_file {
        Format::TarGz
    } else {
        format
    }
}

pub fn compress(items: &[FsPath], archive: &FsPath, options: &Compression, job: &Job, env: &Env<'_>) -> Outcome {
    let fail = |e| (Vec::new(), e);
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let sources = collect(items, "", false, &|_| false, job).map_err(fail)?;
    if sources.is_empty() {
        return Ok(Vec::new());
    }
    let format = effective(options.format, items);
    job.update(|p| {
        p.stage = Stage::Running;
        p.total_items = sources.len() as u64;
        p.total_bytes = sources.iter().map(|s| s.size).sum();
    });
    if options.volume > 0 {
        let base = std_path(archive).with_file_name(format!("~{}-{}.flit-part", std::process::id(), crate::extract::next_part()));
        let split = Split { base, size: options.volume.max(64 << 10), parts: Vec::new(), pos: 0, len: 0 };
        let Sink::Split(split) = write_all(Sink::Split(split), sources, format, options, job, env).map_err(fail)? else {
            return Err(fail(io_error(io::ErrorKind::InvalidData.into())));
        };
        return publish_split(split, &items[0], archive, job).map_err(fail);
    }
    let mut target = archive.clone();
    let mut replace = None;
    if let Some(existing) = meta_of(&std_path(&target)) {
        let expected = security::current(&std_path(&target));
        let from = Meta { size: job.progress().total_bytes, ..Meta::default() };
        match job.resolve(Conflict { source: items[0].clone(), target: target.clone(), from, to: existing }) {
            Some(Resolve::Replace) => replace = Some(expected.map_err(|e| fail(io_error(e)))?),
            Some(Resolve::KeepBoth) => {
                let dir = std_path(&target.parent().unwrap_or_else(|| target.clone()));
                let name = numbered(&dir, &flit_core::name::display(target.file_name()), false);
                target = target.parent().unwrap_or_else(|| target.clone()).join(name.as_bytes());
            }
            Some(Resolve::Skip | Resolve::SkipSame | Resolve::ReplaceOlder) => return Ok(Vec::new()),
            None => return Err(fail(cancelled())),
        }
    }
    let path = std_path(&target);
    let part = path.with_file_name(format!("~{}-{}.flit-part", std::process::id(), crate::extract::next_part()));
    let file = File::create_new(&part).map_err(|e| fail(io_error(e)))?;
    let result = write_all(Sink::One(file), sources, format, options, job, env).and_then(|sink| {
        drop(sink);
        if job.cancelled() {
            return Err(cancelled());
        }
        if let Some(expected) = replace {
            security::check(&path, expected).map_err(io_error)?;
            fs::rename(&part, &path).map_err(io_error)?;
            job.replaced(target.clone(), None);
            Ok(())
        } else {
            security::publish(&part, &path).map_err(io_error)
        }
    });
    match result {
        Ok(()) => Ok(vec![(items[0].clone(), target)]),
        Err(e) => {
            let _ = fs::remove_file(&part);
            Err(fail(e))
        }
    }
}

fn root_of<'a>(source: &'a Source, prefix: &str) -> &'a str {
    let rest = &source.name[prefix.len()..];
    rest.split('/').next().unwrap_or(rest)
}

pub fn add(items: &[FsPath], archive: &FsPath, inner: &str, job: &Job, env: &Env<'_>) -> Outcome {
    let fail = |e| (Vec::new(), e);
    let path = std_path(archive);
    let format = index::sniff(&path, archive.file_name()).map_err(fail)?;
    if !format.can_add() {
        return Err(fail(PlatformError::new(-1, flit_core::i18n::S::ErrorsArchiveNoAdd.en())));
    }
    let index = index::open(archive, env.utc_offset).map_err(|e| fail(if format == Format::SevenZ && e.code == archive::PASSWORD_CODE { encrypted_add() } else { e }))?;
    if index.sevenz.as_ref().is_some_and(|a| a.blocks.iter().any(index::sevenz_encrypted)) {
        return Err(fail(encrypted_add()));
    }
    if index.shadowed {
        return Err(fail(PlatformError::new(-1, flit_core::i18n::S::ErrorsArchiveDuplicateNames.en())));
    }
    let real = if fs::symlink_metadata(&path).map_err(|e| fail(io_error(e)))?.file_type().is_symlink() { fs::canonicalize(&path).map_err(|e| fail(io_error(e)))? } else { path.clone() };
    let original = File::open(&real).map_err(|e| fail(io_error(e)))?;
    let expected = security::version(&original).map_err(|e| fail(io_error(e)))?;
    if format != Format::Zip && original.metadata().map_err(|e| fail(io_error(e)))?.permissions().readonly() {
        return Err(fail(io_error(io::Error::from_raw_os_error(if cfg!(windows) { 5 } else { 13 }))));
    }
    if crate::security::hard_links(&original).map_err(|e| fail(io_error(e)))? > 1 {
        return Err(fail(PlatformError::new(-1, flit_core::i18n::S::ErrorsArchiveHardLinked.en())));
    }
    if items.iter().any(|i| crate::locate(i).is_some_and(|(a, n)| a == *archive || !n.is_empty())) {
        return Err(fail(PlatformError::new(-1, "Items inside archives cannot be added to an archive; extract them first")));
    }
    let prefix = if inner.is_empty() { String::new() } else { format!("{inner}/") };
    let key_prefix = fold(&prefix);
    let mut drop_roots: HashSet<String> = HashSet::new();
    let mut rename: HashMap<String, String> = HashMap::new();
    let mut skip: HashSet<String> = HashSet::new();
    let links: Vec<String> = index.links.iter().map(|l| fold(l)).collect();
    let taken = |k: &str| index.items.iter().map(|i| &i.key).chain(&links).any(|key| key == k || (key.starts_with(k) && key.as_bytes().get(k.len()) == Some(&b'/')));
    let occupied = |name: &str| taken(&format!("{key_prefix}{}", fold(name)));
    let mut sources = collect(items, &prefix, true, &occupied, job).map_err(fail)?;
    let mut roots: HashSet<String> = sources.iter().map(|s| fold(root_of(s, &prefix))).collect();
    for item in items {
        let Some(name) = sources.iter().find(|s| s.from == *item).map(|s| root_of(s, &prefix).to_owned()) else { continue };
        let key = format!("{key_prefix}{}", fold(&name));
        if !taken(&key) {
            continue;
        }
        let existing = Meta { attrs: 0, ..Meta::default() };
        let from = meta_of(&std_path(item)).unwrap_or_default();
        match job.resolve(Conflict { source: item.clone(), target: archive.join(format!("{prefix}{name}").as_bytes()), from, to: existing }) {
            Some(Resolve::Replace) => {
                drop_roots.insert(key);
            }
            Some(Resolve::KeepBoth) => {
                let fresh = numbered_by(&name, from.attrs & flit_core::listing::attr::DIR != 0, |n| roots.contains(&fold(n)) || occupied(n));
                roots.insert(fold(&fresh));
                rename.insert(name, fresh);
            }
            Some(Resolve::Skip | Resolve::SkipSame | Resolve::ReplaceOlder) => {
                skip.insert(name);
            }
            None => return Err(fail(cancelled())),
        }
    }
    sources.retain(|s| !skip.contains(root_of(s, &prefix)));
    for s in &mut sources {
        let root = root_of(s, &prefix);
        let required = drop_roots.contains(&format!("{key_prefix}{}", fold(root)));
        if let Some(new) = rename.get(root) {
            s.name = format!("{prefix}{new}{}", &s.name[prefix.len() + root.len()..]);
        }
        s.required = required;
    }
    if sources.is_empty() {
        return Ok(Vec::new());
    }
    let dropped = |key: &str| drop_roots.iter().any(|r| key == r || (key.starts_with(r.as_str()) && key.as_bytes().get(r.len()) == Some(&b'/')));
    add_progress(job, &sources, if format == Format::Zip { 0 } else { index.entries as u64 }, if format == Format::Zip { 0 } else { index.unpacked });
    let part = real.with_file_name(format!("~{}-{}.flit-part", std::process::id(), crate::extract::next_part()));
    if job.cancelled() {
        return Err(fail(cancelled()));
    }
    let file = crate::security::create(&part, 0o600).map_err(|e| fail(io_error(e)))?;
    let result = (|| -> Result<(), PlatformError> {
        crate::security::preserve(&original, &part).map_err(io_error)?;
        let written = file.try_clone().map_err(io_error)?;
        if format != Format::Zip {
            let file = BufWriter::new(file);
            match format {
                Format::SevenZ => rewrite_7z(file, &real, &sources, &dropped, job)?,
                Format::Tar | Format::TarGz => rewrite_tar(file, &real, format, index.legacy, &sources, &dropped, job)?,
                _ => unreachable!(),
            }
            return written.sync_all().map_err(write_error);
        }
        let mut src = zip::ZipArchive::new(io::BufReader::new(File::open(&real).map_err(io_error)?)).map_err(|e| corrupt(&e.to_string()))?;
        if src.len() != index.entries {
            return Err(corrupt("The ZIP central directory is damaged"));
        }
        let by_ordinal: HashMap<usize, &index::Item> = index.items.iter().map(|i| (i.ordinal, i)).collect();
        let dropped_links: HashSet<usize> = index.link_ordinals.iter().zip(&links).filter(|(_, key)| dropped(key)).map(|(&ordinal, _)| ordinal).collect();
        let mut z = zip::ZipWriter::new(BufWriter::new(file));
        z.set_raw_comment(src.comment().into()).map_err(|e| corrupt(&e.to_string()))?;
        for k in 0..src.len() {
            let item = by_ordinal.get(&k).copied();
            if item.is_some_and(|i| dropped(&i.key)) || dropped_links.contains(&k) {
                continue;
            }
            let f = src.by_index_raw(k).map_err(|e| corrupt(&e.to_string()))?;
            let copied = match item {
                Some(i) => z.raw_copy_file_rename(f, if i.dir { format!("{}/", i.path) } else { i.path.clone() }),
                None => z.raw_copy_file(f),
            };
            copied.map_err(|e| corrupt(&e.to_string()))?;
        }
        zip_entries(&mut z, &sources, 6, None, job, env)?;
        z.finish().map_err(|e| corrupt(&e.to_string()))?.into_inner().map_err(|e| io_error(e.into_error()))?;
        written.sync_all().map_err(write_error)
    })()
    .and_then(|()| {
        if job.cancelled() {
            return Err(cancelled());
        }
        if let Some(zone) = crate::zone::read(&real) {
            crate::zone::mark_checked(&part, &zone).map_err(io_error)?;
        }
        crate::security::finish(&original, &part).map_err(io_error)?;
        security::check(&real, expected).map_err(io_error)?;
        fs::rename(&part, &real).map_err(io_error)
    });
    crate::forget(archive);
    match result {
        Ok(()) => Ok(Vec::new()),
        Err(e) => {
            let _ = fs::remove_file(&part);
            Err(fail(e))
        }
    }
}

fn add_progress(job: &Job, sources: &[Source], old_items: u64, old_bytes: u64) {
    job.update(|p| {
        p.stage = Stage::Running;
        p.total_items = old_items.saturating_add(sources.len() as u64);
        p.total_bytes = sources.iter().fold(old_bytes, |total, source| total.saturating_add(source.size));
    });
}

struct Counted<'a> {
    inner: Box<dyn Read>,
    position: &'a std::cell::Cell<u64>,
    job: &'a Job,
}

impl Read for Counted<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.job.cancelled() {
            return Err(io::Error::other(Cancelled));
        }
        let count = self.inner.read(buf)?;
        self.position.set(self.position.get().checked_add(count as u64).ok_or(io::ErrorKind::InvalidData)?);
        Ok(count)
    }
}

fn encrypted_add() -> PlatformError {
    PlatformError::new(-1, flit_core::i18n::S::ErrorsArchiveEncryptedAdd.en())
}

fn sevenz_write_error(e: sevenz_rust2::Error) -> PlatformError {
    match e {
        sevenz_rust2::Error::PasswordRequired | sevenz_rust2::Error::MaybeBadPassword(_) => encrypted_add(),
        sevenz_rust2::Error::Io(e, _) => write_error(e),
        e => corrupt(&e.to_string()),
    }
}

fn rewrite_7z<W: Write + Seek>(w: W, path: &Path, sources: &[Source], dropped: &impl Fn(&str) -> bool, job: &Job) -> Result<(), PlatformError> {
    use sevenz_rust2::{ArchiveEntry, ArchiveReader, ArchiveWriter, Password};
    let mut reader = ArchiveReader::new(io::BufReader::new(File::open(path).map_err(io_error)?), Password::empty()).map_err(sevenz_write_error)?;
    reader.set_thread_count(1);
    let mut writer = ArchiveWriter::new(w).map_err(sevenz_write_error)?;
    writer.set_content_methods(vec![sevenz_rust2::encoder_options::Lzma2Options::from_level(5).into()]);
    writer.set_encrypt_header(false);
    reader
        .for_each_entries(|entry, data| {
            if job.cancelled() {
                return Err(io::Error::other(Cancelled).into());
            }
            if crate::names::safe_path(&entry.name).is_some_and(|name| dropped(&fold(&name))) {
                io::copy(&mut Progress { inner: data, job }, &mut io::sink())?;
                job.update(|p| p.items += 1);
                return Ok(true);
            }
            if entry.has_stream {
                writer.push_archive_entry(entry.clone(), Some(Progress { inner: data, job }))?;
            } else {
                writer.push_archive_entry::<&[u8]>(entry.clone(), None)?;
            }
            job.update(|p| p.items += 1);
            Ok(true)
        })
        .map_err(sevenz_write_error)?;
    for source in sources {
        if job.cancelled() {
            return Err(cancelled());
        }
        let mut entry = ArchiveEntry::from_path(&source.path, source.name.clone());
        entry.is_directory = source.dir;
        if source.dir || (source.size == 0 && !source.required) {
            writer.push_archive_entry::<&[u8]>(entry, None).map_err(sevenz_write_error)?;
        } else {
            let Some(file) = open_source(source, job)? else { continue };
            writer.push_archive_entry(entry, Some(Progress { inner: file, job })).map_err(sevenz_write_error)?;
        }
        job.update(|p| p.items += 1);
    }
    writer.finish().map_err(write_error)?.flush().map_err(write_error)
}

fn tar_reader(path: &Path, format: Format) -> Result<Box<dyn Read>, PlatformError> {
    let file = io::BufReader::new(File::open(path).map_err(io_error)?);
    Ok(if format == Format::TarGz { Box::new(flate2::read::MultiGzDecoder::new(file)) } else { Box::new(file) })
}

fn copy_exact(reader: &mut dyn Read, writer: &mut dyn Write, bytes: u64, job: &Job, progress: bool) -> Result<(), PlatformError> {
    let mut left = bytes;
    let mut buf = [0; 64 * 1024];
    while left > 0 {
        if job.cancelled() {
            return Err(cancelled());
        }
        let count = left.min(buf.len() as u64) as usize;
        reader.read_exact(&mut buf[..count]).map_err(write_error)?;
        writer.write_all(&buf[..count]).map_err(write_error)?;
        left -= count as u64;
        if progress {
            job.update(|p| p.bytes += count as u64);
        }
    }
    Ok(())
}

fn rewrite_tar<W: Write>(w: W, path: &Path, format: Format, legacy: Option<flit_core::archive::Encoding>, sources: &[Source], dropped: &impl Fn(&str) -> bool, job: &Job) -> Result<(), PlatformError> {
    let write = |writer: &mut dyn Write| -> Result<(), PlatformError> {
        let parsed = std::cell::Cell::new(0);
        let mut archive = Tarball::new(Counted { inner: tar_reader(path, format)?, position: &parsed, job });
        let mut raw = tar_reader(path, format)?;
        let mut builder = tar::Builder::new(writer);
        let mut position = 0;
        for entry in archive.entries().map_err(write_error)? {
            if job.cancelled() {
                return Err(cancelled());
            }
            let entry = entry.map_err(write_error)?;
            let name = index::entry_text(&entry.path_bytes(), false, legacy);
            let keep = !crate::names::safe_path(&name).is_some_and(|name| dropped(&fold(&name)));
            let start = parsed.get();
            let size = stored_size(&entry).map_err(write_error)?;
            let end = start.checked_add(size).and_then(|end| end.checked_add((512 - size % 512) % 512)).ok_or_else(|| io_error(io::Error::from(io::ErrorKind::InvalidData)))?;
            let mut discard = io::sink();
            let sink: &mut dyn Write = if keep { builder.get_mut() } else { &mut discard };
            copy_exact(&mut raw, sink, start - position, job, false)?;
            copy_exact(&mut raw, sink, size, job, !entry.header().entry_type().is_dir())?;
            copy_exact(&mut raw, sink, end - start - size, job, false)?;
            job.update(|p| {
                p.items += 1;
                p.bytes += entry.size().saturating_sub(size);
            });
            position = end;
        }
        tar_entries(&mut builder, sources, job)?;
        builder.into_inner().map_err(write_error)?.flush().map_err(write_error)
    };
    if format == Format::TarGz {
        let mut gzip = flate2::write::GzEncoder::new(w, flate2::Compression::default());
        write(&mut gzip)?;
        gzip.finish().map_err(write_error)?.flush().map_err(write_error)
    } else {
        let mut w = w;
        write(&mut w)
    }
}

#[cfg(test)]
#[path = "../test/add_progress.rs"]
mod tests;
