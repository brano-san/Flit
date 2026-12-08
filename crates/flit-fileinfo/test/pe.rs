use super::*;
use crate::{Cover, Label};
use std::io::Cursor;

const BASE: u32 = 0x1000;
const RAW: usize = 0x200;

enum Key {
    Id(u16),
    Name(&'static str),
}

fn w16(buf: &mut [u8], at: usize, v: u16) {
    buf[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

fn w32(buf: &mut [u8], at: usize, v: u32) {
    buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn w64(buf: &mut [u8], at: usize, v: u64) {
    buf[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn pad4(b: &mut Vec<u8>) {
    while !b.len().is_multiple_of(4) {
        b.push(0);
    }
}

struct Body {
    data: Vec<u8>,
}

impl Body {
    fn put(&mut self, bytes: &[u8]) -> u32 {
        pad4(&mut self.data);
        let rva = BASE + self.data.len() as u32;
        self.data.extend_from_slice(bytes);
        rva
    }

    fn next_rva(&mut self) -> u32 {
        pad4(&mut self.data);
        BASE + self.data.len() as u32
    }
}

type Entries = Vec<(Key, Vec<u8>)>;

fn resources(base: u32, types: &[(Key, Entries)]) -> Vec<u8> {
    let dir = |n: usize| 16 + 8 * n;
    let mut off = dir(types.len());
    let mut type_dirs = Vec::new();
    for (_, names) in types {
        type_dirs.push(off);
        off += dir(names.len());
    }
    let mut lang_dirs = Vec::new();
    for (_, names) in types {
        let mut row = Vec::new();
        for _ in names {
            row.push(off);
            off += dir(1);
        }
        lang_dirs.push(row);
    }
    let mut records = Vec::new();
    for (_, names) in types {
        let mut row = Vec::new();
        for _ in names {
            row.push(off);
            off += 16;
        }
        records.push(row);
    }
    let mut strings = Vec::new();
    let mut alloc_name = |key: &Key, off: &mut usize| match key {
        Key::Id(id) => u32::from(*id),
        Key::Name(text) => {
            let at = *off;
            strings.push((at, text.to_string()));
            *off += 2 + 2 * text.encode_utf16().count();
            0x8000_0000 | at as u32
        }
    };
    let mut type_names = Vec::new();
    let mut name_names = Vec::new();
    for (key, names) in types {
        type_names.push(alloc_name(key, &mut off));
        let mut row = Vec::new();
        for (key, _) in names {
            row.push(alloc_name(key, &mut off));
        }
        name_names.push(row);
    }
    let mut blobs = Vec::new();
    for (_, names) in types {
        let mut row = Vec::new();
        for (_, data) in names {
            off = (off + 3) & !3;
            row.push(off);
            off += data.len();
        }
        blobs.push(row);
    }
    let mut buf = vec![0u8; off];
    let header = |buf: &mut [u8], at: usize, keys: &[u32]| {
        let named = keys.iter().filter(|k| *k & 0x8000_0000 != 0).count() as u16;
        w16(buf, at + 12, named);
        w16(buf, at + 14, keys.len() as u16 - named);
    };
    header(&mut buf, 0, &type_names);
    for (t, (_, names)) in types.iter().enumerate() {
        w32(&mut buf, 16 + 8 * t, type_names[t]);
        w32(&mut buf, 16 + 8 * t + 4, 0x8000_0000 | type_dirs[t] as u32);
        header(&mut buf, type_dirs[t], &name_names[t]);
        for (n, (_, data)) in names.iter().enumerate() {
            let entry = type_dirs[t] + 16 + 8 * n;
            w32(&mut buf, entry, name_names[t][n]);
            w32(&mut buf, entry + 4, 0x8000_0000 | lang_dirs[t][n] as u32);
            header(&mut buf, lang_dirs[t][n], &[1033]);
            w32(&mut buf, lang_dirs[t][n] + 16, 1033);
            w32(&mut buf, lang_dirs[t][n] + 20, records[t][n] as u32);
            w32(&mut buf, records[t][n], base + blobs[t][n] as u32);
            w32(&mut buf, records[t][n] + 4, data.len() as u32);
            buf[blobs[t][n]..blobs[t][n] + data.len()].copy_from_slice(data);
        }
    }
    for (at, text) in strings {
        let units = wide(&text);
        w16(&mut buf, at, (units.len() / 2) as u16);
        buf[at + 2..at + 2 + units.len()].copy_from_slice(&units);
    }
    buf
}

fn vnode(key: &str, text: bool, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![0u8; 6];
    b.extend(wide(key));
    b.extend([0, 0]);
    pad4(&mut b);
    b.extend_from_slice(value);
    for child in children {
        pad4(&mut b);
        b.extend_from_slice(child);
    }
    let len = b.len() as u16;
    w16(&mut b, 0, len);
    w16(&mut b, 2, if text { (value.len() / 2) as u16 } else { value.len() as u16 });
    w16(&mut b, 4, u16::from(text));
    b
}

fn vstring(key: &str, value: &str) -> Vec<u8> {
    let mut v = wide(value);
    v.extend([0, 0]);
    vnode(key, true, &v, &[])
}

fn version_info(table: &str, translation: (u16, u16), strings: &[(&str, &str)]) -> Vec<u8> {
    let mut fixed = vec![0u8; 52];
    w32(&mut fixed, 0, 0xfeef_04bd);
    w32(&mut fixed, 4, 0x0001_0000);
    w32(&mut fixed, 8, 0x0002_0003);
    w32(&mut fixed, 12, 0x0004_0005);
    w32(&mut fixed, 16, 0x0007_0000);
    let strings: Vec<Vec<u8>> = strings.iter().map(|(k, v)| vstring(k, v)).collect();
    let other = vnode("StringTable", true, &[], &[vstring("FileDescription", "Wrong table")]);
    let table = vnode(table, true, &[], &strings);
    let sfi = vnode("StringFileInfo", true, &[], &[other, table]);
    let mut pair = vec![0u8; 4];
    w16(&mut pair, 0, translation.0);
    w16(&mut pair, 2, translation.1);
    let var = vnode("Translation", false, &pair, &[]);
    let vfi = vnode("VarFileInfo", true, &[], &[var]);
    vnode("VS_VERSION_INFO", false, &fixed, &[sfi, vfi])
}

fn dib32(pixels: &[[u8; 4]], side: u32, mask: Option<&[u8]>) -> Vec<u8> {
    let mut b = vec![0u8; 40];
    w32(&mut b, 0, 40);
    w32(&mut b, 4, side);
    w32(&mut b, 8, side * 2);
    w16(&mut b, 12, 1);
    w16(&mut b, 14, 32);
    for y in (0..side).rev() {
        for x in 0..side {
            let [r, g, bl, a] = pixels[(y * side + x) as usize];
            b.extend([bl, g, r, a]);
        }
    }
    let stride = (side as usize).div_ceil(32) * 4;
    match mask {
        Some(rows) => {
            for y in (0..side as usize).rev() {
                let mut row = vec![0u8; stride];
                row[0] = rows[y];
                b.extend(row);
            }
        }
        None => b.extend(vec![0u8; stride * side as usize]),
    }
    b
}

fn group(entries: &[(u8, u16, u16)]) -> Vec<u8> {
    let mut b = vec![0, 0, 1, 0];
    b.extend((entries.len() as u16).to_le_bytes());
    for &(w, bits, id) in entries {
        b.extend([w, w, 0, 0]);
        b.extend(1u16.to_le_bytes());
        b.extend(bits.to_le_bytes());
        b.extend(1000u32.to_le_bytes());
        b.extend(id.to_le_bytes());
    }
    b
}

fn der(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let body: Vec<u8> = parts.concat();
    let mut out = vec![tag];
    match body.len() {
        n if n < 0x80 => out.push(n as u8),
        n if n < 0x100 => out.extend([0x81, n as u8]),
        n => out.extend([0x82, (n >> 8) as u8, n as u8]),
    }
    out.extend(body);
    out
}

fn oid(bytes: &[u8]) -> Vec<u8> {
    der(6, &[bytes])
}

fn x500(cn: Option<&str>, o: &str) -> Vec<u8> {
    let org = der(0x31, &[&der(0x30, &[&oid(&[0x55, 4, 10]), &der(0x0c, &[o.as_bytes()])])]);
    let common = cn.map(|cn| der(0x31, &[&der(0x30, &[&oid(&[0x55, 4, 3]), &der(0x13, &[cn.as_bytes()])])])).unwrap_or_default();
    der(0x30, &[&org, &common])
}

const SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
const SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02];

fn pkcs7(signer_cn: Option<&str>, with_timestamp: bool) -> Vec<u8> {
    let issuer = x500(Some("Test CA"), "Test Root");
    let serial = der(2, &[&[0x01, 0x23]]);
    let alg = der(0x30, &[&oid(SHA256)]);
    let validity = der(0x30, &[&der(0x17, &[b"240101000000Z"]), &der(0x17, &[b"300101000000Z"])]);
    let other_tbs = der(0x30, &[&der(0xa0, &[&der(2, &[&[2]])]), &der(2, &[&[0x99]]), &alg, &issuer, &validity, &x500(Some("Intermediate"), "Other"), &der(0x30, &[])]);
    let tbs = der(0x30, &[&der(0xa0, &[&der(2, &[&[2]])]), &serial, &alg, &issuer, &validity, &x500(signer_cn, "Acme Software Ltd"), &der(0x30, &[])]);
    let other = der(0x30, &[&other_tbs, &alg, &der(3, &[&[0]])]);
    let cert = der(0x30, &[&tbs, &alg, &der(3, &[&[0]])]);
    let tst = der(0x30, &[&der(2, &[&[1]]), &oid(&[0x2a, 3]), &der(0x30, &[]), &der(2, &[&[5]]), &der(0x18, &[b"20240305101500Z"])]);
    let token_data = der(0x30, &[&der(2, &[&[3]]), &der(0x31, &[]), &der(0x30, &[&oid(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 16, 1, 4]), &der(0xa0, &[&der(4, &[&tst])])]), &der(0x31, &[])]);
    let token = der(0x30, &[&oid(SIGNED_DATA), &der(0xa0, &[&token_data])]);
    let unauth = if with_timestamp { der(0xa1, &[&der(0x30, &[&oid(&[0x2b, 6, 1, 4, 1, 0x82, 0x37, 3, 3, 1]), &der(0x31, &[&token])])]) } else { Vec::new() };
    let signer = der(0x30, &[&der(2, &[&[1]]), &der(0x30, &[&issuer, &serial]), &alg, &der(0xa0, &[&der(0x30, &[&oid(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 3]), &der(0x31, &[&oid(&[0x2a, 3])])])]), &der(0x30, &[]), &der(4, &[&[1, 2, 3]]), &unauth]);
    let content = der(0x30, &[&oid(&[0x2b, 6, 1, 4, 1, 0x82, 0x37, 2, 1, 4]), &der(0xa0, &[&der(0x30, &[])])]);
    let data = der(0x30, &[&der(2, &[&[1]]), &der(0x31, &[&alg]), &content, &der(0xa0, &[&other, &cert]), &der(0x31, &[&signer])]);
    der(0x30, &[&oid(SIGNED_DATA), &der(0xa0, &[&data])])
}

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
    <requestedExecutionLevel level="requireAdministrator" uiAccess="false"/>
  </requestedPrivileges></security></trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1"><application>
    <supportedOS Id="{35138b9a-5d96-4fbd-8e2d-a2440225f93a}"/>
    <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
  </application></compatibility>
  <asmv3:application xmlns:asmv3="urn:schemas-microsoft-com:asm.v3">
    <asmv3:windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2,PerMonitor</dpiAwareness>
      <ws2:longPathAware xmlns:ws2="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</ws2:longPathAware>
    </asmv3:windowsSettings>
  </asmv3:application>
</assembly>"#;

#[derive(Default)]
struct Spec {
    pe32: bool,
    dll: bool,
    machine: u16,
    subsystem: u16,
    stamp: u32,
    repro: bool,
    clr_flags: Option<u32>,
    resources: bool,
    png_icon: bool,
    signature: Option<Vec<u8>>,
    no_code: bool,
    chpe: bool,
}

fn build(spec: &Spec) -> Vec<u8> {
    let mut body = Body { data: vec![0; 16] };
    let mut dirs = [(0u32, 0u32); 16];
    let names: Vec<u32> = ["KERNEL32.dll", "USER32.dll", "SHELL32.dll", "fixture.dll"].iter().map(|n| body.put(&[n.as_bytes(), &[0]].concat())).collect();
    let hint = body.put(b"\0\0ExitProcess\0");
    let width = if spec.pe32 { 4 } else { 8 };
    let thunks = |n: usize| {
        let mut t = Vec::new();
        for _ in 0..n {
            t.extend(&u64::from(hint).to_le_bytes()[..width]);
        }
        t.extend(vec![0u8; width]);
        t
    };
    let k32 = body.put(&thunks(2));
    let user = body.put(&thunks(1));
    let shell = body.put(&thunks(1));
    let mut desc = vec![0u8; 60];
    w32(&mut desc, 0, k32);
    w32(&mut desc, 12, names[0]);
    w32(&mut desc, 16, k32);
    w32(&mut desc, 20 + 12, names[1]);
    w32(&mut desc, 20 + 16, user);
    dirs[1] = (body.put(&desc), 60);
    let mut delay = vec![0u8; 64];
    w32(&mut delay, 0, 1);
    w32(&mut delay, 4, names[2]);
    w32(&mut delay, 16, shell);
    dirs[13] = (body.put(&delay), 64);
    let functions = body.put(&[1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0]);
    let mut export = vec![0u8; 40];
    w32(&mut export, 12, names[3]);
    w32(&mut export, 20, 3);
    w32(&mut export, 28, functions);
    dirs[0] = (body.put(&export), 40);
    let mut debug = vec![0u8; 56];
    w32(&mut debug, 12, 2);
    w32(&mut debug, 28 + 12, if spec.repro { 16 } else { 13 });
    dirs[6] = (body.put(&debug), 56);
    if spec.chpe {
        let mut config = vec![0u8; 256];
        w32(&mut config, 0, 256);
        w64(&mut config, 200, 0x1_4000_5000);
        dirs[10] = (body.put(&config), 256);
    }
    if let Some(flags) = spec.clr_flags {
        let mut meta = b"BSJB".to_vec();
        meta.extend([1, 0, 1, 0, 0, 0, 0, 0, 12, 0, 0, 0]);
        meta.extend(b"v4.0.30319\0\0");
        let meta = body.put(&meta);
        let mut header = vec![0u8; 72];
        w32(&mut header, 0, 72);
        w32(&mut header, 8, meta);
        w32(&mut header, 16, flags);
        dirs[14] = (body.put(&header), 72);
    }
    if spec.resources {
        let red = [255, 0, 0, 255];
        let clear = [0, 0, 255, 0];
        let icon = dib32(&[red, clear, [0, 255, 0, 128], red], 2, None);
        let small = dib32(&[[9, 9, 9, 0]; 4], 2, Some(&[0x40, 0x00]));
        let png = b"\x89PNG\r\n\x1a\nfake".to_vec();
        let biggest = if spec.png_icon { (0u8, 32u16, 3u16) } else { (2, 32, 1) };
        let strings = [("CompanyName", "Acme Corp"), ("FileDescription", "Fixture Tool"), ("ProductName", "Fixture"), ("LegalCopyright", "© 2024 Acme"), ("OriginalFilename", "fixture.exe"), ("ProductVersion", "7.0")];
        let types = vec![
            (Key::Name("MUI"), vec![(Key::Id(1), b"mui".to_vec())]),
            (Key::Id(3), vec![(Key::Id(1), icon), (Key::Id(2), small), (Key::Id(3), png)]),
            (Key::Id(6), vec![(Key::Id(1), vec![0; 4]), (Key::Id(2), vec![0; 4])]),
            (Key::Id(14), vec![(Key::Name("MAINICON"), group(&[(1, 8, 2), biggest])), (Key::Id(7), group(&[(16, 32, 2), (48, 32, 2), (0, 32, 2)]))]),
            (Key::Id(16), vec![(Key::Id(1), version_info("040904B0", (0x409, 0x4b0), &strings))]),
            (Key::Id(24), vec![(Key::Id(1), MANIFEST.as_bytes().to_vec())]),
        ];
        let at = body.next_rva();
        let tree = resources(at, &types);
        dirs[2] = (body.put(&tree), tree.len() as u32);
    }
    while !body.data.len().is_multiple_of(0x200) {
        body.data.push(0);
    }
    let opt_size: usize = if spec.pe32 { 96 + 128 } else { 112 + 128 };
    let mut file = vec![0u8; RAW];
    file[0] = b'M';
    file[1] = b'Z';
    w32(&mut file, 0x3c, 0x40);
    file[0x40..0x44].copy_from_slice(b"PE\0\0");
    let coff = 0x44;
    w16(&mut file, coff, spec.machine);
    w16(&mut file, coff + 2, 1);
    w32(&mut file, coff + 4, spec.stamp);
    w16(&mut file, coff + 16, opt_size as u16);
    w16(&mut file, coff + 18, 0x0022 | if spec.dll { 0x2000 } else { 0 });
    let opt = coff + 20;
    w16(&mut file, opt, if spec.pe32 { 0x10b } else { 0x20b });
    if !spec.no_code {
        w32(&mut file, opt + 4, 0x200);
        w32(&mut file, opt + 16, BASE);
    }
    if spec.pe32 {
        w32(&mut file, opt + 28, 0x40_0000);
    } else {
        w64(&mut file, opt + 24, 0x1_4000_0000);
    }
    w32(&mut file, opt + 32, 0x1000);
    w32(&mut file, opt + 36, 0x200);
    w16(&mut file, opt + 48, 6);
    w16(&mut file, opt + 50, 1);
    w32(&mut file, opt + 56, BASE + body.data.len() as u32);
    w32(&mut file, opt + 60, RAW as u32);
    w16(&mut file, opt + 68, spec.subsystem);
    let dirs_at = opt + if spec.pe32 { 92 } else { 108 };
    w32(&mut file, dirs_at, 16);
    let security = spec.signature.as_ref().map(|der| {
        let mut cert = vec![0u8; 8];
        w32(&mut cert, 0, 8 + der.len() as u32);
        w16(&mut cert, 4, 0x200);
        w16(&mut cert, 6, 2);
        cert.extend(der);
        while !cert.len().is_multiple_of(8) {
            cert.push(0);
        }
        cert
    });
    if let Some(cert) = &security {
        dirs[4] = ((RAW + body.data.len()) as u32, cert.len() as u32);
    }
    for (i, (rva, size)) in dirs.iter().enumerate() {
        w32(&mut file, dirs_at + 4 + i * 8, *rva);
        w32(&mut file, dirs_at + 8 + i * 8, *size);
    }
    let sect = opt + opt_size;
    file[sect..sect + 5].copy_from_slice(b".data");
    w32(&mut file, sect + 8, body.data.len() as u32);
    w32(&mut file, sect + 12, BASE);
    w32(&mut file, sect + 16, body.data.len() as u32);
    w32(&mut file, sect + 20, RAW as u32);
    w32(&mut file, sect + 36, if spec.no_code { 0x4000_0040 } else { 0x6000_0020 });
    file.extend(&body.data);
    if let Some(cert) = security {
        file.extend(cert);
    }
    file
}

fn full() -> Spec {
    Spec { machine: 0x8664, subsystem: 2, stamp: 1_700_000_000, resources: true, signature: Some(pkcs7(Some("Acme Signing"), true)), ..Spec::default() }
}

fn value(found: &Found, section: Section, field: Field) -> Option<String> {
    let label = Label::Field(field);
    found.groups.iter().filter(|g| g.section == section).flat_map(|g| g.rows.iter()).find(|(l, _)| *l == label).map(|(_, v)| v.clone())
}

fn texts(found: &Found, section: Section) -> Vec<(String, String)> {
    found
        .groups
        .iter()
        .filter(|g| g.section == section)
        .flat_map(|g| g.rows.iter())
        .filter_map(|(l, v)| match l {
            Label::Text(t) => Some((t.clone(), v.clone())),
            Label::Field(_) => None,
        })
        .collect()
}

fn pairs(rows: &[(&str, &str)]) -> Vec<(String, String)> {
    rows.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

fn run(bytes: &[u8], ext: &str) -> Option<Found> {
    parse(&mut Cursor::new(bytes.to_vec()), ext)
}

#[test]
fn program_rows_come_from_headers_and_version_info() {
    let found = run(&build(&full()), "exe").unwrap();
    let program = |f| value(&found, Section::Program, f);
    assert_eq!(program(Field::FileDescription).as_deref(), Some("Fixture Tool"));
    assert_eq!(program(Field::Company).as_deref(), Some("Acme Corp"));
    assert_eq!(program(Field::Product).as_deref(), Some("Fixture"));
    assert_eq!(program(Field::Copyright).as_deref(), Some("© 2024 Acme"));
    assert_eq!(program(Field::OriginalName).as_deref(), Some("fixture.exe"));
    assert_eq!(program(Field::FileVersion).as_deref(), Some("2.3.4.5"));
    assert_eq!(program(Field::ProductVersion).as_deref(), Some("7.0"));
    assert_eq!(program(Field::Architecture).as_deref(), Some("x64"));
    assert_eq!(program(Field::BinaryKind).as_deref(), Some("Program"));
    assert_eq!(program(Field::Subsystem).as_deref(), Some("GUI"));
    assert_eq!(program(Field::Runtime).as_deref(), Some("Native"));
    assert_eq!(program(Field::Built).as_deref(), Some("2023-11-14 22:13 UTC"));
    assert_eq!(program(Field::MinimumOs).as_deref(), Some("Windows 7 (6.1)"));
    assert_eq!(found.groups[0].section, Section::Program);
    assert_eq!(found.groups[0].rows[0].0, Label::Field(Field::FileDescription));
}

#[test]
fn manifest_settings_are_read_without_namespaces() {
    let found = run(&build(&full()), "exe").unwrap();
    let manifest = |f| value(&found, Section::Manifest, f);
    assert_eq!(manifest(Field::ExecutionLevel).as_deref(), Some("requireAdministrator"));
    assert_eq!(manifest(Field::UiAccess).as_deref(), Some(crate::NO));
    assert_eq!(manifest(Field::DpiAware).as_deref(), Some("PerMonitorV2, PerMonitor"));
    assert_eq!(manifest(Field::LongPaths).as_deref(), Some(crate::YES));
    assert_eq!(manifest(Field::SupportedOs).as_deref(), Some("Windows 7, Windows 10+"));
}

#[test]
fn signature_names_the_signer_and_timestamp() {
    let found = run(&build(&full()), "exe").unwrap();
    let sig = |f| value(&found, Section::Signature, f);
    assert_eq!(sig(Field::Signature).as_deref(), Some("Embedded Authenticode signature (SHA-256)"));
    assert_eq!(sig(Field::Signer).as_deref(), Some("Acme Signing"));
    assert_eq!(sig(Field::SignedAt).as_deref(), Some("2024-03-05 10:15 UTC"));
    let found = run(&build(&Spec { signature: Some(pkcs7(None, false)), ..full() }), "exe").unwrap();
    assert_eq!(value(&found, Section::Signature, Field::Signer).as_deref(), Some("Acme Software Ltd"));
    assert_eq!(value(&found, Section::Signature, Field::SignedAt), None);
    let found = run(&build(&Spec { signature: None, ..full() }), "exe").unwrap();
    assert!(found.groups.iter().all(|g| g.section != Section::Signature));
}

#[test]
fn dependencies_exports_and_resources_are_listed() {
    let found = run(&build(&full()), "exe").unwrap();
    assert_eq!(texts(&found, Section::Dependencies), pairs(&[("KERNEL32.dll", "2"), ("USER32.dll", "1")]));
    assert_eq!(texts(&found, Section::DelayedDependencies), pairs(&[("SHELL32.dll", "1")]));
    assert_eq!(texts(&found, Section::Exports), pairs(&[("fixture.dll", "2")]));
    let resources = texts(&found, Section::Resources);
    let labels: Vec<&str> = resources.iter().map(|(l, _)| l.as_str()).collect();
    assert_eq!(labels, ["Icon images", "String tables", "Icons", "Version", "Manifest", "MUI"]);
    assert_eq!(resources[0].1, "3");
    assert_eq!(texts(&found, Section::Icons), pairs(&[("MAINICON", "1, 2 px"), ("#7", "16, 48, 256 px")]));
}

#[test]
fn icon_cover_is_decoded_with_premultiplied_alpha() {
    let found = run(&build(&full()), "exe").unwrap();
    let Some(Cover::Decoded(bitmap)) = &found.cover else { panic!("no decoded cover") };
    assert_eq!((bitmap.width, bitmap.height), (2, 2));
    assert_eq!(&bitmap.rgba[0..4], &[255, 0, 0, 255]);
    assert_eq!(&bitmap.rgba[4..8], &[0, 0, 0, 0]);
    assert_eq!(&bitmap.rgba[8..12], &[0, 128, 0, 128]);
    let found = run(&build(&Spec { png_icon: true, ..full() }), "exe").unwrap();
    assert!(matches!(&found.cover, Some(Cover::Encoded(bytes)) if bytes.starts_with(b"\x89PNG")));
}

#[test]
fn and_mask_supplies_alpha_for_opaque_and_paletted_bitmaps() {
    let icon = dib32(&[[9, 9, 9, 0]; 4], 2, Some(&[0x40, 0x00]));
    let bitmap = icon::dib(&icon).unwrap();
    assert_eq!(&bitmap.rgba[0..4], &[9, 9, 9, 255]);
    assert_eq!(&bitmap.rgba[4..8], &[0, 0, 0, 0]);
    let mut paletted = vec![0u8; 40];
    w32(&mut paletted, 0, 40);
    w32(&mut paletted, 4, 2);
    w32(&mut paletted, 8, 4);
    w16(&mut paletted, 14, 4);
    paletted.extend([0; 4]);
    paletted.extend([0, 0, 255, 0]);
    paletted.extend(vec![0; 14 * 4]);
    paletted.extend([0x10, 0, 0, 0, 0x01, 0, 0, 0]);
    paletted.extend([0x00, 0, 0, 0, 0x80, 0, 0, 0]);
    let bitmap = icon::dib(&paletted).unwrap();
    assert_eq!(&bitmap.rgba[0..4], &[0, 0, 0, 0]);
    assert_eq!(&bitmap.rgba[4..8], &[255, 0, 0, 255]);
    assert_eq!(&bitmap.rgba[8..12], &[255, 0, 0, 255]);
    assert!(icon::dib(&paletted[..60]).is_none());
}

#[test]
fn files_without_resources_have_no_cover() {
    let found = run(&build(&Spec { resources: false, signature: None, ..full() }), "exe").unwrap();
    assert!(found.cover.is_none());
    assert_eq!(value(&found, Section::Program, Field::FileDescription), None);
    assert_eq!(value(&found, Section::Program, Field::BinaryKind).as_deref(), Some("Program"));
}

#[test]
fn kinds_follow_flags_subsystem_and_clr() {
    let kind = |spec: Spec, ext: &str| value(&run(&build(&spec), ext).unwrap(), Section::Program, Field::BinaryKind).unwrap();
    assert_eq!(kind(Spec { dll: true, ..full() }, "dll"), "DLL");
    assert_eq!(kind(Spec { dll: true, no_code: true, ..full() }, "mui"), "Resource-only DLL (no code)");
    assert_eq!(kind(Spec { subsystem: 1, ..full() }, "sys"), "Driver");
    assert_eq!(kind(Spec { subsystem: 1, ..full() }, "exe"), "Native program");
    assert_eq!(kind(Spec { subsystem: 10, ..full() }, "efi"), "EFI application");
    assert_eq!(kind(Spec { subsystem: 3, ..full() }, "scr"), "Screen saver");
    let managed = run(&build(&Spec { pe32: true, machine: 0x14c, subsystem: 3, clr_flags: Some(0x0002_0003), ..full() }), "exe").unwrap();
    assert_eq!(value(&managed, Section::Program, Field::BinaryKind).as_deref(), Some(".NET program"));
    assert_eq!(value(&managed, Section::Program, Field::Runtime).as_deref(), Some(".NET (CLR v4.0.30319), IL only, 32-bit preferred"));
    assert_eq!(value(&managed, Section::Program, Field::Architecture).as_deref(), Some("Any CPU"));
    let x86 = run(&build(&Spec { pe32: true, machine: 0x14c, clr_flags: Some(3), ..full() }), "exe").unwrap();
    assert_eq!(value(&x86, Section::Program, Field::Architecture).as_deref(), Some("x86"));
    assert_eq!(value(&x86, Section::Program, Field::Runtime).as_deref(), Some(".NET (CLR v4.0.30319), IL only, 32-bit required"));
    let any = run(&build(&Spec { pe32: true, machine: 0x14c, dll: true, clr_flags: Some(1), ..full() }), "dll").unwrap();
    assert_eq!(value(&any, Section::Program, Field::Architecture).as_deref(), Some("Any CPU"));
    assert_eq!(value(&any, Section::Program, Field::BinaryKind).as_deref(), Some(".NET assembly"));
    let r2r = run(&build(&Spec { machine: 0x8664 ^ 0x7b79, clr_flags: Some(1), ..full() }), "dll").unwrap();
    assert_eq!(value(&r2r, Section::Program, Field::Architecture).as_deref(), Some("x64 (ReadyToRun for Linux)"));
    let arch = |spec: Spec| value(&run(&build(&spec), "dll").unwrap(), Section::Program, Field::Architecture).unwrap();
    assert_eq!(arch(Spec { chpe: true, ..full() }), "ARM64EC");
    assert_eq!(arch(Spec { chpe: true, machine: 0xaa64, ..full() }), "ARM64X");
    assert_eq!(arch(Spec { machine: 0xaa64, ..full() }), "ARM64");
}

#[test]
fn reproducible_and_implausible_stamps_are_hidden() {
    let built = |spec: Spec| value(&run(&build(&spec), "exe").unwrap(), Section::Program, Field::Built);
    assert_eq!(built(Spec { repro: true, ..full() }), None);
    assert_eq!(built(Spec { stamp: 0xf3a4_5c21, ..full() }), None);
    assert_eq!(built(Spec { stamp: 12, ..full() }), None);
}

#[test]
fn legacy_executables_are_named_only() {
    let mut dos = vec![0u8; 128];
    dos[..2].copy_from_slice(b"MZ");
    let found = run(&dos, "exe").unwrap();
    assert_eq!(value(&found, Section::Program, Field::BinaryKind).as_deref(), Some("DOS program"));
    assert_eq!(found.groups[0].rows.len(), 1);
    w32(&mut dos, 0x3c, 0x40);
    dos[0x40..0x42].copy_from_slice(b"NE");
    let found = run(&dos, "exe").unwrap();
    assert_eq!(value(&found, Section::Program, Field::BinaryKind).as_deref(), Some("16-bit Windows (NE)"));
    assert!(run(b"MZ", "exe").is_some());
    assert!(run(b"ZZ", "exe").is_none());
    assert!(run(b"", "exe").is_none());
}

#[test]
fn truncated_and_corrupted_images_never_panic() {
    let image = build(&full());
    for cut in (0..image.len()).step_by(7) {
        let _ = run(&image[..cut], "exe");
    }
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    for _ in 0..1500 {
        let mut bytes = image.clone();
        for _ in 0..8 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let at = (seed as usize) % bytes.len();
            bytes[at] = (seed >> 32) as u8;
        }
        let _ = run(&bytes, "exe");
    }
}

#[test]
fn version_strings_follow_the_translation() {
    let mut found = Found::default();
    version::read(&version_info("041904E3", (0x419, 0x4e3), &[("FileDescription", "Программа")]), &mut found);
    assert_eq!(value(&found, Section::Program, Field::FileDescription).as_deref(), Some("Программа"));
    let mut found = Found::default();
    version::read(&version_info("041904E3", (0x409, 0x4b0), &[("FileDescription", "Программа")]), &mut found);
    assert_eq!(value(&found, Section::Program, Field::FileDescription).as_deref(), Some("Wrong table"));
}

#[test]
#[ignore]
fn sample_from_env() {
    let Ok(path) = std::env::var("FLIT_FILEINFO_SAMPLE") else { return };
    let started = std::time::Instant::now();
    let info = crate::read(std::path::Path::new(&path), 256);
    let elapsed = started.elapsed();
    if let Some(info) = &info {
        for group in &info.groups {
            println!("[{:?}]", group.section);
            for (label, value) in &group.rows {
                println!("  {label:?} = {value}");
            }
        }
        println!("cover: {:?}", info.cover.as_ref().map(|c| (c.width, c.height)));
    } else {
        println!("None");
    }
    println!("elapsed: {elapsed:?}");
    if let (Some(bitmap), Ok(out)) = (info.and_then(|i| i.cover), std::env::var("FLIT_FILEINFO_COVER_OUT")) {
        let file = std::fs::File::create(out).unwrap();
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), bitmap.width, bitmap.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&bitmap.rgba).unwrap();
    }
}
