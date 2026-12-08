use crate::{Field, Found, Section};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

mod icon;
mod imports;
mod manifest;
mod resources;
mod signature;
mod version;

const MAX_SECTIONS: usize = 96;
const MAX_READ: usize = 16 << 20;
const DIR_EXPORT: usize = 0;
const DIR_IMPORT: usize = 1;
const DIR_RESOURCE: usize = 2;
const DIR_SECURITY: usize = 4;
const DIR_DEBUG: usize = 6;
const DIR_LOAD_CONFIG: usize = 10;
const DIR_DELAY_IMPORT: usize = 13;
const DIR_CLR: usize = 14;

pub(super) fn read(file: &mut File, path: &Path) -> Option<Found> {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    parse(file, &ext)
}

#[derive(Clone, Copy, Default)]
struct Dir {
    rva: u32,
    size: u32,
}

struct Sect {
    va: u32,
    vsize: u32,
    raw_ptr: u32,
    raw_size: u32,
    flags: u32,
}

struct Image<'r, R> {
    r: &'r mut R,
    len: u64,
    headers: u32,
    sections: Vec<Sect>,
    dirs: [Dir; 16],
    pe64: bool,
    image_base: u64,
}

struct Headers {
    machine: u16,
    stamp: u32,
    characteristics: u16,
    entry: u32,
    code_size: u32,
    subsystem: u16,
    dll_characteristics: u16,
    subsystem_version: (u16, u16),
}

fn parse(r: &mut (impl Read + Seek), ext: &str) -> Option<Found> {
    let len = r.seek(SeekFrom::End(0)).ok()?;
    let dos = crate::read_at(r, 0, 64.min(len) as usize)?;
    if !dos.starts_with(b"MZ") {
        return None;
    }
    let lfanew = u64::from(u32le(&dos, 0x3c).unwrap_or(0));
    let signature = if lfanew >= 4 && lfanew.checked_add(4).is_some_and(|end| end <= len) { crate::read_at(r, lfanew, 4) } else { None };
    let mut found = Found::default();
    let legacy = match signature.as_deref() {
        Some(b"PE\0\0") => None,
        Some([b'N', b'E', ..]) => Some("16-bit Windows (NE)"),
        Some([b'L', b'E', ..]) => Some("Linear executable (LE)"),
        Some([b'L', b'X', ..]) => Some("OS/2 (LX)"),
        _ => Some("DOS program"),
    };
    if let Some(kind) = legacy {
        found.field(Section::Program, Field::BinaryKind, kind);
        return Some(found);
    }
    let (mut img, head) = open(r, len, lfanew)?;
    describe(&mut img, &head, ext, &mut found);
    Some(found)
}

fn open<R: Read + Seek>(r: &mut R, len: u64, lfanew: u64) -> Option<(Image<'_, R>, Headers)> {
    let coff = crate::read_at(r, lfanew + 4, 20)?;
    let machine = u16le(&coff, 0)?;
    let count = usize::from(u16le(&coff, 2)?).min(MAX_SECTIONS);
    let stamp = u32le(&coff, 4)?;
    let opt_size = u16le(&coff, 16)?;
    let characteristics = u16le(&coff, 18)?;
    if !(2..=0x1000).contains(&opt_size) {
        return None;
    }
    let opt_at = lfanew + 24;
    let opt = crate::read_at(r, opt_at, usize::from(opt_size))?;
    let pe64 = match u16le(&opt, 0)? {
        0x10b => false,
        0x20b => true,
        _ => return None,
    };
    let image_base = if pe64 { u64le(&opt, 24).unwrap_or(0) } else { u64::from(u32le(&opt, 28).unwrap_or(0)) };
    let dirs_at = if pe64 { 108 } else { 92 };
    let mut dirs = [Dir::default(); 16];
    let dir_count = u32le(&opt, dirs_at).unwrap_or(0).min(16) as usize;
    for (i, dir) in dirs.iter_mut().enumerate().take(dir_count) {
        let at = dirs_at + 4 + i * 8;
        if let (Some(rva), Some(size)) = (u32le(&opt, at), u32le(&opt, at + 4)) {
            *dir = Dir { rva, size };
        }
    }
    let head = Headers {
        machine,
        stamp,
        characteristics,
        entry: u32le(&opt, 16).unwrap_or(0),
        code_size: u32le(&opt, 4).unwrap_or(0),
        subsystem: u16le(&opt, 68).unwrap_or(0),
        dll_characteristics: u16le(&opt, 70).unwrap_or(0),
        subsystem_version: (u16le(&opt, 48).unwrap_or(0), u16le(&opt, 50).unwrap_or(0)),
    };
    let table = crate::read_at(r, opt_at + u64::from(opt_size), count * 40).unwrap_or_default();
    let sections = table.chunks_exact(40).filter_map(|s| Some(Sect { vsize: u32le(s, 8)?, va: u32le(s, 12)?, raw_size: u32le(s, 16)?, raw_ptr: u32le(s, 20)?, flags: u32le(s, 36)? })).collect();
    let headers = u32le(&opt, 60).unwrap_or(0).min(u32::try_from(len).unwrap_or(u32::MAX));
    Some((Image { r, len, headers, sections, dirs, pe64, image_base }, head))
}

