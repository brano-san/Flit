use crate::index::{self, rar_error, sevenz_error, Raw};
use crate::tarball::{Entries, Tarball};
use crate::{corrupt, io_error};
use flit_core::archive::Format;
use flit_platform::PlatformError;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

const MAX_MEMBERS: usize = 100_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub name: String,
    pub size: u64,
}

fn too_large() -> PlatformError {
    corrupt("The archive entry is too large to read into memory")
}

fn sniffed(path: &Path) -> Result<Format, PlatformError> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    index::sniff(path, name.as_bytes())
}

fn named(raws: Vec<Raw>) -> Vec<Member> {
    raws.into_iter()
        .filter(|r| !r.dir && !r.link)
        .take(MAX_MEMBERS)
        .map(|r| {
            let name = String::from_utf8(r.name).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
            Member { name, size: r.size }
        })
        .collect()
}

fn tar_file(path: &Path) -> Result<BufReader<File>, PlatformError> {
    Ok(BufReader::new(File::open(path).map_err(io_error)?))
}

pub(crate) struct ArchiveReader {
    file: BufReader<File>,
    position: u64,
    end: u64,
}

impl ArchiveReader {
    pub(crate) fn new(file: BufReader<File>) -> Self {
        Self { file, position: 0, end: u64::MAX }
    }
}

impl Read for ArchiveReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.file.read(buf)?;
        self.position += n as u64;
        Ok(n)
    }
}

impl Seek for ArchiveReader {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let forward = match from {
            SeekFrom::Current(n) if n >= 0 => Some(n as u64),
            SeekFrom::Start(at) => at.checked_sub(self.position),
            _ => None,
        };
        if let Some(n) = forward {
            if n > self.end.saturating_sub(self.position) {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if n <= self.file.buffer().len() as u64 {
                self.file.consume(n as usize);
                self.position += n;
                return Ok(self.position);
            }
        }
        self.position = self.file.seek(from)?;
        Ok(self.position)
    }
}

pub(crate) fn seekable_tar(path: &Path) -> Result<Tarball<ArchiveReader>, PlatformError> {
    let file = tar_file(path)?;
    let end = file.get_ref().metadata().map_err(io_error)?.len();
    Ok(Tarball::new(ArchiveReader { file, position: 0, end }))
}

fn tar_damaged(e: io::Error) -> PlatformError {
    corrupt(&format!("The TAR archive is damaged: {e}"))
}

fn tar_regular(e: &tar::Entry<'_, impl Read>) -> bool {
    let kind = e.header().entry_type();
    kind.is_file() || kind.is_contiguous()
}

fn tar_members<R: Read>(entries: Entries<'_, R>) -> Result<Vec<Member>, PlatformError> {
    let mut out = Vec::new();
    for e in entries.take(MAX_MEMBERS) {
        let e = e.map_err(tar_damaged)?;
        if tar_regular(&e) {
            out.push(Member { name: String::from_utf8_lossy(&e.path_bytes()).into_owned(), size: e.size() });
        }
    }
    Ok(out)
}

fn tar_member<R: Read>(entries: Entries<'_, R>, name: &str, max: u64, streamed: bool) -> Result<Vec<u8>, PlatformError> {
    let mut skipped = 0u64;
    for e in entries.take(MAX_MEMBERS) {
        let e = e.map_err(tar_damaged)?;
        if tar_regular(&e) && String::from_utf8_lossy(&e.path_bytes()) == name {
            let size = e.size();
            let data = capped(e, size, max)?;
            if data.len() as u64 != size {
                return Err(tar_damaged(io::ErrorKind::UnexpectedEof.into()));
            }
            return Ok(data);
        }
        if streamed {
            skipped = skipped.saturating_add(e.size());
            if skipped > max {
                return Err(too_large());
            }
        }
    }
    Err(PlatformError::new(2, "The archive has no such entry"))
}

fn capped(reader: impl Read, size: u64, max: u64) -> Result<Vec<u8>, PlatformError> {
    if size > max {
        return Err(too_large());
    }
    let mut out = Vec::with_capacity(size.min(1 << 20) as usize);
    reader.take(max.saturating_add(1)).read_to_end(&mut out).map_err(io_error)?;
    if out.len() as u64 > max {
        return Err(too_large());
    }
    Ok(out)
}

pub fn members(path: &Path) -> Result<Vec<Member>, PlatformError> {
    let format = sniffed(path)?;
    Ok(match format {
        Format::Zip => {
            let mut f = File::open(path).map_err(io_error)?;
            let len = f.metadata().map_err(io_error)?.len();
            named(index::zip_index(&mut f, len, 0)?.0)
        }
        Format::SevenZ => named(index::sevenz_index(path, None)?.0),
        Format::Rar => named(index::rar_index(path, None, 0)?),
        Format::Tar => tar_members(seekable_tar(path)?.entries_with_seek().map_err(io_error)?)?,
        Format::TarGz => tar_members(Tarball::new(flate2::read::MultiGzDecoder::new(tar_file(path)?)).entries().map_err(io_error)?)?,
        Format::TarZst => tar_members(Tarball::new(index::zst_file(path)?).entries().map_err(io_error)?)?,
        Format::TarXz | Format::TarBz2 => tar_members(Tarball::new(index::stream_file(format, path)?).entries().map_err(io_error)?)?,
        Format::Gz | Format::Zst | Format::Xz | Format::Bz2 | Format::Lzh => return Err(corrupt("This archive format has no member listing")),
    })
}

