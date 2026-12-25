use crate::names::{self, fold};
use crate::tarball::{Entries, Tarball};
use crate::{corrupt, io_error, password_error, std_path};
use flit_core::archive::{self, Encoding, Format, Secret};
use flit_core::path::FsPath;
use flit_platform::PlatformError;
use std::collections::hash_map::{Entry, HashMap};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

const TICKS_PER_SEC: i64 = 10_000_000;
const UNIX_EPOCH_SECS: i64 = 11_644_473_600;
const MAX_CENTRAL_DIRECTORY: u64 = 1 << 30;
const CACHED: usize = 8;

#[derive(Clone, Debug)]
pub struct Item {
    pub path: String,
    pub key: String,
    pub size: u64,
    pub modified: i64,
    pub dir: bool,
    pub mode: Option<u16>,
    pub ordinal: usize,
}

#[derive(Debug)]
pub struct Index {
    pub format: Format,
    pub items: Vec<Item>,
    pub by_parent: OnceLock<Vec<usize>>,
    pub rejected: Vec<String>,
    pub declared: bool,
    pub entries: usize,
    pub packed: u64,
    pub unpacked: u64,
    pub sevenz: Option<sevenz_rust2::Archive>,
    pub links: Vec<String>,
    pub link_ordinals: Vec<usize>,
    pub shadowed: bool,
    pub legacy: Option<Encoding>,
}

fn parent(key: &str) -> &str {
    key.rfind('/').map_or("", |i| &key[..=i])
}

impl Index {
    pub fn descendants(&self, prefix: &str) -> Option<Vec<usize>> {
        let key = |i: usize| self.items[i].key.as_str();
        let order = |i| (parent(key(i)), key(i));
        let sorted = self.by_parent.get_or_init(|| {
            let mut ids: Vec<_> = (0..self.items.len()).collect();
            ids.sort_unstable_by_key(|&i| order(i));
            ids
        });
        let start = sorted.partition_point(|&i| parent(key(i)) < prefix);
        let tail = &sorted[start..];
        let count = tail.partition_point(|&i| parent(key(i)).starts_with(prefix));
        if count == 0 {
            let folder = prefix.trim_end_matches('/');
            let pos = sorted.partition_point(|&i| order(i) < (parent(folder), folder));
            if !sorted[pos..].iter().take_while(|&&i| key(i) == folder).any(|&i| self.items[i].dir) {
                return None;
            }
        }
        let mut ids = tail[..count].to_vec();
        ids.sort_unstable();
        Some(ids)
    }
}

pub(crate) struct Raw {
    pub(crate) name: Vec<u8>,
    pub(crate) utf8: bool,
    pub(crate) size: u64,
    modified: i64,
    pub(crate) dir: bool,
    mode: Option<u16>,
    pub(crate) link: bool,
}

pub fn unix_ticks(secs: i64) -> i64 {
    if secs <= 0 {
        0
    } else {
        secs.checked_add(UNIX_EPOCH_SECS).and_then(|s| s.checked_mul(TICKS_PER_SEC)).unwrap_or(0)
    }
}

pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

pub fn dos_ticks(date: u16, time: u16, offset_min: i32) -> i64 {
    if date == 0 {
        return 0;
    }
    let (y, m, d) = (1980 + (date >> 9) as i64, ((date >> 5) & 15).clamp(1, 12) as u32, (date & 31).max(1) as u32);
    let secs = days_from_civil(y, m, d) * 86_400 + (time >> 11) as i64 * 3600 + ((time >> 5) & 63) as i64 * 60 + (time & 31) as i64 * 2;
    (secs - offset_min as i64 * 60 + UNIX_EPOCH_SECS) * TICKS_PER_SEC
}

fn le16(b: &[u8], at: usize) -> u16 {
    b.get(at..at + 2).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]))
}

