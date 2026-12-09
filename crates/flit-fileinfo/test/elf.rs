use super::*;
use crate::Label;
use std::io::Cursor;

#[derive(Clone, Copy)]
struct Spec {
    wide: bool,
    big: bool,
    kind: u16,
    machine: u16,
    interp: bool,
    dynamic: bool,
    soname: bool,
    symtab: bool,
    modinfo: bool,
}

struct Out {
    buf: Vec<u8>,
    wide: bool,
    big: bool,
}

impl Out {
    fn n16(&self, v: u16) -> Vec<u8> {
        if self.big {
            v.to_be_bytes().to_vec()
        } else {
            v.to_le_bytes().to_vec()
        }
    }

    fn n32(&self, v: u32) -> Vec<u8> {
        if self.big {
            v.to_be_bytes().to_vec()
        } else {
            v.to_le_bytes().to_vec()
        }
    }

    fn word(&self, v: u64) -> Vec<u8> {
        match (self.wide, self.big) {
            (true, true) => v.to_be_bytes().to_vec(),
            (true, false) => v.to_le_bytes().to_vec(),
            (false, _) => self.n32(v as u32),
        }
    }

    fn put(&mut self, bytes: &[u8]) -> u64 {
        while !self.buf.len().is_multiple_of(8) {
            self.buf.push(0);
        }
        let at = self.buf.len() as u64;
        self.buf.extend_from_slice(bytes);
        at
    }

