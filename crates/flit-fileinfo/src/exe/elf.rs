use crate::{Field, Found, Section};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const MAX_HEADERS: usize = 4096;
const MAX_TABLE_BYTES: usize = 4 << 20;
const MAX_STRINGS: usize = 4 << 20;
const MAX_DYNAMIC: usize = 1 << 20;
const MAX_NOTES: usize = 1 << 16;
const MAX_MODINFO: usize = 1 << 16;
const MAX_NEEDED: usize = 1024;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const PT_NOTE: u32 = 4;
const SHT_SYMTAB: u32 = 2;
const SHT_DYNAMIC: u32 = 6;
const SHT_NOTE: u32 = 7;
const DF_1_PIE: u64 = 0x0800_0000;
const MAX_SIGNATURE: usize = 1 << 16;

pub(super) fn read(file: &mut File, path: &Path) -> Option<Found> {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    parse(file, &ext)
}

#[derive(Clone, Copy)]
struct Layout {
    wide: bool,
    big: bool,
}

impl Layout {
    fn bytes<const N: usize>(self, b: &[u8], at: usize) -> Option<[u8; N]> {
        let mut out: [u8; N] = b.get(at..at.checked_add(N)?)?.try_into().ok()?;
        if !self.big {
            out.reverse();
        }
        Some(out)
    }

    fn u16(self, b: &[u8], at: usize) -> Option<u16> {
        Some(u16::from_be_bytes(self.bytes(b, at)?))
    }

    fn u32(self, b: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_be_bytes(self.bytes(b, at)?))
    }

    fn u64(self, b: &[u8], at: usize) -> Option<u64> {
        Some(u64::from_be_bytes(self.bytes(b, at)?))
    }

    fn word(self, b: &[u8], at: usize) -> Option<u64> {
        if self.wide {
            self.u64(b, at)
        } else {
            self.u32(b, at).map(u64::from)
        }
    }
}

struct Segment {
    kind: u32,
    offset: u64,
    vaddr: u64,
    filesz: u64,
}

struct Part {
    name: u32,
    kind: u32,
    offset: u64,
    size: u64,
    link: u32,
}

#[derive(Default)]
struct Dynamic {
    needed: Vec<u64>,
    soname: Option<u64>,
    rpath: Option<u64>,
    runpath: Option<u64>,
    strtab: Option<u64>,
    strsz: Option<u64>,
    flags_1: u64,
    verneed: Option<u64>,
    verneednum: u64,
}

struct Elf<'r, R> {
    r: &'r mut R,
    len: u64,
    at: Layout,
    segments: Vec<Segment>,
    parts: Vec<Part>,
    names: Vec<u8>,
    extended_phnum: usize,
}

pub(super) fn parse(r: &mut (impl Read + Seek), ext: &str) -> Option<Found> {
    let len = r.seek(SeekFrom::End(0)).ok()?;
    let head = crate::read_at(r, 0, 64.min(len) as usize)?;
    if !head.starts_with(b"\x7fELF") {
        return None;
    }
    let wide = match head.get(4)? {
        1 => false,
        2 => true,
        _ => return None,
    };
    let big = match head.get(5)? {
        1 => false,
        2 => true,
        _ => return None,
    };
    let at = Layout { wide, big };
    if head.len() < if wide { 64 } else { 52 } {
        return None;
    }
    let kind = at.u16(&head, 16)?;
    let machine = at.u16(&head, 18)?;
    let (phoff, shoff, rest) = if wide { (at.u64(&head, 32)?, at.u64(&head, 40)?, 52) } else { (u64::from(at.u32(&head, 28)?), u64::from(at.u32(&head, 32)?), 40) };
    let phentsize = usize::from(at.u16(&head, rest + 2)?);
    let phnum = usize::from(at.u16(&head, rest + 4)?);
    let shentsize = usize::from(at.u16(&head, rest + 6)?);
    let shnum = usize::from(at.u16(&head, rest + 8)?);
    let shstrndx = usize::from(at.u16(&head, rest + 10)?);
    let mut elf = Elf { r, len, at, segments: Vec::new(), parts: Vec::new(), names: Vec::new(), extended_phnum: 0 };
    elf.load_parts(shoff, shentsize, shnum, shstrndx);
    elf.load_segments(phoff, phentsize, phnum);
    let mut found = Found::default();
    elf.describe(kind, machine, ext, &mut found);
    if kind == 1 {
        elf.module_signature(&mut found);
    }
    Some(found)
}