fn le32(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn le64(b: &[u8], at: usize) -> u64 {
    b.get(at..at + 8).map_or(0, |s| u64::from_le_bytes(s.try_into().unwrap_or([0; 8])))
}

fn read_at(f: &mut (impl Read + Seek), at: u64, len: usize) -> std::io::Result<Vec<u8>> {
    let mut buf = vec![0; len];
    f.seek(SeekFrom::Start(at))?;
    f.read_exact(&mut buf)?;
    Ok(buf)
}

pub(crate) fn zip_entries(f: &mut (impl Read + Seek), len: u64, offset_min: i32) -> Result<Vec<Raw>, PlatformError> {
    let bad = || corrupt("The ZIP central directory is damaged");
    let tail_len = len.min(22 + 65_535 + 20) as usize;
    let tail = read_at(f, len - tail_len as u64, tail_len).map_err(io_error)?;
    let at = (0..tail.len().saturating_sub(21)).rev().find(|&i| le32(&tail, i) == 0x0605_4b50).ok_or_else(bad)?;
    let eocd_abs = len - tail_len as u64 + at as u64;
    let (mut count, mut cd_size, mut cd_off, mut cd_end) = (le16(&tail, at + 10) as u64, le32(&tail, at + 12) as u64, le32(&tail, at + 16) as u64, eocd_abs);
    if count == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_off == 0xFFFF_FFFF {
        let locator = read_at(f, eocd_abs.checked_sub(20).ok_or_else(bad)?, 20).map_err(io_error)?;
        if le32(&locator, 0) == 0x0706_4b50 {
            let z64_abs = le64(&locator, 8);
            let z64 = read_at(f, z64_abs, 56).map_err(io_error)?;
            if le32(&z64, 0) != 0x0606_4b50 {
                return Err(bad());
            }
            (count, cd_size, cd_off, cd_end) = (le64(&z64, 32), le64(&z64, 40), le64(&z64, 48), z64_abs);
        }
    }
    if cd_size > MAX_CENTRAL_DIRECTORY || cd_size > cd_end {
        return Err(bad());
    }
    let start = (cd_end - cd_size).max(cd_off);
    if start > len.saturating_sub(cd_size) {
        return Err(io_error(std::io::ErrorKind::UnexpectedEof.into()));
    }
    f.seek(SeekFrom::Start(start)).map_err(io_error)?;
    let mut remaining = cd_size as usize;
    let mut cd = BufReader::with_capacity(remaining.min(64 << 10), f);
    let mut header = [0; 46];
    let mut extra = Vec::new();
    let mut out = Vec::new();
    while out.len() < count as usize && remaining >= 4 {
        cd.read_exact(&mut header[..4]).map_err(io_error)?;
        if le32(&header, 0) != 0x0201_4b50 {
            break;
        }
        remaining = remaining.checked_sub(header.len()).ok_or_else(bad)?;
        cd.read_exact(&mut header[4..]).map_err(io_error)?;
        let made_by = le16(&header, 4) >> 8;
        let flags = le16(&header, 8);
        let (time, date) = (le16(&header, 12), le16(&header, 14));
        let size32 = le32(&header, 24);
        let mut size = size32 as u64;
        let (nlen, xlen, clen) = (le16(&header, 28) as usize, le16(&header, 30) as usize, le16(&header, 32) as usize);
        let ext = le32(&header, 38);
        remaining = remaining.checked_sub(nlen + xlen + clen).ok_or_else(bad)?;
        let mut name = vec![0; nlen];
        cd.read_exact(&mut name).map_err(io_error)?;
        extra.resize(xlen, 0);
        cd.read_exact(&mut extra).map_err(io_error)?;
        let (mut utf8, mut modified, mut unicode_name) = (flags & 0x800 != 0, 0i64, None);
        let mut q = 0usize;
        while q + 4 <= extra.len() {
            let (id, sz) = (le16(&extra, q), le16(&extra, q + 2) as usize);
            let data = extra.get(q + 4..q + 4 + sz).unwrap_or(&[]);
            match id {
                0x0001 if size32 == 0xFFFF_FFFF => size = le64(data, 0),
                0x7075 if data.len() > 5 && le32(data, 1) == crc32fast::hash(&name) => {
                    unicode_name = Some(&data[5..]);
                    utf8 = true;
                }
                0x000A if le16(data, 4) == 1 && le16(data, 6) >= 24 => modified = le64(data, 8) as i64,
                0x5455 if modified == 0 && data.first().is_some_and(|f| f & 1 != 0) => modified = unix_ticks(le32(data, 1) as i32 as i64),
                _ => {}
            }
            q += 4 + sz;
        }
        if let Some(unicode_name) = unicode_name {
            name = unicode_name.to_vec();
        }
        let unix = (ext >> 16) & 0o170_000;
        let dir = name.last().is_some_and(|&c| c == b'/' || c == b'\\') || (made_by == 3 && unix == 0o040_000) || (made_by != 3 && ext & 0x10 != 0);
        let link = made_by == 3 && unix == 0o120_000;
        if modified == 0 {
            modified = dos_ticks(date, time, offset_min);
        }
        let mode = (made_by == 3 && ext >> 16 != 0).then_some((ext >> 16) as u16 & 0o7777);
        out.push(Raw { name, utf8, size, modified, dir, link, mode });
        cd.seek_relative(clen as i64).map_err(io_error)?;
    }
    if out.len() < count as usize && count != 0xFFFF {
        return Err(bad());
    }
    Ok(out)
}

pub(crate) fn zip_index(f: &mut (impl Read + Seek), len: u64, offset_min: i32) -> Result<(Vec<Raw>, bool), PlatformError> {
    let raws = zip_entries(f, len, offset_min)?;
    let mut slots = HashMap::with_capacity(raws.len());
    let mut last = Vec::with_capacity(raws.len());
    for (i, raw) in raws.iter().enumerate() {
        match slots.entry(raw.name.as_slice()) {
            Entry::Occupied(slot) => last[*slot.get()] = i,
            Entry::Vacant(slot) => {
                slot.insert(last.len());
                last.push(i);
            }
        }
    }
    drop(slots);
    if last.len() == raws.len() {
        return Ok((raws, false));
    }
    let mut raws: Vec<_> = raws.into_iter().map(Some).collect();
    Ok((last.into_iter().filter_map(|i| raws[i].take()).collect(), true))
}

pub(crate) fn sevenz_index(path: &Path, password: Option<&Secret>) -> Result<(Vec<Raw>, sevenz_rust2::Archive), PlatformError> {
    let mut f = BufReader::new(File::open(path).map_err(io_error)?);
    let pw = password.map_or_else(sevenz_rust2::Password::empty, |p| sevenz_rust2::Password::new(&p.0));
    let a = sevenz_rust2::Archive::read_with_memory_limit(&mut f, &pw, SEVENZ_HEADER_KB).map_err(|e| sevenz_error(e, password.is_some()))?;
    let raws = a
        .files
        .iter()
        .map(|e| {
            let unix = if e.windows_attributes & 0x8000 != 0 { (e.windows_attributes >> 16) & 0o170_000 } else { 0 };
            let link = e.windows_attributes & 0x400 != 0 || unix == 0o120_000;
            let modified = if e.has_last_modified_date { u64::from(e.last_modified_date) as i64 } else { 0 };
            Raw { name: e.name.clone().into_bytes(), utf8: true, size: e.size, modified, dir: e.is_directory, link, mode: (e.windows_attributes & 0x8000 != 0).then_some((e.windows_attributes >> 16) as u16 & 0o7777) }
        })
        .collect();
    Ok((raws, a))
}

pub(crate) fn sevenz_encrypted(block: &sevenz_rust2::Block) -> bool {
    block.coders.iter().any(|c| c.encoder_method_id() == sevenz_rust2::EncoderMethod::ID_AES256_SHA256)
}

pub fn sevenz_error(e: sevenz_rust2::Error, had_password: bool) -> PlatformError {
    match e {
        sevenz_rust2::Error::PasswordRequired => password_error(had_password),
        sevenz_rust2::Error::MaybeBadPassword(_) => password_error(true),
        e => corrupt(&format!("The 7z archive cannot be read: {e}")),
    }
}

fn tar_index<R: Read>(entries: std::io::Result<Entries<'_, R>>) -> Result<Vec<Raw>, PlatformError> {
    let mut out = Vec::new();
    for e in entries.map_err(io_error)? {
        let e = e.map_err(|e| corrupt(&format!("The TAR archive is damaged: {e}")))?;
        let h = e.header();
        let kind = h.entry_type();
        if kind.is_pax_global_extensions() {
            out.push(Raw { name: Vec::new(), utf8: false, size: 0, modified: 0, dir: false, link: false, mode: None });
            continue;
        }
        let regular = kind.is_file() || kind.is_contiguous() || kind.is_dir();
        out.push(Raw { name: e.path_bytes().into_owned(), utf8: false, size: e.size(), modified: unix_ticks(h.mtime().unwrap_or(0) as i64), dir: kind.is_dir(), link: !regular, mode: h.mode().ok().map(|m| m as u16 & 0o7777) });
    }
    Ok(out)
}

struct GzHead {
    name: Option<Vec<u8>>,
    modified: i64,
}

fn gz_head(b: &[u8]) -> Option<GzHead> {
    if b.len() < 10 || b[0] != 0x1f || b[1] != 0x8b || b[2] != 8 {
        return None;
    }
    let flags = b[3];
    let mut p = 10usize;
    if flags & 4 != 0 {
        p += 2 + le16(b, p) as usize;
    }
    let name = (flags & 8 != 0).then(|| b.get(p..).and_then(|rest| rest.iter().position(|&c| c == 0).map(|end| rest[..end].to_vec()))).flatten();
    Some(GzHead { name, modified: unix_ticks(le32(b, 4) as i64) })
}

fn gz_has_tar(f: &mut (impl Read + Seek)) -> bool {
    let mut head = [0u8; 512];
    let _ = f.seek(SeekFrom::Start(0));
    let ok = flate2::read::MultiGzDecoder::new(BufReader::new(&mut *f)).read_exact(&mut head).is_ok();
    ok && &head[257..262] == b"ustar"
}

fn zst_has_tar(f: &mut (impl Read + Seek)) -> bool {
    let mut head = [0u8; 512];
    let _ = f.seek(SeekFrom::Start(0));
    let ok = crate::zstd::reader(BufReader::new(&mut *f)).read_exact(&mut head).is_ok();
    ok && &head[257..262] == b"ustar"
}

fn zst_counted(path: &Path, len: u64) -> Option<u64> {
    const COUNT_LIMIT: u64 = 32 << 20;
    (len <= COUNT_LIMIT).then(|| zst_file(path).ok().and_then(|mut r| std::io::copy(&mut r, &mut std::io::sink()).ok())).flatten()
}

pub(crate) fn zst_file(path: &Path) -> Result<crate::zstd::ZstdReader<BufReader<File>>, PlatformError> {
    Ok(crate::zstd::reader(BufReader::new(File::open(path).map_err(io_error)?)))
}

const XZ_MEMORY_KB: u32 = 256 * 1024;
pub(crate) const SEVENZ_HEADER_KB: usize = 1024 * 1024;
pub(crate) const SEVENZ_DECODER_KB: usize = 4 * 1024 * 1024;
pub(crate) const SEVENZ_UNLIMITED_KB: usize = usize::MAX / 1024;
const XZ_MAGIC: [u8; 6] = [0xfd, b'7', b'z', b'X', b'Z', 0];

pub(crate) fn stream<R: Read + 'static>(format: Format, source: R) -> Box<dyn Read> {
    let source = BufReader::new(source);
    match format {
        Format::Xz | Format::TarXz => Box::new(lzma_rust2::XzReader::new_mem_limit(source, true, XZ_MEMORY_KB)),
        Format::Bz2 | Format::TarBz2 => Box::new(bzip2::read::MultiBzDecoder::new(source)),
        Format::Zst | Format::TarZst => Box::new(crate::zstd::reader(source)),
        _ => Box::new(flate2::read::MultiGzDecoder::new(source)),
    }
}