    fn set(&mut self, at: usize, bytes: &[u8]) {
        self.buf[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn note(&self, name: &[u8], kind: u32, desc: &[u8]) -> Vec<u8> {
        let mut n = self.n32(name.len() as u32);
        n.extend(self.n32(desc.len() as u32));
        n.extend(self.n32(kind));
        n.extend(name);
        while !n.len().is_multiple_of(4) {
            n.push(0);
        }
        n.extend(desc);
        while !n.len().is_multiple_of(4) {
            n.push(0);
        }
        n
    }
}

const DYNSTR: &[u8] = b"\0libc.so.6\0libm.so.6\0libfoo.so.1\0$ORIGIN/../lib\0GLIBC_2.2.5\0GLIBC_2.34\0GLIBC_2.17\0GLIBC_PRIVATE\0";
const SHSTRTAB: &[u8] = b"\0.shstrtab\0.symtab\0.modinfo\0.debug_info\0.note.gnu.build-id\0";
const MODINFO: &[u8] = b"description=Test driver\0author=Ann\0author=Bob\0license=GPL\0version=1.2\0depends=usbcore,hid\0vermagic=6.5.0-14-generic SMP mod_unload \0name=testmod\0";

fn at(table: &[u8], s: &str) -> u64 {
    let needle = [s.as_bytes(), b"\0"].concat();
    table.windows(needle.len()).position(|w| w == needle).unwrap() as u64
}

fn build(spec: Spec) -> Vec<u8> {
    let header = if spec.wide { 64 } else { 52 };
    let mut o = Out { buf: vec![0; header], wide: spec.wide, big: spec.big };
    let dynstr = o.put(DYNSTR);
    let interp = o.put(b"/lib64/ld-linux-x86-64.so.2\0");
    let mut verneed = o.n16(1);
    verneed.extend(o.n16(4));
    verneed.extend(o.n32(at(DYNSTR, "libc.so.6") as u32));
    verneed.extend(o.n32(16));
    verneed.extend(o.n32(0));
    for (i, name) in ["GLIBC_2.2.5", "GLIBC_2.34", "GLIBC_2.17", "GLIBC_PRIVATE"].iter().enumerate() {
        verneed.extend(o.n32(0x1234));
        verneed.extend(o.n16(0));
        verneed.extend(o.n16(2 + i as u16));
        verneed.extend(o.n32(at(DYNSTR, name) as u32));
        verneed.extend(o.n32(if i == 3 { 0 } else { 16 }));
    }
    let verneed = o.put(&verneed);
    let mut notes = o.note(b"GNU\0", 1, &[o.n32(0), o.n32(3), o.n32(2), o.n32(0)].concat());
    notes.extend(o.note(b"GNU\0", 3, &[0xde, 0xad, 0xbe, 0xef]));
    let notes_at = o.put(&notes);
    let mut entries: Vec<(u64, u64)> = vec![(1, at(DYNSTR, "libc.so.6")), (1, at(DYNSTR, "libm.so.6")), (29, at(DYNSTR, "$ORIGIN/../lib"))];
    if spec.soname {
        entries.push((14, at(DYNSTR, "libfoo.so.1")));
    }
    entries.extend([(5, dynstr), (10, DYNSTR.len() as u64), (0x6fff_fffe, verneed), (0x6fff_ffff, 1), (0, 0)]);
    let dynamic_bytes: Vec<u8> = entries.iter().flat_map(|&(t, v)| [o.word(t), o.word(v)].concat()).collect();
    let dynamic = o.put(&dynamic_bytes);
    let shstrtab = o.put(SHSTRTAB);
    let modinfo = o.put(MODINFO);
    let symtab = o.put(&[0u8; 48]);
    let mut segments: Vec<(u32, u64, u64)> = Vec::new();
    if spec.kind != 1 {
        segments.push((1, 0, 0x10_0000));
        if spec.interp {
            segments.push((3, interp, 28));
        }
        if spec.dynamic {
            segments.push((2, dynamic, dynamic_bytes.len() as u64));
        }
        segments.push((4, notes_at, notes.len() as u64));
    }
    let mut phdrs = Vec::new();
    for &(kind, offset, size) in &segments {
        if spec.wide {
            phdrs.extend(o.n32(kind));
            phdrs.extend(o.n32(4));
            phdrs.extend([o.word(offset), o.word(offset), o.word(offset), o.word(size), o.word(size), o.word(8)].concat());
        } else {
            phdrs.extend([o.n32(kind), o.word(offset), o.word(offset), o.word(offset), o.word(size), o.word(size), o.n32(4), o.n32(8)].concat());
        }
    }
    let phoff = if phdrs.is_empty() { 0 } else { o.put(&phdrs) };
    let mut sections: Vec<(u32, u32, u64, u64)> = vec![(0, 0, 0, 0), (at(SHSTRTAB, ".shstrtab") as u32, 3, shstrtab, SHSTRTAB.len() as u64)];
    if spec.symtab {
        sections.push((at(SHSTRTAB, ".symtab") as u32, 2, symtab, 48));
        sections.push((at(SHSTRTAB, ".debug_info") as u32, 1, symtab, 8));
    }
    if spec.modinfo {
        sections.push((at(SHSTRTAB, ".modinfo") as u32, 1, modinfo, MODINFO.len() as u64));
    }
    if spec.kind == 1 {
        sections.push((at(SHSTRTAB, ".note.gnu.build-id") as u32, 7, notes_at, notes.len() as u64));
    }
    let mut shdrs = Vec::new();
    for &(name, kind, offset, size) in &sections {
        let parts = if spec.wide {
            [o.n32(name), o.n32(kind), o.word(0), o.word(0), o.word(offset), o.word(size), o.n32(0), o.n32(0), o.word(1), o.word(0)].concat()
        } else {
            [o.n32(name), o.n32(kind), o.n32(0), o.n32(0), o.n32(offset as u32), o.n32(size as u32), o.n32(0), o.n32(0), o.n32(1), o.n32(0)].concat()
        };
        shdrs.extend(parts);
    }
    let shoff = o.put(&shdrs);
    o.set(0, b"\x7fELF");
    o.set(4, &[if spec.wide { 2 } else { 1 }, if spec.big { 2 } else { 1 }, 1]);
    let fields = [o.n16(spec.kind), o.n16(spec.machine), o.n32(1), o.word(0x1000), o.word(phoff), o.word(shoff), o.n32(0)].concat();
    o.set(16, &fields);
    let rest = 16 + fields.len();
    let (phent, shent) = if spec.wide { (56, 64) } else { (32, 40) };
    let tail = [o.n16(header as u16), o.n16(phent), o.n16(segments.len() as u16), o.n16(shent), o.n16(sections.len() as u16), o.n16(1)].concat();
    o.set(rest, &tail);
    o.buf
}

fn pie() -> Spec {
    Spec { wide: true, big: false, kind: 3, machine: 62, interp: true, dynamic: true, soname: false, symtab: false, modinfo: false }
}

fn run(bytes: &[u8], ext: &str) -> Option<Found> {
    parse(&mut Cursor::new(bytes.to_vec()), ext)
}

fn value(found: &Found, field: Field) -> Option<String> {
    let label = Label::Field(field);
    found.groups.iter().flat_map(|g| g.rows.iter()).find(|(l, _)| *l == label).map(|(_, v)| v.clone())
}

fn deps(found: &Found) -> Vec<(String, String)> {
    found
        .groups
        .iter()
        .filter(|g| g.section == Section::Dependencies)
        .flat_map(|g| g.rows.iter())
        .filter_map(|(l, v)| match l {
            Label::Text(t) => Some((t.clone(), v.clone())),
            Label::Field(_) => None,
        })
        .collect()
}

#[test]
fn position_independent_executable_is_described() {
    let found = run(&build(pie()), "").unwrap();
    assert_eq!(value(&found, Field::Architecture).as_deref(), Some("x86-64"));
    assert_eq!(value(&found, Field::Endianness).as_deref(), Some(crate::LITTLE_ENDIAN));
    assert_eq!(value(&found, Field::BinaryKind).as_deref(), Some("Position-independent executable"));
    assert_eq!(value(&found, Field::Linking).as_deref(), Some(crate::DYNAMIC));
    assert_eq!(value(&found, Field::Interpreter).as_deref(), Some("/lib64/ld-linux-x86-64.so.2"));
    assert_eq!(value(&found, Field::RunPath).as_deref(), Some("$ORIGIN/../lib"));
    assert_eq!(value(&found, Field::BuildId).as_deref(), Some("deadbeef"));
    assert_eq!(value(&found, Field::MinimumOs).as_deref(), Some("Linux 3.2.0"));
    assert_eq!(value(&found, Field::Stripped).as_deref(), Some(crate::REMOVED));
    assert_eq!(value(&found, Field::SoName), None);
    assert_eq!(deps(&found), [("libc.so.6".to_owned(), "GLIBC_2.34".to_owned()), ("libm.so.6".to_owned(), String::new())]);
    assert!(found.cover.is_none());
}

#[test]
fn shared_library_has_soname_and_symbols() {
    let found = run(&build(Spec { soname: true, symtab: true, ..pie() }), "so").unwrap();
    assert_eq!(value(&found, Field::BinaryKind).as_deref(), Some("Shared library"));
    assert_eq!(value(&found, Field::SoName).as_deref(), Some("libfoo.so.1"));
    assert_eq!(value(&found, Field::Stripped).as_deref(), Some(crate::WITH_DEBUG_INFO));
}

#[test]
fn big_endian_static_executable() {
    let spec = Spec { wide: false, big: true, kind: 2, machine: 8, interp: false, dynamic: false, ..pie() };
    let found = run(&build(spec), "").unwrap();
    assert_eq!(value(&found, Field::Architecture).as_deref(), Some("MIPS"));
    assert_eq!(value(&found, Field::Endianness).as_deref(), Some(crate::BIG_ENDIAN));
    assert_eq!(value(&found, Field::BinaryKind).as_deref(), Some("Executable"));
    assert_eq!(value(&found, Field::Linking).as_deref(), Some(crate::STATIC));
    assert_eq!(value(&found, Field::BuildId).as_deref(), Some("deadbeef"));
    assert!(deps(&found).is_empty());
}

#[test]
fn kernel_module_reads_modinfo() {
    let spec = Spec { kind: 1, interp: false, dynamic: false, modinfo: true, symtab: true, ..pie() };
    let found = run(&build(spec), "ko").unwrap();
    assert_eq!(value(&found, Field::BinaryKind).as_deref(), Some("Kernel module"));
    assert_eq!(value(&found, Field::FileDescription).as_deref(), Some("Test driver"));
    assert_eq!(value(&found, Field::FileVersion).as_deref(), Some("1.2"));
    assert_eq!(value(&found, Field::Authors).as_deref(), Some("Ann, Bob"));
    assert_eq!(value(&found, Field::Rights).as_deref(), Some("GPL"));
    assert_eq!(value(&found, Field::InternalName).as_deref(), Some("testmod"));
    assert_eq!(value(&found, Field::Runtime).as_deref(), Some("Linux kernel 6.5.0-14-generic"));
    assert_eq!(value(&found, Field::BuildId).as_deref(), Some("deadbeef"));
    assert_eq!(value(&found, Field::Linking), None);
    assert_eq!(deps(&found), [("usbcore".to_owned(), String::new()), ("hid".to_owned(), String::new())]);
    let object = run(&build(Spec { modinfo: false, ..spec }), "o").unwrap();
    assert_eq!(value(&object, Field::BinaryKind).as_deref(), Some("Relocatable object"));
}

#[test]
fn foreign_or_broken_headers_are_rejected() {
    assert!(run(b"\x7fELF", "").is_none());
    let mut bad = build(pie());
    bad[4] = 9;
    assert!(run(&bad, "").is_none());
    assert!(run(b"MZ\0\0", "").is_none());
}

#[test]
fn truncated_and_corrupted_files_never_panic() {
    for spec in [pie(), Spec { wide: false, big: true, ..pie() }, Spec { kind: 1, modinfo: true, ..pie() }] {
        let image = build(spec);
        for cut in 0..image.len() {
            let _ = run(&image[..cut], "");
        }
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        for _ in 0..1500 {
            let mut bytes = image.clone();
            for _ in 0..6 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let at = 4 + (seed as usize) % (bytes.len() - 4);
                bytes[at] = (seed >> 40) as u8;
            }
            let _ = run(&bytes, "");
        }
    }
}

fn sign_module(mut module: Vec<u8>, signature: &[u8]) -> Vec<u8> {
    module.extend(signature);
    module.extend([0, 0, 2, 0, 0, 0, 0, 0]);
    module.extend((signature.len() as u32).to_be_bytes());
    module.extend(b"~Module signature appended~\n");
    module
}

fn module_spec() -> Spec {
    Spec { kind: 1, interp: false, dynamic: false, modinfo: true, ..pie() }
}

fn kernel_signature() -> Vec<u8> {
    use crate::cert::tests::{issuer_serial, name, signed, signer, SHA512};
    let issuer = name("Build time autogenerated kernel key", "Distro");
    signed(None, SHA512, &[], &[signer(&issuer_serial(&issuer, &[0x21, 0xaa]), SHA512, None)])
}

#[test]
fn module_signatures_are_described() {
    let unsigned = build(module_spec());
    let found = run(&sign_module(unsigned.clone(), &kernel_signature()), "ko").unwrap();
    let sig = |f| found.groups.iter().filter(|g| g.section == Section::Signature).flat_map(|g| g.rows.iter()).find(|(l, _)| *l == Label::Field(f)).map(|(_, v)| v.clone());
    assert_eq!(sig(Field::Signature).as_deref(), Some("Linux module signature (PKCS#7, SHA-512)"));
    assert_eq!(sig(Field::Signer).as_deref(), Some("Build time autogenerated kernel key"));
    assert_eq!(sig(Field::SerialNumber).as_deref(), Some("21aa"));
    assert_eq!(value(&found, Field::BinaryKind).as_deref(), Some("Kernel module"));
    let plain = run(&unsigned, "ko").unwrap();
    assert!(plain.groups.iter().all(|g| g.section != Section::Signature));
    let mut lying = sign_module(unsigned.clone(), &kernel_signature());
    let at = lying.len() - 32;
    lying[at..at + 4].copy_from_slice(&u32::MAX.to_be_bytes());
    let found = run(&lying, "ko").unwrap();
    assert_eq!(value(&found, Field::Signature).as_deref(), Some("Linux module signature"));
    let signed = sign_module(unsigned, &kernel_signature());
    let mut seed = 0x0bad_cafe_dead_beefu64;
    for _ in 0..2000 {
        let mut bytes = signed.clone();
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let span = 400.min(bytes.len());
        let at = bytes.len() - 1 - (seed as usize) % span;
        bytes[at] = (seed >> 40) as u8;
        let _ = run(&bytes, "ko");
    }
}

#[test]
fn xz_compressed_modules_are_unpacked() {
    use std::io::Write;
    let module = sign_module(build(module_spec()), &kernel_signature());
    let mut writer = lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(1)).unwrap();
    writer.write_all(&module).unwrap();
    let packed = writer.finish().unwrap();
    let found = super::super::xz_module(&mut Cursor::new(packed.clone())).unwrap();
    assert_eq!(value(&found, Field::Compression).as_deref(), Some("XZ"));
    assert_eq!(value(&found, Field::FileDescription).as_deref(), Some("Test driver"));
    assert_eq!(value(&found, Field::Signature).as_deref(), Some("Linux module signature (PKCS#7, SHA-512)"));
    assert!(super::super::xz_module(&mut Cursor::new(b"\xfd7zXZ\0garbage".to_vec())).is_none());
    for cut in (0..packed.len()).step_by(5) {
        let _ = super::super::xz_module(&mut Cursor::new(packed[..cut].to_vec()));
    }
    let mut seed = 0x5eed_5eed_5eed_5eedu64;
    for _ in 0..300 {
        let mut bytes = packed.clone();
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let at = (seed as usize) % bytes.len();
        bytes[at] ^= (seed >> 40) as u8 | 1;
        let _ = super::super::xz_module(&mut Cursor::new(bytes));
    }
}