impl<R: Read + Seek> Elf<'_, R> {
    fn module_signature(&mut self, found: &mut Found) {
        const MAGIC: &[u8] = b"~Module signature appended~\n";
        let tail = (MAGIC.len() + 12) as u64;
        let Some(start) = self.len.checked_sub(tail) else { return };
        let Some(raw) = crate::read_at(self.r, start, tail as usize) else { return };
        let Some(info) = raw.strip_suffix(MAGIC) else { return };
        let (Some(&id_type), Some(&signer_len), Some(&key_id_len)) = (info.get(2), info.get(3), info.get(4)) else { return };
        let Some(sig_len) = info.get(8..12).and_then(|b| b.try_into().ok()).map(u32::from_be_bytes) else { return };
        let extra = usize::from(signer_len) + usize::from(key_id_len);
        let total = (sig_len as usize).saturating_add(extra);
        if total > MAX_SIGNATURE {
            found.field(Section::Signature, Field::Signature, "Linux module signature");
            return;
        }
        let Some(body) = start.checked_sub(total as u64).and_then(|at| crate::read_at(self.r, at, total)) else { return };
        match id_type {
            2 => match crate::cert::pkcs7::signed_data(body.get(extra..).unwrap_or_default()) {
                Some(data) => {
                    let digest = data.signers.first().and_then(|s| s.digest).or_else(|| data.digests.first().copied());
                    let label = match digest {
                        Some(d) => format!("Linux module signature (PKCS#7, {d})"),
                        None => "Linux module signature (PKCS#7)".to_owned(),
                    };
                    found.field(Section::Signature, Field::Signature, label);
                    for signer in data.signers.iter().take(4) {
                        crate::cert::signer_rows(&data, signer, found);
                    }
                }
                None => found.field(Section::Signature, Field::Signature, "Linux module signature (PKCS#7)"),
            },
            _ => {
                found.field(Section::Signature, Field::Signature, "Linux module signature");
                let signer = body.get(..usize::from(signer_len)).map(String::from_utf8_lossy).unwrap_or_default();
                found.field(Section::Signature, Field::Signer, signer);
                if let Some(key) = body.get(usize::from(signer_len)..extra) {
                    found.field(Section::Signature, Field::KeyId, crate::der::hex(key));
                }
            }
        }
    }

    fn table(&mut self, offset: u64, entsize: usize, count: usize, min: usize) -> Vec<Vec<u8>> {
        if offset == 0 || count == 0 || entsize < min {
            return Vec::new();
        }
        let count = count.min(MAX_HEADERS).min(MAX_TABLE_BYTES / entsize);
        let Some(raw) = self.bytes(offset, entsize * count) else { return Vec::new() };
        raw.chunks_exact(entsize).map(<[u8]>::to_vec).collect()
    }

    fn bytes(&mut self, offset: u64, max: usize) -> Option<Vec<u8>> {
        let room = self.len.checked_sub(offset)?;
        let n = (max as u64).min(room) as usize;
        if n == 0 {
            return None;
        }
        crate::read_at(self.r, offset, n)
    }

    fn load_segments(&mut self, phoff: u64, entsize: usize, mut count: usize) {
        if count == 0xffff {
            count = self.extended_phnum;
        }
        let at = self.at;
        let rows = self.table(phoff, entsize, count, if at.wide { 56 } else { 32 });
        self.segments = rows
            .iter()
            .filter_map(|p| {
                Some(if at.wide {
                    Segment { kind: at.u32(p, 0)?, offset: at.u64(p, 8)?, vaddr: at.u64(p, 16)?, filesz: at.u64(p, 32)? }
                } else {
                    Segment { kind: at.u32(p, 0)?, offset: u64::from(at.u32(p, 4)?), vaddr: u64::from(at.u32(p, 8)?), filesz: u64::from(at.u32(p, 16)?) }
                })
            })
            .collect();
    }

    fn load_parts(&mut self, shoff: u64, entsize: usize, count: usize, strndx: usize) {
        let at = self.at;
        let min = if at.wide { 64 } else { 40 };
        let mut rows = self.table(shoff, entsize, count.max(1), min);
        if count == 0 {
            let real = rows.first().and_then(|s| if at.wide { at.u64(s, 32) } else { at.u32(s, 20).map(u64::from) }).unwrap_or(0) as usize;
            rows = self.table(shoff, entsize, real, min);
        }
        let first_link = rows.first().and_then(|s| at.u32(s, if at.wide { 40 } else { 24 }));
        self.extended_phnum = rows.first().and_then(|s| at.u32(s, if at.wide { 44 } else { 28 })).unwrap_or(0) as usize;
        self.parts = rows
            .iter()
            .filter_map(|s| {
                Some(if at.wide {
                    Part { name: at.u32(s, 0)?, kind: at.u32(s, 4)?, offset: at.u64(s, 24)?, size: at.u64(s, 32)?, link: at.u32(s, 40)? }
                } else {
                    Part { name: at.u32(s, 0)?, kind: at.u32(s, 4)?, offset: u64::from(at.u32(s, 16)?), size: u64::from(at.u32(s, 20)?), link: at.u32(s, 24)? }
                })
            })
            .collect();
        let strndx = if strndx == 0xffff { first_link.unwrap_or(0) as usize } else { strndx };
        if let Some((offset, size)) = self.parts.get(strndx).filter(|p| strndx != 0 && p.kind == 3).map(|p| (p.offset, p.size)) {
            self.names = self.bytes(offset, (size as usize).min(MAX_STRINGS)).unwrap_or_default();
        }
    }

    fn part(&self, name: &str) -> Option<&Part> {
        self.parts.iter().find(|p| cstr(&self.names, p.name as usize).is_some_and(|n| n == name))
    }

    fn file_offset(&self, vaddr: u64) -> Option<u64> {
        self.segments.iter().filter(|s| s.kind == PT_LOAD).find_map(|s| {
            let delta = vaddr.checked_sub(s.vaddr)?;
            (delta < s.filesz).then(|| s.offset.checked_add(delta)).flatten()
        })
    }

    fn describe(&mut self, kind: u16, machine: u16, ext: &str, found: &mut Found) {
        let modinfo = self.modinfo();
        if !modinfo.is_empty() {
            module_rows(&modinfo, found);
        }
        found.field(Section::Program, Field::Architecture, architecture(machine, self.at.wide));
        found.field(Section::Program, Field::Endianness, if self.at.big { crate::BIG_ENDIAN } else { crate::LITTLE_ENDIAN });
        let interpreter = self.interpreter();
        let dynamic = self.dynamic();
        let has_dynamic = dynamic.is_some();
        let dynamic = dynamic.unwrap_or_default();
        let strings = self.dynamic_strings(&dynamic);
        let soname = dynamic.soname.and_then(|o| cstr(&strings, o as usize));
        let pie = kind == 3 && (dynamic.flags_1 & DF_1_PIE != 0 || (interpreter.is_some() && soname.is_none()));
        let binary = match kind {
            1 if !modinfo.is_empty() || ext == "ko" => "Kernel module",
            1 => "Relocatable object",
            2 => "Executable",
            3 if pie => "Position-independent executable",
            3 => "Shared library",
            4 => "Core dump",
            _ => "Unknown",
        };
        found.field(Section::Program, Field::BinaryKind, binary);
        if matches!(kind, 2 | 3) {
            let linking = match (has_dynamic, pie && interpreter.is_none()) {
                (false, _) => crate::STATIC,
                (true, true) => "Static PIE",
                (true, false) => crate::DYNAMIC,
            };
            found.field(Section::Program, Field::Linking, linking);
        }
        if let Some(interpreter) = interpreter {
            found.field(Section::Program, Field::Interpreter, interpreter);
        }
        if let Some(soname) = soname {
            found.field(Section::Program, Field::SoName, soname);
        }
        if let Some(path) = dynamic.runpath.or(dynamic.rpath).and_then(|o| cstr(&strings, o as usize)) {
            found.field(Section::Program, Field::RunPath, path);
        }
        let (build_id, minimum) = self.notes();
        if let Some(minimum) = minimum {
            found.field(Section::Program, Field::MinimumOs, minimum);
        }
        if let Some(id) = build_id {
            found.field(Section::Program, Field::BuildId, id);
        }
        if kind != 4 {
            let symbols = self.parts.iter().any(|p| p.kind == SHT_SYMTAB);
            let stripped = match (symbols, self.part(".debug_info").is_some()) {
                (false, _) => crate::REMOVED,
                (true, true) => crate::WITH_DEBUG_INFO,
                (true, false) => crate::PRESENT,
            };
            found.field(Section::Program, Field::Stripped, stripped);
        }
        let versions = self.versions(&dynamic, &strings);
        for offset in dynamic.needed.iter().take(MAX_NEEDED) {
            if let Some(name) = cstr(&strings, *offset as usize) {
                let value = versions.iter().find(|(file, _)| *file == name).map(|(_, v)| v.join(", ")).unwrap_or_default();
                found.text(Section::Dependencies, name, value);
            }
        }
        if let Some(depends) = modinfo.iter().find(|(k, _)| k == "depends") {
            for name in depends.1.split(',').map(str::trim).filter(|n| !n.is_empty()).take(MAX_NEEDED) {
                found.text(Section::Dependencies, name, "");
            }
        }
    }

    fn interpreter(&mut self) -> Option<String> {
        let (offset, size) = self.segments.iter().find(|s| s.kind == PT_INTERP).map(|s| (s.offset, s.filesz))?;
        let raw = self.bytes(offset, (size as usize).min(4096))?;
        cstr(&raw, 0)
    }

    fn dynamic(&mut self) -> Option<Dynamic> {
        let (offset, size) = self.segments.iter().find(|s| s.kind == PT_DYNAMIC).map(|s| (s.offset, s.filesz)).or_else(|| self.parts.iter().find(|p| p.kind == SHT_DYNAMIC).map(|p| (p.offset, p.size)))?;
        let raw = self.bytes(offset, (size as usize).min(MAX_DYNAMIC))?;
        let at = self.at;
        let step = if at.wide { 16 } else { 8 };
        let mut d = Dynamic::default();
        for entry in raw.chunks_exact(step) {
            let (Some(tag), Some(value)) = (at.word(entry, 0), at.word(entry, step / 2)) else { break };
            match tag {
                0 => break,
                1 => d.needed.push(value),
                5 => d.strtab = Some(value),
                10 => d.strsz = Some(value),
                14 => d.soname = Some(value),
                15 => d.rpath = Some(value),
                29 => d.runpath = Some(value),
                0x6fff_fffb => d.flags_1 = value,
                0x6fff_fffe => d.verneed = Some(value),
                0x6fff_ffff => d.verneednum = value,
                _ => {}
            }
        }
        Some(d)
    }

    fn dynamic_strings(&mut self, d: &Dynamic) -> Vec<u8> {
        let from_segments = d.strtab.and_then(|addr| self.file_offset(addr));
        let from_sections = self.parts.iter().find(|p| p.kind == SHT_DYNAMIC).and_then(|p| self.parts.get(p.link as usize)).map(|p| (p.offset, p.size));
        let (offset, size) = match (from_segments, from_sections) {
            (Some(offset), _) => (offset, d.strsz.unwrap_or(MAX_STRINGS as u64)),
            (None, Some(found)) => found,
            (None, None) => return Vec::new(),
        };
        self.bytes(offset, (size as usize).min(MAX_STRINGS)).unwrap_or_default()
    }

    fn versions(&mut self, d: &Dynamic, strings: &[u8]) -> Vec<(String, Vec<String>)> {
        let Some(offset) = d.verneed.and_then(|addr| self.file_offset(addr)) else { return Vec::new() };
        let Some(raw) = self.bytes(offset, 1 << 18) else { return Vec::new() };
        let at = self.at;
        let mut out = Vec::new();
        let mut entry = 0usize;
        for _ in 0..d.verneednum.min(256) {
            let (Some(count), Some(file), Some(aux), Some(next)) = (at.u16(&raw, entry + 2), at.u32(&raw, entry + 4), at.u32(&raw, entry + 8), at.u32(&raw, entry + 12)) else { break };
            let mut best: Vec<(String, Vec<u32>, String)> = Vec::new();
            let mut item = entry.saturating_add(aux as usize);
            for _ in 0..count.min(256) {
                let (Some(name), Some(step)) = (at.u32(&raw, item + 8), at.u32(&raw, item + 12)) else { break };
                if let Some(version) = cstr(strings, name as usize) {
                    keep_newest(&mut best, version);
                }
                if step == 0 {
                    break;
                }
                item = item.saturating_add(step as usize);
            }
            if let Some(file) = cstr(strings, file as usize) {
                out.push((file, best.into_iter().map(|(_, _, v)| v).collect()));
            }
            if next == 0 {
                break;
            }
            entry = entry.saturating_add(next as usize);
        }
        out
    }

    fn notes(&mut self) -> (Option<String>, Option<String>) {
        let mut spans: Vec<(u64, u64)> = self.segments.iter().filter(|s| s.kind == PT_NOTE).map(|s| (s.offset, s.filesz)).collect();
        if spans.is_empty() {
            spans = self.parts.iter().filter(|p| p.kind == SHT_NOTE).map(|p| (p.offset, p.size)).collect();
        }
        let (mut build_id, mut minimum) = (None, None);
        for (offset, size) in spans.into_iter().take(32) {
            let Some(raw) = self.bytes(offset, (size as usize).min(MAX_NOTES)) else { continue };
            let mut at = 0usize;
            for _ in 0..256 {
                let (Some(namesz), Some(descsz), Some(kind)) = (self.at.u32(&raw, at), self.at.u32(&raw, at + 4), self.at.u32(&raw, at + 8)) else { break };
                let name_at = at + 12;
                let desc_at = name_at.saturating_add((namesz as usize).saturating_add(3) & !3);
                let next = desc_at.saturating_add((descsz as usize).saturating_add(3) & !3);
                let (Some(name), Some(desc)) = (raw.get(name_at..name_at.saturating_add(namesz as usize)), raw.get(desc_at..desc_at.saturating_add(descsz as usize))) else { break };
                let name = name.strip_suffix(b"\0").unwrap_or(name);
                match (name, kind) {
                    (b"GNU", 3) if build_id.is_none() && !desc.is_empty() => build_id = Some(desc.iter().map(|b| format!("{b:02x}")).collect()),
                    (b"GNU", 1) if minimum.is_none() => minimum = self.abi_tag(desc),
                    (b"FreeBSD", 1) if minimum.is_none() => minimum = self.at.u32(desc, 0).map(|v| format!("FreeBSD {}.{}", v / 100_000, v / 1000 % 100)),
                    (b"Android", 1) if minimum.is_none() => minimum = self.at.u32(desc, 0).map(|v| format!("Android API {v}")),
                    _ => {}
                }
                if next <= at || next >= raw.len() {
                    break;
                }
                at = next;
            }
        }
        (build_id, minimum)
    }

    fn abi_tag(&self, desc: &[u8]) -> Option<String> {
        let os = match self.at.u32(desc, 0)? {
            0 => "Linux",
            1 => "GNU Hurd",
            2 => "Solaris",
            3 => "FreeBSD",
            _ => return None,
        };
        Some(format!("{os} {}.{}.{}", self.at.u32(desc, 4)?, self.at.u32(desc, 8)?, self.at.u32(desc, 12)?))
    }

    fn modinfo(&mut self) -> Vec<(String, String)> {
        let Some((offset, size)) = self.part(".modinfo").map(|p| (p.offset, p.size)) else { return Vec::new() };
        let Some(raw) = self.bytes(offset, (size as usize).min(MAX_MODINFO)) else { return Vec::new() };
        raw.split(|&b| b == 0)
            .filter_map(|entry| {
                let text = String::from_utf8_lossy(entry);
                let (key, value) = text.split_once('=')?;
                Some((key.trim().to_owned(), value.trim().to_owned()))
            })
            .take(256)
            .collect()
    }
}