pub(crate) fn stream_file(format: Format, path: &Path) -> Result<Box<dyn Read>, PlatformError> {
    Ok(stream(format, File::open(path).map_err(io_error)?))
}

fn stream_has_tar(format: Format, path: &Path) -> bool {
    let mut head = [0u8; 512];
    stream_file(format, path).is_ok_and(|mut r| r.read_exact(&mut head).is_ok()) && &head[257..262] == b"ustar"
}

fn stream_counted(format: Format, path: &Path, len: u64) -> Option<u64> {
    const COUNT_LIMIT: u64 = 32 << 20;
    (len <= COUNT_LIMIT).then(|| stream_file(format, path).ok().and_then(|mut r| std::io::copy(&mut r, &mut std::io::sink()).ok())).flatten()
}

fn tar_of(single: Format) -> Format {
    match single {
        Format::Xz => Format::TarXz,
        _ => Format::TarBz2,
    }
}

pub fn sniff(path: &Path, name: &[u8]) -> Result<Format, PlatformError> {
    let mut f = File::open(path).map_err(io_error)?;
    match sniff_reader(&mut f, name)? {
        single @ (Format::Xz | Format::Bz2) if archive::format_of(name) == Some(tar_of(single)) || stream_has_tar(single, path) => Ok(tar_of(single)),
        format => Ok(format),
    }
}

