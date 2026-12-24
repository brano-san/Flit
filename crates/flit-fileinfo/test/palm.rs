use super::*;
use crate::{Info, Label};
use std::path::PathBuf;

fn temp(name: &str, bytes: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("flit-fileinfo-palm-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

fn value(info: &Info, field: Field) -> Option<String> {
    info.groups.iter().flat_map(|g| g.rows.iter()).find(|(l, _)| *l == Label::Field(field)).map(|(_, v)| v.clone())
}

fn png_bytes(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, w, h);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&vec![120u8; (w * h * 3) as usize]).unwrap();
    }
    out
}

fn pdb(name: &[u8], code: &[u8; 8], records: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0u8; 78];
    out[..name.len()].copy_from_slice(name);
    out[60..68].copy_from_slice(code);
    out[76..78].copy_from_slice(&(records.len() as u16).to_be_bytes());
    let mut offset = 78 + records.len() * 8 + 2;
    for (i, r) in records.iter().enumerate() {
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&[0, 0, 0, i as u8]);
        offset += r.len();
    }
    out.extend_from_slice(&[0, 0]);
    for r in records {
        out.extend_from_slice(r);
    }
    out
}

fn exth(records: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let body: Vec<u8> = records
        .iter()
        .flat_map(|(k, d)| {
            let mut r = k.to_be_bytes().to_vec();
            r.extend_from_slice(&((d.len() + 8) as u32).to_be_bytes());
            r.extend_from_slice(d);
            r
        })
        .collect();
    let mut out = b"EXTH".to_vec();
    out.extend_from_slice(&((body.len() + 12) as u32).to_be_bytes());
    out.extend_from_slice(&(records.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

fn record0(version: u32, encryption: u16, first_image: u32, exth_records: &[(u32, Vec<u8>)], full_name: &str) -> Vec<u8> {
    let mut r = vec![0u8; 16 + 232];
    r[0..2].copy_from_slice(&2u16.to_be_bytes());
    r[4..8].copy_from_slice(&100u32.to_be_bytes());
    r[8..10].copy_from_slice(&1u16.to_be_bytes());
    r[10..12].copy_from_slice(&4096u16.to_be_bytes());
    r[12..14].copy_from_slice(&encryption.to_be_bytes());
    r[16..20].copy_from_slice(b"MOBI");
    r[20..24].copy_from_slice(&232u32.to_be_bytes());
    r[24..28].copy_from_slice(&2u32.to_be_bytes());
    r[28..32].copy_from_slice(&65001u32.to_be_bytes());
    r[36..40].copy_from_slice(&version.to_be_bytes());
    r[92..96].copy_from_slice(&0x0809u32.to_be_bytes());
    r[108..112].copy_from_slice(&first_image.to_be_bytes());
    r[128..132].copy_from_slice(&0x40u32.to_be_bytes());
    r.extend_from_slice(&exth(exth_records));
    let name_at = r.len();
    r.extend_from_slice(full_name.as_bytes());
    r.extend_from_slice(&[0, 0]);
    r[84..88].copy_from_slice(&(name_at as u32).to_be_bytes());
    r[88..92].copy_from_slice(&(full_name.len() as u32).to_be_bytes());
    r
}

fn mobi_fixture() -> Vec<u8> {
    let meta = vec![
        (100, b"Lewis Carroll".to_vec()),
        (100, b"John Tenniel".to_vec()),
        (101, b"Macmillan".to_vec()),
        (103, b"<p>A girl &amp; a <b>r</b>abbit &mdash; hole</p>".to_vec()),
        (104, b"9780000000001".to_vec()),
        (105, b"Fantasy".to_vec()),
        (106, b"1865-11-26T00:00:00+00:00".to_vec()),
        (113, b"B000TESTAS".to_vec()),
        (201, 1u32.to_be_bytes().to_vec()),
        (503, "Alice’s Adventures".as_bytes().to_vec()),
        (524, b"en".to_vec()),
    ];
    let r0 = record0(6, 0, 2, &meta, "Alice full name");
    pdb(b"Alice_s_Adventures", b"BOOKMOBI", &[r0, b"text".to_vec(), b"FLIS\0\0\0\x08".to_vec(), png_bytes(4, 6), b"FCIS".to_vec()])
}

#[test]
fn mobi_metadata_and_cover() {
    let path = temp("alice.mobi", &mobi_fixture());
    let info = crate::read(&path, 64).unwrap();
    assert_eq!(value(&info, Field::Title).as_deref(), Some("Alice’s Adventures"));
    assert_eq!(value(&info, Field::Authors).as_deref(), Some("Lewis Carroll, John Tenniel"));
    assert_eq!(value(&info, Field::Publisher).as_deref(), Some("Macmillan"));
    assert_eq!(value(&info, Field::Description).as_deref(), Some("A girl & a rabbit — hole"));
    assert_eq!(value(&info, Field::Isbn).as_deref(), Some("9780000000001"));
    assert_eq!(value(&info, Field::Genre).as_deref(), Some("Fantasy"));
    assert_eq!(value(&info, Field::Published).as_deref(), Some("1865-11-26"));
    assert_eq!(value(&info, Field::Identifier).as_deref(), Some("B000TESTAS"));
    assert_eq!(value(&info, Field::Language).as_deref(), Some("en"));
    assert_eq!(value(&info, Field::Format).as_deref(), Some("MOBI"));
    assert_eq!(value(&info, Field::Compression).as_deref(), Some("PalmDOC"));
    assert_eq!(value(&info, Field::Drm), None);
    let cover = info.cover.unwrap();
    assert_eq!((cover.width, cover.height), (4, 6));
}

#[test]
fn mobi_falls_back_to_full_name_locale_and_first_image() {
    let r0 = record0(6, 2, 1, &[], "Full Name");
    let bytes = pdb(b"short", b"BOOKMOBI", &[r0, b"FLIS".to_vec(), png_bytes(3, 3)]);
    let info = crate::read(&temp("plain.azw", &bytes), 64).unwrap();
    assert_eq!(value(&info, Field::Title).as_deref(), Some("Full Name"));
    assert_eq!(value(&info, Field::Language).as_deref(), Some("en-GB"));
    assert_eq!(value(&info, Field::Drm).as_deref(), Some("Mobipocket"));
    assert!(info.cover.is_some());
}

#[test]
fn kf8_hybrid_and_print_replica_formats() {
    let kf8 = record0(8, 0, NO_INDEX, &[], "KF8");
    let bytes = pdb(b"kf8", b"BOOKMOBI", &[kf8, b"text".to_vec()]);
    let info = crate::read(&temp("book.azw3", &bytes), 0).unwrap();
    assert_eq!(value(&info, Field::Format).as_deref(), Some("KF8 (AZW3)"));
    assert!(info.cover.is_none());

    let mobi6 = record0(6, 0, NO_INDEX, &[(121, 3u32.to_be_bytes().to_vec())], "Hybrid");
    let kf8 = record0(8, 0, 1, &[], "Hybrid");
    let bytes = pdb(b"hybrid", b"BOOKMOBI", &[mobi6, b"text".to_vec(), b"BOUNDARY".to_vec(), kf8, png_bytes(2, 2)]);
    let info = crate::read(&temp("hybrid.mobi", &bytes), 64).unwrap();
    assert_eq!(value(&info, Field::Format).as_deref(), Some("MOBI + KF8"));
    assert!(info.cover.is_some());

    let azw4 = record0(6, 0, NO_INDEX, &[], "Replica");
    let bytes = pdb(b"replica", b"BOOKMOBI", &[azw4, b"text".to_vec(), b"%PDF-1.4 ...".to_vec()]);
    let info = crate::read(&temp("replica.azw4", &bytes), 0).unwrap();
    assert_eq!(value(&info, Field::Format).as_deref(), Some("Print Replica (AZW4)"));
}

#[test]
fn palmdoc_ereader_plucker_and_generic() {
    let mut r0 = vec![0u8; 16];
    r0[0..2].copy_from_slice(&2u16.to_be_bytes());
    let doc = pdb(b"My Notes", b"TEXtREAd", &[r0, b"hello".to_vec()]);
    let info = crate::read(&temp("notes.pdb", &doc), 64).unwrap();
    assert_eq!(value(&info, Field::Title).as_deref(), Some("My Notes"));
    assert_eq!(value(&info, Field::Format).as_deref(), Some("PalmDOC"));
    assert_eq!(value(&info, Field::Compression).as_deref(), Some("PalmDOC"));
    assert!(info.cover.is_none());

    let mut image = b"PNG ".to_vec();
    let mut name = b"cover.png".to_vec();
    name.resize(58, 0);
    image.extend_from_slice(&name);
    image.extend_from_slice(&png_bytes(5, 2));
    let mut other = b"PNG ".to_vec();
    let mut name = b"figure.png".to_vec();
    name.resize(58, 0);
    other.extend_from_slice(&name);
    other.extend_from_slice(&png_bytes(1, 1));
    let reader = pdb(b"Story", b"PNRdPPrs", &[vec![0, 10, 0, 0], other, image]);
    let info = crate::read(&temp("story.pdb", &reader), 64).unwrap();
    assert_eq!(value(&info, Field::Format).as_deref(), Some("eReader"));
    let cover = info.cover.unwrap();
    assert_eq!((cover.width, cover.height), (5, 2));

    let plucker = pdb(b"Site", b"DataPlkr", &[vec![0; 8]]);
    let info = crate::read(&temp("site.pdb", &plucker), 64).unwrap();
    assert_eq!(value(&info, Field::Format).as_deref(), Some("Plucker"));

    let other = pdb(b"Memo", b"DATAmemo", &[vec![0; 8]]);
    let info = crate::read(&temp("memo.pdb", &other), 64).unwrap();
    assert_eq!(value(&info, Field::Format).as_deref(), Some("Palm database (DATA/memo)"));
}

#[test]
fn msvc_program_databases_are_rejected() {
    let mut msf = b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\0\0\0".to_vec();
    msf.extend_from_slice(&[0u8; 0x400]);
    msf[0x20..0x24].copy_from_slice(&0x1000u32.to_le_bytes());
    assert!(crate::read(&temp("app.pdb", &msf), 64).is_none());
    let mut old = b"Microsoft C/C++ program database 2.00\r\n\x1aJG\0\0".to_vec();
    old.resize(0x400, 0);
    assert!(crate::read(&temp("old.pdb", &old), 64).is_none());
    assert!(crate::read(&temp("zero.pdb", &[0u8; 200]), 64).is_none());
}

#[test]
fn truncated_and_corrupt_input_never_panics() {
    let good = mobi_fixture();
    for cut in (0..good.len()).step_by(7) {
        let _ = crate::read(&temp("cut.mobi", &good[..cut]), 32);
    }
    let mut seed = 0x2545_F491u32;
    for round in 0..300 {
        let mut bytes = good.clone();
        for _ in 0..1 + round % 6 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let at = seed as usize % bytes.len();
            bytes[at] ^= (seed >> 8) as u8 | 1;
        }
        let _ = crate::read(&temp("fuzz.mobi", &bytes), 32);
    }
}

#[test]
fn markup_is_stripped_and_dates_trimmed() {
    assert_eq!(tidy_text(&strip_markup("<div>Tom &amp; Jerry&#33; &#x41;&bogus; <i>x</i></div>")), "Tom & Jerry! A&bogus; x");
    assert_eq!(date("2009-10-14T00:00:00+00:00"), "2009-10-14");
    assert_eq!(date("Spring 1999"), "Spring 1999");
}

fn tidy_text(s: &str) -> String {
    crate::tidy(s)
}

#[test]
#[ignore]
fn msvc_pdb_files_on_this_machine_are_rejected() {
    let Ok(targets) = std::fs::read_dir("E:\\cargo-target") else { return };
    let mut checked = 0;
    for target in targets.flatten() {
        let dirs = [target.path().join("debug"), target.path().join("debug").join("deps")];
        for file in dirs.iter().filter_map(|d| std::fs::read_dir(d).ok()).flat_map(|d| d.flatten()).take(5000) {
            let path = file.path();
            if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdb")) {
                assert!(crate::read(&path, 64).is_none(), "{}", path.display());
                checked += 1;
            }
        }
    }
    println!("checked {checked} pdb files");
}

#[test]
#[ignore]
fn sample_from_env() {
    let Ok(path) = std::env::var("FLIT_FILEINFO_SAMPLE") else { return };
    let started = std::time::Instant::now();
    let info = crate::read(std::path::Path::new(&path), 256);
    println!("{:?}", started.elapsed());
    match info {
        Some(info) => {
            for g in &info.groups {
                for (l, v) in &g.rows {
                    println!("{l:?}: {v}");
                }
            }
            println!("cover: {:?}", info.cover.map(|c| (c.width, c.height)));
        }
        None => println!("None"),
    }
}