fn module_rows(info: &[(String, String)], found: &mut Found) {
    let all = |key: &str| info.iter().filter(|(k, v)| k == key && !v.is_empty()).map(|(_, v)| v.as_str()).collect::<Vec<_>>().join(", ");
    for (key, field) in [("description", Field::FileDescription), ("version", Field::FileVersion), ("author", Field::Authors), ("license", Field::Rights), ("name", Field::InternalName)] {
        found.field(Section::Program, field, all(key));
    }
    if let Some(kernel) = info.iter().find(|(k, _)| k == "vermagic").and_then(|(_, v)| v.split_whitespace().next()) {
        found.field(Section::Program, Field::Runtime, format!("Linux kernel {kernel}"));
    }
}

fn keep_newest(best: &mut Vec<(String, Vec<u32>, String)>, version: String) {
    let Some(split) = version.rfind('_') else { return };
    let (prefix, number) = (version.get(..split).unwrap_or_default().to_owned(), version.get(split + 1..).unwrap_or_default());
    if !number.starts_with(|c: char| c.is_ascii_digit()) {
        return;
    }
    let parts: Vec<u32> = number.split('.').map(|p| p.parse().unwrap_or(0)).collect();
    match best.iter().position(|(p, ..)| *p == prefix) {
        Some(at) => {
            if let Some(slot) = best.get_mut(at).filter(|slot| slot.1 < parts) {
                *slot = (prefix, parts, version);
            }
        }
        None if best.len() < 16 => best.push((prefix, parts, version)),
        None => {}
    }
}