fn sniff_reader(f: &mut (impl Read + Seek), name: &[u8]) -> Result<Format, PlatformError> {
    let mut head = [0u8; 512];
    let n = f.read(&mut head).map_err(io_error)?;
    let head = &head[..n];
    Ok(match head {
        [b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C, ..] => Format::SevenZ,
        [b'R', b'a', b'r', b'!', 0x1A, 0x07, ..] => Format::Rar,
        [0x1f, 0x8b, ..] if archive::format_of(name) == Some(Format::TarGz) || gz_has_tar(f) => Format::TarGz,
        [0x1f, 0x8b, ..] => Format::Gz,
        [0x28, 0xb5, 0x2f, 0xfd, ..] if archive::format_of(name) == Some(Format::TarZst) || zst_has_tar(f) => Format::TarZst,
        [0x28, 0xb5, 0x2f, 0xfd, ..] => Format::Zst,
        _ if head.starts_with(&XZ_MAGIC) => Format::Xz,
        [b'B', b'Z', b'h', b'1'..=b'9', ..] => Format::Bz2,
        _ if head.len() >= 262 && &head[257..262] == b"ustar" => Format::Tar,
        [b'P', b'K', ..] => Format::Zip,
        [_, _, b'-', b'l', b'h' | b'z', _, b'-', ..] => Format::Lzh,
        _ => match archive::format_of(name) {
            Some(Format::Tar) => Format::Tar,
            Some(Format::Zip) => Format::Zip,
            _ => return Err(corrupt("This file is not an archive Flit can open")),
        },
    })
}

