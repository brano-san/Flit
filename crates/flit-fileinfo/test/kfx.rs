use super::*;
use crate::{Info, Label};
use std::io::Write;
use std::path::PathBuf;

fn temp(name: &str, bytes: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("flit-fileinfo-kfx-{}", std::process::id()));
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
        writer.write_image_data(&(0..w * h * 3).map(|i| (i * 37 % 251) as u8).collect::<Vec<u8>>()).unwrap();
    }
    out
}

fn varuint(mut v: u64) -> Vec<u8> {
    let mut out = vec![(v & 0x7F) as u8 | 0x80];
    v >>= 7;
    while v > 0 {
        out.insert(0, (v & 0x7F) as u8);
        v >>= 7;
    }
    out
}

fn typed(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    if body.len() < 14 {
        out.push(kind << 4 | body.len() as u8);
    } else {
        out.push(kind << 4 | 14);
        out.extend(varuint(body.len() as u64));
    }
    out.extend_from_slice(body);
    out
}

fn magnitude(v: u64) -> Vec<u8> {
    let bytes = v.to_be_bytes();
    let skip = bytes.iter().take_while(|&&b| b == 0).count();
    bytes[skip..].to_vec()
}

fn int(v: u64) -> Vec<u8> {
    typed(2, &magnitude(v))
}

fn sym(v: u64) -> Vec<u8> {
    typed(7, &magnitude(v))
}

fn string(s: &str) -> Vec<u8> {
    typed(8, s.as_bytes())
}

fn list(items: &[Vec<u8>]) -> Vec<u8> {
    typed(11, &items.concat())
}

fn structure(fields: &[(u64, Vec<u8>)]) -> Vec<u8> {
    let body: Vec<u8> = fields.iter().flat_map(|(k, v)| [varuint(*k), v.clone()].concat()).collect();
    typed(13, &body)
}

fn annotated(annotations: &[u64], value: &[u8]) -> Vec<u8> {
    let ids: Vec<u8> = annotations.iter().flat_map(|a| varuint(*a)).collect();
    let mut body = varuint(ids.len() as u64);
    body.extend(ids);
    body.extend_from_slice(value);
    typed(14, &body)
}

fn doc(value: &[u8]) -> Vec<u8> {
    [BVM.to_vec(), value.to_vec()].concat()
}

fn entity(payload: &[u8]) -> Vec<u8> {
    let header = doc(&structure(&[]));
    let mut out = b"ENTY".to_vec();
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&((10 + header.len()) as u32).to_le_bytes());
    out.extend(header);
    out.extend_from_slice(payload);
    out
}

fn kv(key: &str, value: Vec<u8>) -> Vec<u8> {
    structure(&[(492, string(key)), (307, value)])
}

fn container(with_symbols: bool) -> Vec<u8> {
    let metadata = doc(&structure(&[(
        491,
        list(&[structure(&[
            (495, string("kindle_title_metadata")),
            (
                258,
                list(&[
                    kv("title", string("Dune")),
                    kv("author", string("Frank Herbert")),
                    kv("author", string("Brian Herbert")),
                    kv("language", string("en-US")),
                    kv("publisher", string("Ace")),
                    kv("ASIN", string("B00TESTKFX")),
                    kv("issue_date", string("1965-08-01")),
                    kv("description", string("<p>Spice &amp; sand</p>")),
                    kv("cover_image", sym(810)),
                ]),
            ),
        ])]),
    )]));
    let resource = doc(&structure(&[(175, sym(810)), (165, string("resource/rsrc1"))]));
    let entities: Vec<(u32, u32, Vec<u8>)> =
        vec![(900, 490, entity(&metadata)), (810, 164, entity(&resource)), (811, 417, entity(&png_bytes(4, 4))), (812, 417, entity(&png_bytes(9, 9))), (813, 417, entity(b"not an image at all, quite long to be the largest raw media entity of this container"))];
    let symbols = doc(&annotated(&[3], &structure(&[(6, list(&[structure(&[(4, string("YJ_symbols")), (5, int(10)), (8, int(800))])])), (7, list(&[string("cover_rsrc"), string("resource/rsrc1")]))])));
    let index_offset = 18u64;
    let index_len = (entities.len() * 24) as u64;
    let symbols_offset = index_offset + index_len;
    let info_offset = symbols_offset + symbols.len() as u64;
    let mut info_fields = vec![(409, string("CR!TEST")), (413, int(index_offset)), (414, int(index_len))];
    if with_symbols {
        info_fields.push((415, int(symbols_offset)));
        info_fields.push((416, int(symbols.len() as u64)));
    }
    let info = doc(&structure(&info_fields));
    let header_len = info_offset + info.len() as u64;
    let mut out = b"CONT".to_vec();
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&(header_len as u32).to_le_bytes());
    out.extend_from_slice(&(info_offset as u32).to_le_bytes());
    out.extend_from_slice(&(info.len() as u32).to_le_bytes());
    let mut offset = 0u64;
    for (id, kind, bytes) in &entities {
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        offset += bytes.len() as u64;
    }
    out.extend(symbols);
    out.extend(info);
    for (_, _, bytes) in entities {
        out.extend(bytes);
    }
    out
}

