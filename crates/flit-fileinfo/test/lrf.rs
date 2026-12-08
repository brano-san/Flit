use super::*;
use crate::{Info, Label};
use flate2::write::ZlibEncoder;
use flate2::Compression;
use std::io::Write;
use std::path::PathBuf;

fn temp(name: &str, bytes: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("flit-fileinfo-lrf-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

fn value(info: &Info, field: Field) -> Option<String> {
    info.groups.iter().flat_map(|g| g.rows.iter()).find(|(l, _)| *l == Label::Field(field)).map(|(_, v)| v.clone())
}

const XML: &str = r#"<?xml version="1.0" encoding="UTF-16" ?>
<Info version="1.1">
<BookInfo>
<Title reading="カガミ">鏡の国</Title>
<Author reading="">Lewis Carroll</Author>
<BookID>FB0123456</BookID>
<Publisher>Sony &amp; Co</Publisher>
<Label>Classics</Label>
<Category>Fiction</Category>
<Classification>Fantasy</Classification>
<FreeText>A &lt;b&gt;dream&lt;/b&gt;</FreeText>
</BookInfo>
<DocInfo>
<Cover/>
<Language>ja</Language>
<Creator>BBeB Maker</Creator>
<CreationDate>2007-11-18</CreationDate>
<Page>212</Page>
</DocInfo>
</Info>"#;

fn png_bytes(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, w, h);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&vec![90u8; (w * h * 3) as usize]).unwrap();
    }
    out
}

fn bmp_bytes(w: u32, h: u32) -> Vec<u8> {
    let stride = (w * 3).div_ceil(4) * 4;
    let mut out = b"BM".to_vec();
    out.extend_from_slice(&(54 + stride * h).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    for y in 0..h {
        for _ in 0..w {
            out.extend_from_slice(&[10, 20, if y == 0 { 200 } else { 30 }]);
        }
        out.resize(out.len() + (stride - w * 3) as usize, 0);
    }
    out
}

fn lrf_fixture(version: u16, thumbnail: &[u8]) -> Vec<u8> {
    let mut utf16 = vec![0xFF, 0xFE];
    for unit in XML.encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&utf16).unwrap();
    let packed = encoder.finish().unwrap();
    let mut out = vec![0u8; 0x54];
    out[..8].copy_from_slice(b"L\0R\0F\0\0\0");
    out[8..10].copy_from_slice(&version.to_le_bytes());
    out[0x4C..0x4E].copy_from_slice(&((packed.len() + 4) as u16).to_le_bytes());
    out[0x4E..0x50].copy_from_slice(&0x11u16.to_le_bytes());
    out[0x50..0x54].copy_from_slice(&(thumbnail.len() as u32).to_le_bytes());
    out.extend_from_slice(&(utf16.len() as u32).to_le_bytes());
    out.extend_from_slice(&packed);
    out.extend_from_slice(thumbnail);
    out.extend_from_slice(&[0u8; 64]);
    out
}

#[test]
fn lrf_info_and_thumbnail() {
    let png = png_bytes(6, 8);
    let info = crate::read(&temp("book.lrf", &lrf_fixture(1000, &png)), 64).unwrap();
    assert_eq!(value(&info, Field::Title).as_deref(), Some("鏡の国 (カガミ)"));
    assert_eq!(value(&info, Field::Authors).as_deref(), Some("Lewis Carroll"));
    assert_eq!(value(&info, Field::Identifier).as_deref(), Some("FB0123456"));
    assert_eq!(value(&info, Field::Publisher).as_deref(), Some("Sony & Co"));
    assert_eq!(value(&info, Field::Genre).as_deref(), Some("Fiction, Fantasy"));
    assert_eq!(value(&info, Field::Description).as_deref(), Some("A dream"));
    assert_eq!(value(&info, Field::Language).as_deref(), Some("ja"));
    assert_eq!(value(&info, Field::Producer).as_deref(), Some("BBeB Maker"));
    assert_eq!(value(&info, Field::Published).as_deref(), Some("2007-11-18"));
    assert_eq!(value(&info, Field::Pages).as_deref(), Some("212"));
    assert_eq!(value(&info, Field::Format).as_deref(), Some("Sony BBeB (LRF)"));
    let cover = info.cover.unwrap();
    assert_eq!((cover.width, cover.height), (6, 8));
}

#[test]
fn lrf_bmp_thumbnail_and_old_versions() {
    let info = crate::read(&temp("bmp.lrf", &lrf_fixture(1000, &bmp_bytes(3, 2))), 64).unwrap();
    let cover = info.cover.unwrap();
    assert_eq!((cover.width, cover.height), (3, 2));
    assert_eq!(&cover.rgba[..4], &[30, 20, 10, 255]);
    assert_eq!(&cover.rgba[12..16], &[200, 20, 10, 255]);
    let info = crate::read(&temp("old.lrf", &lrf_fixture(700, &bmp_bytes(3, 2))), 64).unwrap();
    assert!(info.cover.is_none());
    assert_eq!(value(&info, Field::Title).as_deref(), Some("鏡の国 (カガミ)"));
}

#[test]
fn lrf_without_thumbnail() {
    let info = crate::read(&temp("bare.lrf", &lrf_fixture(1000, &[])), 64).unwrap();
    assert!(info.cover.is_none());
    assert_eq!(value(&info, Field::Authors).as_deref(), Some("Lewis Carroll"));
}

#[test]
fn truncated_and_corrupt_lrf_never_panics() {
    let good = lrf_fixture(1000, &bmp_bytes(5, 5));
    for cut in (0..good.len()).step_by(5) {
        let _ = crate::read(&temp("cut.lrf", &good[..cut]), 32);
    }
    let mut seed = 0x1234_5679u32;
    for round in 0..300 {
        let mut bytes = good.clone();
        for _ in 0..1 + round % 4 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let at = seed as usize % bytes.len();
            bytes[at] ^= (seed >> 8) as u8 | 1;
        }
        let _ = crate::read(&temp("fuzz.lrf", &bytes), 32);
    }
    assert!(crate::read(&temp("linker.lrf", b"/OUT:app.exe\r\n/DEBUG\r\n"), 32).is_none());
}

#[test]
fn bmp_rejects_absurd_headers() {
    let mut huge = bmp_bytes(2, 2);
    huge[18..22].copy_from_slice(&100_000i32.to_le_bytes());
    huge[22..26].copy_from_slice(&100_000i32.to_le_bytes());
    assert!(bmp(&huge).is_none());
    let mut short = bmp_bytes(4, 4);
    short.truncate(60);
    assert!(bmp(&short).is_none());
}