#[cfg(feature = "fuzzing")]
pub fn fuzz_archive_headers(bytes: &[u8]) -> Result<(Format, Vec<Vec<u8>>), PlatformError> {
    let mut reader = std::io::Cursor::new(bytes);
    let format = sniff_reader(&mut reader, b"")?;
    let names = match format {
        Format::Zip => zip_entries(&mut reader, bytes.len() as u64, 0)?.into_iter().map(|entry| entry.name).collect(),
        Format::Gz | Format::TarGz => gz_head(bytes).ok_or_else(|| corrupt("The GZip header is damaged"))?.name.into_iter().collect(),
        Format::Tar => {
            reader.set_position(0);
            tar_index(Tarball::new(reader).entries_with_seek())?.into_iter().map(|entry| entry.name).collect()
        }
        _ => Vec::new(),
    };
    Ok((format, names))
}

#[cfg(unix)]
pub(crate) fn rar_path(path: &Path) -> PathBuf {
    const CHARS_READ_FROM_A_VOLUME_NAME: usize = 2048;
    let (Some(dir), Some(name)) = (path.parent().filter(|dir| dir.is_absolute()), path.file_name()) else { return path.to_owned() };
    let padded = [dir.as_os_str(), "/".repeat(CHARS_READ_FROM_A_VOLUME_NAME).as_ref(), name].into_iter().collect::<std::ffi::OsString>();
    if padded.len() < libc::PATH_MAX as usize {
        padded.into()
    } else {
        path.to_owned()
    }
}

#[cfg(windows)]
pub(crate) fn rar_path(path: &Path) -> PathBuf {
    path.to_owned()
}

pub(crate) fn rar_index(path: &Path, password: Option<&Secret>, offset_min: i32) -> Result<Vec<Raw>, PlatformError> {
    let path = &rar_path(path);
    let list = match password {
        Some(p) => unrar_ng::Archive::with_password(path, p.0.as_bytes()).open_for_listing(),
        None => unrar_ng::Archive::new(path).open_for_listing(),
    }
    .map_err(|e| rar_error(e, password.is_some()))?;
    let mut out = Vec::new();
    for h in list {
        let h = h.map_err(|e| rar_error(e, password.is_some()))?;
        let name = h.filename.to_string_lossy().into_owned().into_bytes();
        let modified = dos_ticks((h.file_time >> 16) as u16, h.file_time as u16, offset_min);
        out.push(Raw { name, utf8: true, size: h.unpacked_size, modified, dir: h.is_directory(), mode: None, link: rar_link(h.file_attr) });
    }
    Ok(out)
}

