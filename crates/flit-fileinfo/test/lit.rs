use super::*;
use crate::{Info, Label};
use std::path::PathBuf;

fn temp(name: &str, bytes: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("flit-fileinfo-lit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

fn value(info: &Info, field: Field) -> Option<String> {
    info.groups.iter().flat_map(|g| g.rows.iter()).find(|(l, _)| *l == Label::Field(field)).map(|(_, v)| v.clone())
}

fn entry(name: &str, section: u8, offset: u8, len: u8) -> Vec<u8> {
    let mut out = vec![name.len() as u8];
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(&[section, offset, len]);
    out
}

fn lit_fixture(names: &[&str]) -> Vec<u8> {
    let mut chunk = b"AOLL".to_vec();
    chunk.resize(48, 0);
    for name in names {
        chunk.extend(entry(name, 0, 0, 10));
    }
    chunk.resize(0x2000, 0);
    let mut directory = b"IFCM".to_vec();
    directory.extend_from_slice(&1u32.to_le_bytes());
    directory.extend_from_slice(&0x2000u32.to_le_bytes());
    directory.resize(32, 0);
    directory.extend(chunk);
    let pieces = 5u32;
    let header_len = 0x28u32;
    let directory_at = header_len + pieces * 16 + 0x98;
    let mut out = b"ITOLITLS".to_vec();
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&header_len.to_le_bytes());
    out.extend_from_slice(&pieces.to_le_bytes());
    out.extend_from_slice(&0x98u32.to_le_bytes());
    out.resize(header_len as usize, 0);
    for piece in 0..pieces {
        let (offset, size) = if piece == 1 { (directory_at, directory.len() as u32) } else { (0, 0) };
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
    }
    out.resize(directory_at as usize, 0);
    out.extend(directory);
    out
}

#[test]
fn lit_format_and_drm_levels() {
    let plain = lit_fixture(&["/", "/meta", "/DRMStorage/DRMSealed"]);
    let info = crate::read(&temp("plain.lit", &plain), 64).unwrap();
    assert_eq!(value(&info, Field::Format).as_deref(), Some("Microsoft Reader (LIT)"));
    assert_eq!(value(&info, Field::Drm), None);
    assert!(info.cover.is_none());
    let inscribed = lit_fixture(&["/meta", "/DRMStorage/DRMBookplate"]);
    let info = crate::read(&temp("inscribed.lit", &inscribed), 64).unwrap();
    assert_eq!(value(&info, Field::Drm).as_deref(), Some("Microsoft Reader (inscribed)"));
    let owned = lit_fixture(&["/meta", "/DRMStorage/DRMBookplate", "/DRMStorage/Licenses/EUL"]);
    let info = crate::read(&temp("owned.lit", &owned), 64).unwrap();
    assert_eq!(value(&info, Field::Drm).as_deref(), Some("Microsoft Reader (owner exclusive)"));
}

#[test]
fn truncated_and_corrupt_lit_never_panics() {
    let good = lit_fixture(&["/meta", "/DRMStorage/DRMBookplate"]);
    for cut in (0..good.len()).step_by(11) {
        let _ = crate::read(&temp("cut.lit", &good[..cut]), 0);
    }
    let mut seed = 0x0BAD_F00Du32;
    for round in 0..300 {
        let mut bytes = good.clone();
        for _ in 0..1 + round % 4 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let at = seed as usize % 0x200;
            bytes[at] ^= (seed >> 8) as u8 | 1;
        }
        let _ = crate::read(&temp("fuzz.lit", &bytes), 0);
    }
    assert!(crate::read(&temp("notes.lit", b"@code\nfn main() {}\n@end\n"), 0).is_none());
}