impl<R: Read + Seek> Image<'_, R> {
    fn locate(&self, rva: u32) -> Option<(u64, u64)> {
        if rva < self.headers {
            return Some((u64::from(rva), u64::from(self.headers - rva)));
        }
        self.sections.iter().find_map(|s| {
            let delta = rva.checked_sub(s.va)?;
            let span = if s.vsize == 0 { s.raw_size } else { s.vsize.min(s.raw_size) };
            (delta < span).then(|| (u64::from(s.raw_ptr) + u64::from(delta), u64::from(span - delta)))
        })
    }

    fn upto(&mut self, rva: u32, max: usize) -> Option<Vec<u8>> {
        let (offset, available) = self.locate(rva)?;
        let room = self.len.checked_sub(offset)?;
        let n = available.min(room).min(max.min(MAX_READ) as u64) as usize;
        if n == 0 {
            return None;
        }
        crate::read_at(self.r, offset, n)
    }

    fn at(&mut self, rva: u32, len: usize) -> Option<Vec<u8>> {
        if len > MAX_READ {
            return None;
        }
        self.upto(rva, len).filter(|b| b.len() == len)
    }

    fn cstr(&mut self, rva: u32, max: usize) -> Option<String> {
        let bytes = self.upto(rva, max)?;
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        let text = String::from_utf8_lossy(bytes.get(..end)?).into_owned();
        (!text.trim().is_empty()).then_some(text)
    }

    fn dir(&self, index: usize) -> Option<Dir> {
        self.dirs.get(index).copied().filter(|d| d.rva != 0)
    }
}

fn describe<R: Read + Seek>(img: &mut Image<'_, R>, head: &Headers, ext: &str, found: &mut Found) {
    let tree = resources::Tree::open(img);
    if let Some(tree) = &tree {
        if let Some(bytes) = tree.first_data(img, resources::RT_VERSION, 1 << 20) {
            version::read(&bytes, found);
        }
    }
    let clr = clr(img);
    let imports = imports::list(img, DIR_IMPORT);
    found.field(Section::Program, Field::Architecture, architecture(img, head, clr.as_ref()));
    found.field(Section::Program, Field::BinaryKind, kind(img, head, clr.is_some(), &imports, ext));
    if let Some(name) = subsystem(head.subsystem) {
        found.field(Section::Program, Field::Subsystem, name);
    }
    found.field(Section::Program, Field::Runtime, clr.as_ref().map_or_else(|| "Native".to_owned(), Clr::describe));
    if let Some(built) = built(img, head.stamp) {
        found.field(Section::Program, Field::Built, built);
    }
    if matches!(head.subsystem, 1..=3 | 9 | 16) {
        if let Some(os) = windows_name(head.subsystem_version) {
            found.field(Section::Program, Field::MinimumOs, os);
        }
    }
    if let Some(tree) = &tree {
        if let Some(bytes) = tree.manifest(img) {
            manifest::read(&bytes, found);
        }
    }
    if let Some(dir) = img.dir(DIR_SECURITY) {
        signature::read(img, dir, found);
    }
    for (name, count) in &imports {
        found.text(Section::Dependencies, name, count.to_string());
    }
    for (name, count) in imports::list(img, DIR_DELAY_IMPORT) {
        found.text(Section::DelayedDependencies, name, count.to_string());
    }
    imports::exports(img, found);
    if let Some(tree) = &tree {
        tree.summary(img, found);
        tree.icons(img, found);
    }
}

