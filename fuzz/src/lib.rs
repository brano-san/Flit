#[path = "../../crates/flit-platform-linux/src/desktop_entry.rs"]
mod desktop;
#[path = "../../crates/flit-platform-linux/src/dirent.rs"]
mod dirent;
#[path = "../../crates/flit/src/link_uri.rs"]
mod link;
#[path = "../../crates/flit-platform-windows/src/mft_record.rs"]
mod mft;
#[path = "../../crates/flit/src/preview/raw_tiff.rs"]
mod tiff;
#[path = "../../crates/flit-platform/src/segment_manifest.rs"]
mod segments;
#[path = "../../crates/flit-platform-linux-gui/src/xbel.rs"]
mod xbel_parser;

use flit_core::git;
use flit_core::preview::{self, Block, Doc, Kind};
use flit_proto::{instance, listing::EntryBatch, provider, transport};
use flit_search::proto::{Message, VERSION as INDEX_VERSION};
use std::hint::black_box;
use std::io::Cursor;

const MAX_FRAME: usize = 64 << 10;

pub fn ntfs(bytes: &[u8]) {
    for record in mft::usn_records(bytes).flatten() {
        black_box((record.frn, record.parent, record.usn, record.time, record.reason, record.attrs, record.name));
    }
    let mut record = bytes.to_vec();
    if mft::fixup(&mut record) {
        black_box(mft::parse_record(&record));
        black_box(mft::data_runs(&record).and_then(mft::runs));
    }
    split_records(bytes);
}

fn split_records(bytes: &[u8]) {
    let [size, step, ..] = *bytes else { return };
    let (size, step) = (usize::from(size).max(1), usize::from(step).max(1));
    let (mut pending, mut joined) = (Vec::new(), Vec::new());
    for part in bytes.to_vec().chunks_mut(step) {
        assert!(mft::feed_records(part, size, &mut pending, |record| {
            assert_eq!(record.len(), size);
            joined.extend_from_slice(record);
            true
        }));
        assert!(pending.len() < size);
    }
    joined.extend_from_slice(&pending);
    assert_eq!(joined, bytes);
}

pub fn transport(bytes: &[u8]) {
    let hello = transport::Hello::new(transport::Protocol::Instance, instance::VERSION);
    let _ = transport::read_hello(&mut Cursor::new(bytes), &hello);
    let mut buffer = Vec::new();
    if let Ok(entries) = transport::read_frame_limited::<_, EntryBatch>(&mut Cursor::new(bytes), &mut buffer, MAX_FRAME) {
        let _ = entries.entries(true).map(|entries| entries.count());
        let mut listing = flit_core::Listing::default();
        if entries.append_to(&mut listing, false).is_ok() {
            assert_eq!(listing.len(), entries.len());
            assert_eq!(listing.names, entries.names);
            for (i, entry) in entries.entries.iter().enumerate() {
                assert_eq!(listing.name(i as u32).len(), entry.name_len as usize);
            }
        } else {
            assert!(listing.is_empty() && listing.names.is_empty());
        }
    }
    let _ = transport::read_frame_limited::<_, instance::Request>(&mut Cursor::new(bytes), &mut buffer, MAX_FRAME);
    let _ = transport::read_frame_limited::<_, instance::Reply>(&mut Cursor::new(bytes), &mut buffer, MAX_FRAME);
}

pub fn snapshot(bytes: &[u8]) {
    round_trip_snapshot(bytes);
    if let Some(sealed) = with_valid_checksum(bytes) {
        round_trip_snapshot(&sealed);
    }
}

fn with_valid_checksum(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut sealed = bytes.to_vec();
    sealed.get_mut(8..12)?.copy_from_slice(&1u32.to_le_bytes());
    let body = sealed.len().checked_sub(8).filter(|&len| len >= 12)?;
    let sum = sealed[..body].iter().fold(0xCBF2_9CE4_8422_2325u64, |hash, &byte| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01B3));
    sealed[body..].copy_from_slice(&sum.to_le_bytes());
    Some(sealed)
}

fn round_trip_snapshot(bytes: &[u8]) {
    use flit_search::snapshot::{load, try_save};
    if let Ok((volume, cp)) = load(bytes) {
        let mut saved = Vec::new();
        assert!(try_save(&volume, cp, &mut saved).is_ok());
        assert!(matches!(load(&saved), Ok((again, checkpoint)) if checkpoint == cp && again.live() == volume.live()));
    }
}

pub fn desktop_ini(bytes: &[u8]) {
    use flit_core::desktop_ini::{parse, FolderKind};
    let info = parse(bytes);
    assert_eq!(FolderKind::from_u8(info.kind as u8), info.kind);
    if let Some(name) = info.name {
        assert!(!name.is_empty() && name.trim() == name);
    }
}

pub fn indexd(bytes: &[u8]) {
    let hello = transport::Hello::new(transport::Protocol::Index, INDEX_VERSION);
    let _ = transport::read_hello(&mut Cursor::new(bytes), &hello);
    let mut buffer = Vec::new();
    if let Ok(Message::Rows { entries, .. }) = transport::read_frame_limited::<_, Message>(&mut Cursor::new(bytes), &mut buffer, MAX_FRAME) {
        let _ = entries.entries(true).map(|entries| entries.count());
        let _ = entries.entries(false).map(|entries| entries.count());
    }
}