pub fn read_member(path: &Path, name: &str, max: u64) -> Result<Vec<u8>, PlatformError> {
    let missing = || PlatformError::new(2, "The archive has no such entry");
    let format = sniffed(path)?;
    match format {
        Format::Zip => {
            let mut f = File::open(path).map_err(io_error)?;
            let len = f.metadata().map_err(io_error)?.len();
            let raws = index::zip_index(&mut f, len, 0)?.0;
            let ordinal = raws.iter().position(|r| !r.dir && String::from_utf8_lossy(&r.name) == name).ok_or_else(missing)?;
            let mut zip = zip::ZipArchive::new(BufReader::new(f)).map_err(|e| corrupt(&format!("The ZIP archive cannot be read: {e}")))?;
            if zip.len() != raws.len() {
                return Err(corrupt("The ZIP central directory is damaged"));
            }
            let entry = zip.by_index(ordinal).map_err(|e| corrupt(&format!("The ZIP entry cannot be read: {e}")))?;
            let size = entry.size();
            capped(entry, size, max)
        }
        Format::SevenZ => {
            let mut src = BufReader::new(File::open(path).map_err(io_error)?);
            let pw = sevenz_rust2::Password::empty();
            let a = sevenz_rust2::Archive::read_with_memory_limit(&mut src, &pw, index::SEVENZ_HEADER_KB).map_err(|e| sevenz_error(e, false))?;
            let target = a.files.iter().position(|e| !e.is_directory && e.name == name).ok_or_else(missing)?;
            let Some(block) = a.stream_map.file_block_index.get(target).copied().flatten() else { return Ok(Vec::new()) };
            let first = a.stream_map.block_first_file_index.get(block).copied().ok_or_else(missing)?;
            let skipped = a.files.get(first..target).unwrap_or(&[]).iter().fold(0u64, |sum, e| sum.saturating_add(e.size));
            let size = a.files.get(target).map_or(0, |e| e.size);
            if size > max || skipped.saturating_add(size) > max {
                return Err(too_large());
            }
            let (mut at, mut found) = (first, None);
            let decoder = sevenz_rust2::BlockDecoder::new_with_memory_limit(1, index::SEVENZ_DECODER_KB, block, &a, &pw, &mut src);
            decoder
                .for_each_entries(&mut |_, reader| {
                    let cur = at;
                    at += 1;
                    if cur == target {
                        found = Some(capped(reader, size, max));
                        return Ok(false);
                    }
                    Ok(cur < target)
                })
                .map_err(|e| sevenz_error(e, false))?;
            found.ok_or_else(missing)?
        }
        Format::Rar => {
            let mut cursor = unrar_ng::Archive::new(&crate::index::rar_path(path)).open_for_processing().map_err(|e| rar_error(e, false))?;
            let solid = cursor.is_solid();
            let mut skipped = 0u64;
            while let Some(header) = cursor.read_header().map_err(|e| rar_error(e, false))? {
                let entry = header.entry();
                if entry.is_file() && entry.filename.to_string_lossy() == name {
                    if entry.unpacked_size > max || skipped.saturating_add(entry.unpacked_size) > max {
                        return Err(too_large());
                    }
                    let (data, _) = header.read().map_err(|e| rar_error(e, false))?;
                    return if data.len() as u64 > max { Err(too_large()) } else { Ok(data) };
                }
                if solid {
                    skipped = skipped.saturating_add(entry.unpacked_size);
                    if skipped > max {
                        return Err(too_large());
                    }
                }
                cursor = header.skip().map_err(|e| rar_error(e, false))?;
            }
            Err(missing())
        }
        Format::Tar => tar_member(seekable_tar(path)?.entries_with_seek().map_err(io_error)?, name, max, false),
        Format::TarGz => tar_member(Tarball::new(flate2::read::MultiGzDecoder::new(tar_file(path)?)).entries().map_err(io_error)?, name, max, true),
        Format::TarZst => tar_member(Tarball::new(index::zst_file(path)?).entries().map_err(io_error)?, name, max, true),
        Format::TarXz | Format::TarBz2 => tar_member(Tarball::new(index::stream_file(format, path)?).entries().map_err(io_error)?, name, max, true),
        Format::Gz | Format::Zst | Format::Xz | Format::Bz2 | Format::Lzh => Err(corrupt("This archive format has no member listing")),
    }
}

#[cfg(test)]
#[path = "../test/member.rs"]
mod tests;