#[test]
fn zstd_compressed_modules_are_unpacked() {
    let module = sign_module(build(module_spec()), &kernel_signature());
    let frame = ruzstd::encoding::compress_to_vec(module.as_slice(), ruzstd::encoding::CompressionLevel::Fastest);
    let mut packed = vec![0x50, 0x2a, 0x4d, 0x18, 3, 0, 0, 0, 1, 2, 3];
    packed.extend_from_slice(&frame);
    let found = super::super::zst_module(&mut Cursor::new(packed.clone())).unwrap();
    assert_eq!(value(&found, Field::Compression).as_deref(), Some("Zstandard"));
    assert_eq!(value(&found, Field::FileDescription).as_deref(), Some("Test driver"));
    assert_eq!(value(&found, Field::Signature).as_deref(), Some("Linux module signature (PKCS#7, SHA-512)"));
    assert!(super::super::zst_module(&mut Cursor::new(b"\x28\xb5\x2f\xfdgarbage".to_vec())).is_none());
    assert!(super::super::compressed_module(b"loop.KO.ZST") && !super::super::compressed_module(b"data.zst"));
    for cut in (0..packed.len()).step_by(5) {
        let _ = super::super::zst_module(&mut Cursor::new(packed[..cut].to_vec()));
    }
    let mut seed = 0x2e57_2e57_2e57_2e57u64;
    for _ in 0..300 {
        let mut bytes = packed.clone();
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let at = (seed as usize) % bytes.len();
        bytes[at] ^= (seed >> 40) as u8 | 1;
        let _ = super::super::zst_module(&mut Cursor::new(bytes));
    }
}