#[test]
fn kfx_metadata_and_named_cover() {
    let info = crate::read(&temp("dune.kfx", &container(true)), 64).unwrap();
    assert_eq!(value(&info, Field::Title).as_deref(), Some("Dune"));
    assert_eq!(value(&info, Field::Authors).as_deref(), Some("Frank Herbert, Brian Herbert"));
    assert_eq!(value(&info, Field::Language).as_deref(), Some("en-US"));
    assert_eq!(value(&info, Field::Publisher).as_deref(), Some("Ace"));
    assert_eq!(value(&info, Field::Identifier).as_deref(), Some("B00TESTKFX"));
    assert_eq!(value(&info, Field::Published).as_deref(), Some("1965-08-01"));
    assert_eq!(value(&info, Field::Description).as_deref(), Some("Spice & sand"));
    assert_eq!(value(&info, Field::Format).as_deref(), Some("KFX"));
    assert_eq!(value(&info, Field::Drm), None);
    let cover = info.cover.unwrap();
    assert_eq!((cover.width, cover.height), (4, 4));
}

#[test]
fn kfx_without_symbols_uses_the_largest_image_and_azw_delegates() {
    let info = crate::read(&temp("dune.azw", &container(false)), 64).unwrap();
    assert_eq!(value(&info, Field::Title).as_deref(), Some("Dune"));
    let cover = info.cover.unwrap();
    assert_eq!((cover.width, cover.height), (9, 9));
}

#[test]
fn kfx_drm_and_zip() {
    let mut drm = b"\xEADRMION\xEE".to_vec();
    drm.extend_from_slice(&[7u8; 64]);
    let info = crate::read(&temp("locked.azw", &drm), 64).unwrap();
    assert_eq!(value(&info, Field::Format).as_deref(), Some("KFX (DRM)"));
    assert!(value(&info, Field::Drm).is_some());

    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("book.kfx", options).unwrap();
        zip.write_all(&container(true)).unwrap();
        zip.start_file("book.kfx-res", options).unwrap();
        zip.write_all(b"other").unwrap();
        zip.finish().unwrap();
    }
    let info = crate::read(&temp("zipped.azw", buf.get_ref()), 64).unwrap();
    assert_eq!(value(&info, Field::Title).as_deref(), Some("Dune"));
    assert!(info.cover.is_some());
}

#[test]
fn truncated_and_corrupt_kfx_never_panics() {
    let good = container(true);
    for cut in (0..good.len()).step_by(3) {
        let _ = crate::read(&temp("cut.kfx", &good[..cut]), 16);
    }
    let mut seed = 0xDEAD_BEEFu32;
    for round in 0..400 {
        let mut bytes = good.clone();
        for _ in 0..1 + round % 4 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let at = 4 + seed as usize % (bytes.len() - 4);
            bytes[at] ^= (seed >> 8) as u8 | 1;
        }
        let _ = crate::read(&temp("fuzz.kfx", &bytes), 16);
    }
    assert!(crate::read(&temp("shader.kfx", b"technique main { pass p0 {} }"), 16).is_none());
}

#[test]
fn ion_reader_handles_deep_and_bogus_input() {
    let mut nested = string("x");
    for _ in 0..100 {
        nested = list(&[nested]);
    }
    assert!(Ion::document(&doc(&nested)).is_none());
    assert!(Ion::document(&[0xEE, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]).is_none());
    assert_eq!(Ion::document(&doc(&int(5))), Some(Ion::Int(5)));
}