fn rar_link(attributes: u32) -> bool {
    let readable = attributes & 0o400 != 0;
    match attributes & 0o170_000 {
        0o120_000 if readable => true,
        0o040_000 | 0o100_000 if readable => false,
        _ => attributes & 0x400 != 0,
    }
}

pub fn lzh_error(e: impl std::fmt::Display) -> PlatformError {
    corrupt(&format!("The LZH archive cannot be read: {e}"))
}

pub(crate) fn lzh_name(header: &delharc::LhaHeader) -> Vec<u8> {
    use delharc::header::ext::{EXT_HEADER_FILENAME, EXT_HEADER_PATH};
    let until_nul = |name: &[u8]| name.split(|&c| c == 0).next().unwrap_or(&[]).to_vec();
    let (mut path, mut name) = (Vec::new(), Vec::new());
    for extra in header.iter_extra() {
        match extra {
            [EXT_HEADER_FILENAME, data @ ..] => name = until_nul(data),
            [EXT_HEADER_PATH, data @ ..] => {
                path.extend(data.iter().map(|&c| if c == 0xFF { b'/' } else { c }));
                if path.last() != Some(&b'/') {
                    path.push(b'/');
                }
            }
            _ => {}
        }
    }
    path.extend(if name.is_empty() { until_nul(&header.filename) } else { name });
    let start = path.iter().position(|c| !matches!(c, b'/' | b'\\')).unwrap_or(path.len());
    path.split_off(start)
}

fn lzh_index(path: &Path, offset_min: i32) -> Result<Vec<Raw>, PlatformError> {
    let mut r = delharc::parse_file(path).map_err(lzh_error)?;
    let mut out = Vec::new();
    loop {
        let h = r.header();
        let modified = if h.level < 2 { dos_ticks((h.last_modified >> 16) as u16, h.last_modified as u16, offset_min) } else { unix_ticks(h.last_modified as i64) };
        out.push(Raw { name: lzh_name(h), utf8: false, size: h.original_size, modified, dir: h.is_directory(), mode: None, link: false });
        if !r.seek_next_file().map_err(lzh_error)? {
            return Ok(out);
        }
    }
}

pub fn rar_error(e: unrar_ng::error::UnrarError, had_password: bool) -> PlatformError {
    use unrar_ng::error::Code;
    match e.code {
        Code::MissingPassword => password_error(had_password),
        Code::BadPassword => password_error(true),
        code => corrupt(&format!("The RAR archive cannot be read ({code:?})")),
    }
}

pub(crate) fn entry_text(name: &[u8], utf8: bool, legacy: Option<Encoding>) -> String {
    match (utf8, legacy) {
        (true, _) | (false, None) => String::from_utf8_lossy(name).into_owned(),
        (false, Some(e)) => names::decode(name, e),
    }
}

