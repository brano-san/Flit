use super::palm::le32;
use crate::{read_at, Field, Found, Section};
use std::fs::File;
use std::path::Path;

const MAGIC: &[u8] = b"ITOLITLS";
const PRIMARY_LEN: usize = 0x28;
const PIECE_LEN: usize = 16;
const MAX_PIECES: usize = 16;
const MAX_HEADER_LEN: usize = 0x1000;
const DIRECTORY_PIECE: usize = 1;
const MAX_DIRECTORY_BYTES: u64 = 16 << 20;
const OWNER_EXCLUSIVE: &[u8] = b"\x18/DRMStorage/Licenses/EUL";
const INSCRIBED: &[u8] = b"\x18/DRMStorage/DRMBookplate";

pub(super) fn read(file: &mut File, _path: &Path) -> Option<Found> {
    let len = file.metadata().ok()?.len();
    let head = read_at(file, 0, PRIMARY_LEN)?;
    if !head.starts_with(MAGIC) || le32(&head, 8)? != 1 {
        return None;
    }
    let header_len = usize::try_from(le32(&head, 12)?).ok()?;
    let pieces = usize::try_from(le32(&head, 16)?).ok()?;
    if !(PRIMARY_LEN..=MAX_HEADER_LEN).contains(&header_len) || !(DIRECTORY_PIECE + 1..=MAX_PIECES).contains(&pieces) {
        return None;
    }
    let table = read_at(file, header_len as u64, pieces * PIECE_LEN)?;
    let piece = table.get(DIRECTORY_PIECE * PIECE_LEN..(DIRECTORY_PIECE + 1) * PIECE_LEN)?;
    let (offset, offset_high, size, size_high) = (le32(piece, 0)?, le32(piece, 4)?, le32(piece, 8)?, le32(piece, 12)?);
    if offset_high != 0 || size_high != 0 || u64::from(offset) + u64::from(size) > len || size < 4 {
        return None;
    }
    let directory = read_at(file, u64::from(offset), usize::try_from(u64::from(size).min(MAX_DIRECTORY_BYTES)).ok()?)?;
    if !directory.starts_with(b"IFCM") {
        return None;
    }
    let mut found = Found::default();
    found.field(Section::Book, Field::Format, "Microsoft Reader (LIT)");
    let has = |name: &[u8]| directory.windows(name.len()).any(|w| w == name);
    if has(OWNER_EXCLUSIVE) {
        found.field(Section::Book, Field::Drm, "Microsoft Reader (owner exclusive)");
    } else if has(INSCRIBED) {
        found.field(Section::Book, Field::Drm, "Microsoft Reader (inscribed)");
    }
    Some(found)
}

#[cfg(test)]
#[path = "../../test/lit.rs"]
mod tests;