fn architecture<R: Read + Seek>(img: &mut Image<'_, R>, head: &Headers, clr: Option<&Clr>) -> String {
    if let Some(clr) = clr {
        if head.machine == 0x14c && !img.pe64 && clr.flags & 1 != 0 && (clr.flags & 2 == 0 || clr.flags & 0x0002_0000 != 0) {
            return "Any CPU".to_owned();
        }
        if machine_name(head.machine).is_none() {
            for (os, mask) in [("Linux", 0x7b79u16), ("macOS", 0x4644), ("FreeBSD", 0xadc4), ("NetBSD", 0x1993), ("SunOS", 0x1992)] {
                if let Some(name) = machine_name(head.machine ^ mask) {
                    return format!("{name} (ReadyToRun for {os})");
                }
            }
        }
    }
    if img.pe64 && matches!(head.machine, 0x8664 | 0xaa64) && hybrid(img) {
        return if head.machine == 0x8664 { "ARM64EC" } else { "ARM64X" }.to_owned();
    }
    machine_name(head.machine).map_or_else(|| format!("Unknown (0x{:04X})", head.machine), str::to_owned)
}

fn hybrid<R: Read + Seek>(img: &mut Image<'_, R>) -> bool {
    let Some(dir) = img.dir(DIR_LOAD_CONFIG) else { return false };
    let Some(config) = img.upto(dir.rva, 512) else { return false };
    let size = u32le(&config, 0).unwrap_or(0);
    size >= 208 && u64le(&config, 200).is_some_and(|p| p != 0)
}

fn machine_name(machine: u16) -> Option<&'static str> {
    Some(match machine {
        0x14c => "x86",
        0x8664 => "x64",
        0xaa64 => "ARM64",
        0xa641 => "ARM64EC",
        0xa64e => "ARM64X",
        0x1c0 | 0x1c2 | 0x1c4 => "ARM",
        0x200 => "IA-64 (Itanium)",
        0xebc => "EFI byte code",
        0x5032 => "RISC-V 32-bit",
        0x5064 => "RISC-V 64-bit",
        0x5128 => "RISC-V 128-bit",
        0x6232 => "LoongArch 32-bit",
        0x6264 => "LoongArch 64-bit",
        0x162 | 0x166 | 0x168 | 0x169 | 0x266 | 0x366 | 0x466 => "MIPS",
        0x1f0 | 0x1f1 => "PowerPC",
        0x184 => "Alpha",
        0x284 => "Alpha 64",
        0x1a2 | 0x1a3 | 0x1a6 | 0x1a8 => "SuperH",
        0x1d3 => "Matsushita AM33",
        0x9041 => "Mitsubishi M32R",
        _ => return None,
    })
}

fn kind<R: Read + Seek>(img: &Image<'_, R>, head: &Headers, managed: bool, imports: &[(String, usize)], ext: &str) -> &'static str {
    let dll = head.characteristics & 0x2000 != 0;
    match head.subsystem {
        10 => return "EFI application",
        11 => return "EFI boot service driver",
        12 => return "EFI runtime driver",
        13 => return "EFI ROM image",
        16 => return "Boot application",
        _ => {}
    }
    if head.subsystem == 1 {
        let kernel = head.dll_characteristics & 0x2000 != 0 || ext == "sys" || imports.iter().any(|(n, _)| ["ntoskrnl.exe", "hal.dll", "ndis.sys", "wdfldr.sys", "fltmgr.sys"].iter().any(|k| n.eq_ignore_ascii_case(k)));
        return match (kernel, dll) {
            (true, true) => "Kernel-mode DLL",
            (true, false) => "Driver",
            (false, true) => "Native DLL",
            (false, false) => "Native program",
        };
    }
    let has_code = head.code_size > 0 || head.entry != 0 || img.sections.iter().any(|s| s.flags & 0x2000_0020 != 0);
    if dll && !has_code {
        return "Resource-only DLL (no code)";
    }
    if managed {
        return if dll { ".NET assembly" } else { ".NET program" };
    }
    match (dll, ext) {
        (true, "ocx") => "ActiveX control",
        (true, "cpl") => "Control Panel item",
        (true, "ax") => "DirectShow filter",
        (true, _) => "DLL",
        (false, "scr") => "Screen saver",
        (false, _) => "Program",
    }
}

fn subsystem(value: u16) -> Option<&'static str> {
    Some(match value {
        1 => "Native",
        2 => "GUI",
        3 => "Console",
        5 => "OS/2 console",
        7 => "POSIX console",
        8 => "Native Windows 9x driver",
        9 => "Windows CE GUI",
        10 => "EFI application",
        11 => "EFI boot service driver",
        12 => "EFI runtime driver",
        13 => "EFI ROM",
        14 => "Xbox",
        16 => "Windows boot application",
        _ => return None,
    })
}

