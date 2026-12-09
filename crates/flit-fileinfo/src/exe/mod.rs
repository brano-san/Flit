use crate::{Field, Found, Section};
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;

mod elf;
mod pe;

const XZ_MEMORY_KB: u32 = 64 * 1024;

pub(crate) const EXTENSIONS: &[&str] = &["exe", "dll", "sys", "ocx", "cpl", "scr", "efi", "mui", "drv", "ax", "node", "winmd", "so", "o", "ko", "elf", "axf"];

pub(crate) fn handles(ext: &[u8]) -> bool {
    EXTENSIONS.iter().any(|e| e.as_bytes() == ext)
}

pub(crate) fn compressed_module(name: &[u8]) -> bool {
    [&b".ko.xz"[..], b".ko.zst"].iter().any(|tail| name.len() > tail.len() && name[name.len() - tail.len()..].eq_ignore_ascii_case(tail))
}

pub(crate) fn sniff(file: &mut File) -> bool {
    crate::read_head(file, 4).is_some_and(|h| h.starts_with(b"MZ") || h.starts_with(b"\x7fELF"))
}

pub(crate) fn read(file: &mut File, path: &Path, _ext: &str) -> Option<Found> {
    let head = crate::read_head(file, 6)?;
    if head.starts_with(b"MZ") {
        pe::read(file, path)
    } else if head.starts_with(b"\x7fELF") {
        elf::read(file, path)
    } else if head.starts_with(b"\xfd7zXZ\0") {
        xz_module(file)
    } else if head.starts_with(&flit_archive::zstd::MAGIC) {
        zst_module(file)
    } else {
        None
    }
}

fn xz_module(file: &mut (impl Read + Seek)) -> Option<Found> {
    file.seek(SeekFrom::Start(0)).ok()?;
    packed_module(lzma_rust2::XzReader::new_mem_limit(BufReader::new(file), false, XZ_MEMORY_KB), "XZ")
}

fn zst_module(file: &mut (impl Read + Seek)) -> Option<Found> {
    file.seek(SeekFrom::Start(0)).ok()?;
    packed_module(flit_archive::zstd::reader(BufReader::new(file)), "Zstandard")
}

fn packed_module(reader: impl Read, method: &str) -> Option<Found> {
    let mut out = Vec::new();
    let _ = reader.take(crate::MAX_ENTRY_BYTES).read_to_end(&mut out);
    if !out.starts_with(b"\x7fELF") {
        return None;
    }
    let mut found = elf::parse(&mut Cursor::new(out), "ko")?;
    found.field(Section::Program, Field::Compression, method);
    Some(found)
}