pub fn wsl_agent(bytes: &[u8]) {
    let hello = transport::Hello::new(transport::Protocol::Provider, provider::VERSION);
    let _ = transport::read_hello(&mut Cursor::new(bytes), &hello);
    let mut buffer = Vec::new();
    if let Ok(provider::Request::Replay { plan, .. }) = transport::read_frame_limited::<_, provider::Request>(&mut Cursor::new(bytes), &mut buffer, MAX_FRAME) {
        let _ = provider::check_replay(&plan);
    }
    if let Ok(provider::Event::Entries { batch, .. }) = transport::read_frame_limited::<_, provider::Event>(&mut Cursor::new(bytes), &mut buffer, MAX_FRAME) {
        let _ = batch.entries(false).map(|entries| entries.count());
    }
}

pub fn getdents(bytes: &[u8]) {
    let _ = dirent::for_each(bytes, |name, kind, inode| {
        black_box((name, kind, inode));
        true
    });
}

pub fn desktop_entry(bytes: &[u8]) {
    if let Ok(text) = std::str::from_utf8(bytes) {
        black_box(desktop::name(text, "sr_RS.UTF-8@latin", "fr_FR"));
    }
}

pub fn xbel(bytes: &[u8]) {
    for tag in xbel_parser::bookmark_tags(bytes) {
        if let Some(href) = xbel_parser::bookmark_href(tag) {
            black_box(href);
            black_box(xbel_parser::attribute(tag, b"modified").or_else(|| xbel_parser::attribute(tag, b"visited")));
        }
    }
}

pub fn archive_headers(bytes: &[u8]) {
    let _ = black_box(flit_archive::fuzz_archive_headers(bytes));
}

pub fn raw_tiff(bytes: &[u8]) {
    if let Some((orientation, images)) = tiff::locations(&mut Cursor::new(bytes), bytes.len() as u64, || true) {
        assert!((1..=8).contains(&orientation));
        for (offset, len) in images {
            assert!(u64::from(offset) + u64::from(len) <= bytes.len() as u64);
        }
    }
}

pub fn split_crc(bytes: &[u8]) {
    if let Some(manifest) = segments::Manifest::parse(&segments::decode_manifest(bytes, |_| None)) {
        let round_trip = segments::Manifest::parse(&manifest.render()).map(|parsed| (parsed.file, parsed.len, parsed.checksum));
        assert_eq!(round_trip, Some((manifest.file, manifest.len, manifest.checksum)));
    }
}

pub fn git_porcelain(bytes: &[u8]) {
    black_box(git::parse_tracking(bytes));
    black_box(git::parse_status(bytes, b""));
    black_box(git::parse_status(bytes, b"src/"));
}

pub fn flit_link(bytes: &[u8]) {
    if let Ok(uri) = std::str::from_utf8(bytes) {
        black_box(link::parse(uri, true, &|_| true));
        black_box(link::parse(uri, false, &|_| true));
    }
}

pub fn preview_json(bytes: &[u8]) {
    for ext in [b"json".as_slice(), b"jsonc", b"jsonl"] {
        let Ok(tree) = preview::json::parse(bytes, ext, || true) else { continue };
        let data = tree.data;
        assert_eq!(tree.visible.first(), Some(&0));
        let mut visible = tree.visible.into_iter();
        for (i, node) in data.nodes.iter().enumerate() {
            let id = i as u32;
            if node.depth <= 2 {
                assert_eq!(visible.next(), Some(id));
            }
            if id != 0 {
                assert!(node.parent < id && data.contains_descendant(node.parent, id));
                assert_eq!(node.depth, data.nodes[node.parent as usize].depth + 1);
            }
            black_box((data.label(id), data.value(id), data.display(id)));
        }
        assert!(visible.next().is_none());
    }
}

fn check_doc(doc: Doc) {
    for run in &doc.runs {
        black_box(doc.run_text(run));
    }
    for para in &doc.paras {
        assert!(para.runs.start <= para.runs.end && para.runs.end as usize <= doc.runs.len());
        if let Block::Table(index) = para.block {
            assert!(index < doc.tables.len());
        }
    }
    for cell in doc.tables.iter().flat_map(|table| &table.rows).flatten() {
        assert!(cell.start <= cell.end && cell.end as usize <= doc.runs.len());
    }
    for (range, _) in doc.links {
        assert!(doc.text.get(range.start as usize..range.end as usize).is_some());
    }
}

pub fn preview_html(bytes: &[u8]) {
    for source in [false, true] {
        if let Some(doc) = preview::html::build(bytes, source, || true) {
            assert!(doc.html.is_some());
            check_doc(doc);
        }
    }
}

pub fn preview_text(bytes: &[u8]) {
    check_doc(preview::build(Kind::Markdown, bytes));
    check_doc(preview::build(Kind::Rtf, bytes));
    check_doc(preview::build_file(Kind::Text, b"csv", bytes));
    check_doc(preview::build_file(Kind::Text, b"tsv", bytes));
}

#[cfg(test)]
#[path = "../test/corpus.rs"]
mod tests;