fn cstr(table: &[u8], at: usize) -> Option<String> {
    let rest = table.get(at..)?;
    let end = rest.iter().position(|&b| b == 0)?;
    let text = String::from_utf8_lossy(rest.get(..end)?).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn architecture(machine: u16, wide: bool) -> String {
    let name = match (machine, wide) {
        (3, _) => "x86",
        (62, false) => "x86-64 (x32 ABI)",
        (62, true) => "x86-64",
        (40, _) => "ARM",
        (183, _) => "ARM64 (AArch64)",
        (243, false) => "RISC-V 32-bit",
        (243, true) => "RISC-V 64-bit",
        (258, _) => "LoongArch",
        (8, false) => "MIPS",
        (8, true) => "MIPS64",
        (10, _) => "MIPS (RS3000 little-endian)",
        (20, _) => "PowerPC",
        (21, _) => "PowerPC 64-bit",
        (22, false) => "IBM S/390",
        (22, true) => "IBM z/Architecture (s390x)",
        (2, _) => "SPARC",
        (18, _) => "SPARC32+",
        (43, _) => "SPARC V9 (64-bit)",
        (50, _) => "IA-64 (Itanium)",
        (4, _) => "Motorola 68000",
        (42, _) => "SuperH",
        (15, _) => "PA-RISC",
        (0x9026, _) => "Alpha",
        (41, _) => "Alpha",
        (83, _) => "AVR",
        (93, _) => "ARC",
        (94, _) => "Xtensa",
        (105, _) => "MSP430",
        (106, _) => "Blackfin",
        (164, _) => "Hexagon",
        (189, _) => "MicroBlaze",
        (190, _) => "NVIDIA CUDA",
        (224, _) => "AMD GPU",
        (247, _) => "eBPF",
        (92, _) => "OpenRISC",
        (0, _) => "None",
        _ => return format!("Unknown ({machine})"),
    };
    name.to_owned()
}

#[cfg(test)]
#[path = "../../test/elf.rs"]
mod tests;