fn windows_name((major, minor): (u16, u16)) -> Option<String> {
    let name = match (major, minor) {
        (0, _) => return None,
        (3, 10) => "Windows NT 3.1",
        (3, 50) => "Windows NT 3.5",
        (3, 51) => "Windows NT 3.51",
        (4, 0) => "Windows 95 / NT 4.0",
        (4, 10) => "Windows 98",
        (4, 90) => "Windows Me",
        (5, 0) => "Windows 2000",
        (5, 1) => "Windows XP",
        (5, 2) => "Windows XP x64 / Server 2003",
        (6, 0) => "Windows Vista",
        (6, 1) => "Windows 7",
        (6, 2) => "Windows 8",
        (6, 3) => "Windows 8.1",
        (10, 0) => "Windows 10",
        _ => return Some(format!("Windows {major}.{minor}")),
    };
    Some(format!("{name} ({major}.{minor})"))
}

fn built<R: Read + Seek>(img: &mut Image<'_, R>, stamp: u32) -> Option<String> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(u64::MAX, |d| d.as_secs());
    if stamp < 631_152_000 || u64::from(stamp) > now.saturating_add(2 * 86_400) || stamp == 0x2a42_5e19 {
        return None;
    }
    if let Some(dir) = img.dir(DIR_DEBUG) {
        let count = (dir.size / 28).min(64) as usize;
        if let Some(table) = img.upto(dir.rva, count * 28) {
            if table.chunks_exact(28).any(|e| u32le(e, 12) == Some(16)) {
                return None;
            }
        }
    }
    Some(utc(i64::from(stamp)))
}

struct Clr {
    flags: u32,
    version: Option<String>,
}

impl Clr {
    fn describe(&self) -> String {
        let mut parts = vec![match &self.version {
            Some(v) => format!(".NET (CLR {v})"),
            None => ".NET".to_owned(),
        }];
        parts.push(if self.flags & 1 != 0 { "IL only" } else { "mixed mode" }.to_owned());
        if self.flags & 2 != 0 {
            parts.push(if self.flags & 0x0002_0000 != 0 { "32-bit preferred" } else { "32-bit required" }.to_owned());
        }
        if self.flags & 8 != 0 {
            parts.push("strong-name signed".to_owned());
        }
        parts.join(", ")
    }
}

fn clr<R: Read + Seek>(img: &mut Image<'_, R>) -> Option<Clr> {
    let dir = img.dir(DIR_CLR)?;
    let header = img.at(dir.rva, 24)?;
    if u32le(&header, 0)? < 24 {
        return None;
    }
    let flags = u32le(&header, 16)?;
    let meta = u32le(&header, 8)?;
    let version = img.upto(meta, 16 + 256).and_then(|root| {
        if !root.starts_with(b"BSJB") {
            return None;
        }
        let n = (u32le(&root, 12)? as usize).min(255);
        let raw = root.get(16..16 + n)?;
        let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
        let text = String::from_utf8_lossy(raw.get(..end)?).trim().to_owned();
        (!text.is_empty()).then_some(text)
    });
    Some(Clr { flags, version })
}

fn utc(secs: i64) -> String {
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (y, m, d) = civil(days);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02} UTC", rem / 3600, rem % 3600 / 60)
}

fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn u16le(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn u32le(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn u64le(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at.checked_add(8)?)?.try_into().ok()?))
}

fn utf16(b: &[u8]) -> String {
    let units: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
    String::from_utf16_lossy(&units)
}

#[cfg(test)]
#[path = "../../test/pe.rs"]
mod tests;
