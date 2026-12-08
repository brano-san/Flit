use super::*;
use crate::{Info, Label};
use std::path::PathBuf;

fn temp(name: &str, bytes: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("flit-fileinfo-chm-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

fn value(info: &Info, field: Field) -> Option<String> {
    info.groups.iter().flat_map(|g| g.rows.iter()).find(|(l, _)| *l == Label::Field(field)).map(|(_, v)| v.clone())
}

fn encint(mut v: u64) -> Vec<u8> {
    let mut out = vec![(v & 0x7F) as u8];
    v >>= 7;
    while v > 0 {
        out.insert(0, (v & 0x7F) as u8 | 0x80);
        v >>= 7;
    }
    out
}

fn system_record(code: u16, data: &[u8]) -> Vec<u8> {
    let mut out = code.to_le_bytes().to_vec();
    out.extend_from_slice(&(data.len() as u16).to_le_bytes());
    out.extend_from_slice(data);
    out
}

fn chm_fixture(lcid: u32, title: &[u8]) -> Vec<u8> {
    let mut system = 3u32.to_le_bytes().to_vec();
    system.extend(system_record(10, &1_700_000_000u32.to_le_bytes()));
    system.extend(system_record(9, b"HHA Version 4.74.8702\0"));
    let mut lcid_block = lcid.to_le_bytes().to_vec();
    lcid_block.resize(36, 0);
    system.extend(system_record(4, &lcid_block));
    system.extend(system_record(2, b"intro.html\0"));
    let mut t = title.to_vec();
    t.push(0);
    system.extend(system_record(3, &t));
    system.extend(system_record(6, b"guide\0"));

    let chunk_size = 0x1000usize;
    let mut entries = Vec::new();
    let mut add = |name: &str, section: u64, offset: u64, len: u64| {
        entries.extend(encint(name.len() as u64));
        entries.extend_from_slice(name.as_bytes());
        entries.extend(encint(section));
        entries.extend(encint(offset));
        entries.extend(encint(len));
    };
    add("/", 0, 0, 0);
    add("/#SYSTEM", 0, 0, system.len() as u64);
    add("/#TOPICS", 0, 0, 0);
    add("/intro.html", 1, 0, 100);
    add("/pages/a.HTM", 1, 100, 100);
    add("/style.css", 1, 200, 10);
    let mut chunk = b"PMGL".to_vec();
    chunk.extend_from_slice(&((chunk_size - 20 - entries.len()) as u32).to_le_bytes());
    chunk.extend_from_slice(&0u32.to_le_bytes());
    chunk.extend_from_slice(&(-1i32).to_le_bytes());
    chunk.extend_from_slice(&(-1i32).to_le_bytes());
    chunk.extend_from_slice(&entries);
    chunk.resize(chunk_size, 0);

    let mut itsp = vec![0u8; 0x54];
    itsp[..4].copy_from_slice(b"ITSP");
    itsp[4..8].copy_from_slice(&1u32.to_le_bytes());
    itsp[8..12].copy_from_slice(&0x54u32.to_le_bytes());
    itsp[16..20].copy_from_slice(&(chunk_size as u32).to_le_bytes());
    itsp[44..48].copy_from_slice(&1u32.to_le_bytes());
    itsp[48..52].copy_from_slice(&0x0409u32.to_le_bytes());

    let dir_offset = 0x60u64 + 0x18;
    let dir_len = (0x54 + chunk_size) as u64;
    let content = dir_offset + dir_len;
    let mut out = vec![0u8; 0x60];
    out[..4].copy_from_slice(b"ITSF");
    out[4..8].copy_from_slice(&3u32.to_le_bytes());
    out[8..12].copy_from_slice(&0x60u32.to_le_bytes());
    out[20..24].copy_from_slice(&0x2000u32.to_le_bytes());
    out[56..64].copy_from_slice(&0x60u64.to_le_bytes());
    out[64..72].copy_from_slice(&0x18u64.to_le_bytes());
    out[72..80].copy_from_slice(&dir_offset.to_le_bytes());
    out[80..88].copy_from_slice(&dir_len.to_le_bytes());
    out[88..96].copy_from_slice(&content.to_le_bytes());
    out.extend_from_slice(&[0u8; 0x18]);
    out.extend_from_slice(&itsp);
    out.extend_from_slice(&chunk);
    out.extend_from_slice(&system);
    out
}

#[test]
fn chm_system_metadata() {
    let info = crate::read(&temp("guide.chm", &chm_fixture(0x0407, b"Handbuch")), 64).unwrap();
    assert_eq!(value(&info, Field::Title).as_deref(), Some("Handbuch"));
    assert_eq!(value(&info, Field::Format).as_deref(), Some("Compiled HTML Help"));
    assert_eq!(value(&info, Field::Language).as_deref(), Some("de-DE"));
    assert_eq!(value(&info, Field::DefaultTopic).as_deref(), Some("intro.html"));
    assert_eq!(value(&info, Field::OriginalName).as_deref(), Some("guide"));
    assert_eq!(value(&info, Field::Producer).as_deref(), Some("HHA Version 4.74.8702"));
    assert_eq!(value(&info, Field::Modified).as_deref(), Some("2023-11-14"));
    assert_eq!(value(&info, Field::Topics).as_deref(), Some("2"));
    assert!(info.cover.is_none());
}

#[test]
fn chm_titles_use_the_lcid_codepage() {
    let info = crate::read(&temp("ru.chm", &chm_fixture(0x0419, b"\xd1\xef\xf0\xe0\xe2\xea\xe0")), 64).unwrap();
    assert_eq!(value(&info, Field::Title).as_deref(), Some("Справка"));
    assert_eq!(value(&info, Field::Language).as_deref(), Some("ru-RU"));
}

#[test]
fn lcids_codepages_and_dates() {
    assert_eq!(lcid_tag(0x0409).as_deref(), Some("en-US"));
    assert_eq!(lcid_tag(0x0804).as_deref(), Some("zh-CN"));
    assert_eq!(lcid_tag(0x7C19).as_deref(), Some("ru"));
    assert_eq!(lcid_tag(0x2000), None);
    assert_eq!(lcid_tag(0x10409), None);
    assert_eq!(ansi(b"caf\xe9", 1252).as_deref(), Some("café"));
    assert_eq!(ansi(b"\x93q\x94", 1252).as_deref(), Some("“q”"));
    assert_eq!(ansi("ünï".as_bytes(), 1251).as_deref(), Some("ünï"));
    assert_eq!(ansi(b"\x82\xa0", 0), None);
    assert_eq!(unix_date(0).as_deref(), Some("1970-01-01"));
    assert_eq!(unix_date(951_782_400).as_deref(), Some("2000-02-29"));
    assert_eq!(unix_date(-1), None);
}

#[test]
fn truncated_and_corrupt_chm_never_panics() {
    let good = chm_fixture(0x0409, b"Guide");
    for cut in (0..good.len()).step_by(13) {
        let _ = crate::read(&temp("cut.chm", &good[..cut]), 0);
    }
    let mut seed = 0x9E37_79B9u32;
    for round in 0..300 {
        let mut bytes = good.clone();
        for _ in 0..1 + round % 5 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let at = if round % 2 == 0 { seed as usize % 0x200 } else { seed as usize % bytes.len() };
            bytes[at] ^= (seed >> 8) as u8 | 1;
        }
        let _ = crate::read(&temp("fuzz.chm", &bytes), 0);
    }
    assert!(crate::read(&temp("text.chm", b"not a help file at all"), 0).is_none());
}

#[test]
#[ignore]
fn ida_help_sample() {
    let path = std::path::Path::new("E:\\IDA9_0\\idahelp.chm");
    if !path.exists() {
        return;
    }
    let started = std::time::Instant::now();
    let info = crate::read(path, 256).unwrap();
    println!("{:?}", started.elapsed());
    for (l, v) in info.groups.iter().flat_map(|g| g.rows.iter()) {
        println!("{l:?}: {v}");
    }
    assert_eq!(value(&info, Field::Title).as_deref(), Some("IDA"));
    assert_eq!(value(&info, Field::Language).as_deref(), Some("en-US"));
    assert_eq!(value(&info, Field::DefaultTopic).as_deref(), Some("index.html"));
}