fn build(archive: &FsPath, path: &Path, len: u64, offset_min: i32) -> Result<Index, PlatformError> {
    let format = sniff(path, archive.file_name())?;
    let password = archive::password(archive);
    let mut shadowed = false;
    let (raws, sevenz) = match format {
        Format::Zip => {
            let (raws, duplicates) = zip_index(&mut File::open(path).map_err(io_error)?, len, offset_min)?;
            shadowed = duplicates;
            (raws, None)
        }
        Format::SevenZ => {
            let (raws, a) = sevenz_index(path, password.as_ref())?;
            (raws, Some(a))
        }
        Format::Tar => (tar_index(crate::member::seekable_tar(path)?.entries_with_seek())?, None),
        Format::TarGz => (tar_index(Tarball::new(flate2::read::MultiGzDecoder::new(BufReader::new(File::open(path).map_err(io_error)?))).entries())?, None),
        Format::TarZst => (tar_index(Tarball::new(zst_file(path)?).entries())?, None),
        Format::TarXz | Format::TarBz2 => (tar_index(Tarball::new(stream_file(format, path)?).entries())?, None),
        Format::Xz | Format::Bz2 => {
            let modified = std::fs::metadata(path).ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| unix_ticks(d.as_secs() as i64));
            (vec![Raw { name: archive::stem(archive.file_name()).to_vec(), utf8: false, size: stream_counted(format, path, len).unwrap_or(0), modified, dir: false, mode: None, link: false }], None)
        }
        Format::Rar => (rar_index(path, password.as_ref(), offset_min)?, None),
        Format::Lzh => (lzh_index(path, offset_min)?, None),
        Format::Zst => {
            let mut f = File::open(path).map_err(io_error)?;
            let head = read_at(&mut f, 0, len.min(32) as usize).map_err(io_error)?;
            let modified = f.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| unix_ticks(d.as_secs() as i64));
            (vec![Raw { name: archive::stem(archive.file_name()).to_vec(), utf8: false, size: crate::zstd::content_size(&head).or_else(|| zst_counted(path, len)).unwrap_or(0), modified, dir: false, mode: None, link: false }], None)
        }
        Format::Gz => {
            let mut f = File::open(path).map_err(io_error)?;
            let head = read_at(&mut f, 0, len.min(64 * 1024) as usize).map_err(io_error)?;
            let tail = read_at(&mut f, len.saturating_sub(4), 4.min(len as usize)).map_err(io_error)?;
            let h = gz_head(&head).ok_or_else(|| corrupt("The GZip header is damaged"))?;
            let stem = archive::stem(archive.file_name()).to_vec();
            let name = h.name.map(|n| n.rsplit(|&c| c == b'/' || c == b'\\').next().unwrap_or(&[]).to_vec()).filter(|n| !n.is_empty()).unwrap_or(stem);
            (vec![Raw { name, utf8: false, size: le32(&tail, 0) as u64, modified: h.modified, dir: false, mode: None, link: false }], None)
        }
    };
    let chosen = archive::chosen_encoding(archive);
    let detected = names::detect(raws.iter().filter(|r| !r.utf8).map(|r| r.name.as_slice()));
    if let Some(e) = detected {
        archive::set_detected_encoding(archive, e);
    }
    let legacy = chosen.or(detected);
    let unpacked = raws.iter().filter(|r| !r.dir).fold(0u64, |total, r| total.saturating_add(r.size));
    let mut index = Index {
        format,
        by_parent: OnceLock::new(),
        items: Vec::with_capacity(raws.len()),
        rejected: Vec::new(),
        declared: !matches!(format, Format::Gz | Format::Zst | Format::Xz | Format::Bz2),
        entries: raws.len(),
        packed: len,
        unpacked,
        sevenz,
        links: Vec::new(),
        link_ordinals: Vec::new(),
        shadowed,
        legacy,
    };
    for (ordinal, r) in raws.into_iter().enumerate() {
        let text = entry_text(&r.name, r.utf8, legacy);
        match names::safe_path(&text) {
            Some(path) if r.link => {
                index.links.push(path);
                index.link_ordinals.push(ordinal);
            }
            Some(path) => {
                let key = fold(&path);
                index.items.push(Item { path, key, size: if r.dir { 0 } else { r.size }, modified: r.modified, dir: r.dir, mode: r.mode, ordinal });
            }
            None if text.trim_matches(['/', '\\', '.']).is_empty() => {}
            None => index.rejected.push(text),
        }
    }
    Ok(index)
}

struct Cached {
    key: Vec<u8>,
    len: u64,
    modified: Option<SystemTime>,
    encoding: Option<Encoding>,
    password: Option<Secret>,
    index: Arc<Index>,
}

static CACHE: Mutex<Vec<Cached>> = Mutex::new(Vec::new());

pub fn open(archive: &FsPath, offset_min: i32) -> Result<Arc<Index>, PlatformError> {
    let path = std_path(archive);
    let meta = std::fs::metadata(&path).map_err(io_error)?;
    let (key, len, modified) = (archive::cache_key(archive), meta.len(), meta.modified().ok());
    let (encoding, password) = (archive::chosen_encoding(archive), archive::password(archive));
    let same = |c: &Cached| c.key == key && c.len == len && c.modified == modified && c.encoding == encoding && c.password == password;
    {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = cache.iter().position(same) {
            let hit = cache.remove(i);
            let index = hit.index.clone();
            cache.push(hit);
            return Ok(index);
        }
    }
    let index = Arc::new(build(archive, &path, len, offset_min)?);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|c| c.key != key);
    if cache.len() >= CACHED {
        cache.remove(0);
    }
    cache.push(Cached { key, len, modified, encoding, password, index: index.clone() });
    Ok(index)
}

pub fn forget(archive: &FsPath) {
    let key = archive::cache_key(archive);
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).retain(|c| c.key != key);
}
