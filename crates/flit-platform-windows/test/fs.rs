use super::*;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const SYMLINK: u32 = 0xA000_000C;
const MOUNT_POINT: u32 = 0xA000_0003;
const CLOUD: u32 = 0x9000_001A;
const DEDUP: u32 = 0x8000_0013;

#[test]
fn only_name_surrogate_reparse_points_are_links() {
    let dir = FILE_ATTRIBUTE_DIRECTORY.0 | FILE_ATTRIBUTE_REPARSE_POINT.0;
    assert_eq!(map_attrs(dir, SYMLINK), attr::DIR | attr::LINK);
    assert_eq!(map_attrs(dir, MOUNT_POINT), attr::DIR | attr::LINK);
    assert_eq!(map_attrs(dir, CLOUD), attr::DIR);
    assert_eq!(map_attrs(FILE_ATTRIBUTE_REPARSE_POINT.0, DEDUP), 0);
    assert_eq!(map_attrs(FILE_ATTRIBUTE_REPARSE_POINT.0, SYMLINK), attr::LINK);
    assert_eq!(map_attrs(FILE_ATTRIBUTE_DIRECTORY.0, SYMLINK), attr::DIR, "EaSize is not a reparse tag without the reparse attribute");
    assert_eq!(map_attrs(FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0 | FILE_ATTRIBUTE_READONLY.0, 0), attr::HIDDEN | attr::SYSTEM | attr::READONLY);
}

#[test]
fn cloud_placeholder_states_map_to_their_own_bits() {
    let placeholder = FILE_ATTRIBUTE_REPARSE_POINT.0 | FILE_ATTRIBUTE_SPARSE_FILE.0;
    assert_eq!(map_attrs(placeholder | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_UNPINNED.0, CLOUD), attr::ONLINE_ONLY);
    assert_eq!(map_attrs(FILE_ATTRIBUTE_DIRECTORY.0 | FILE_ATTRIBUTE_REPARSE_POINT.0 | FILE_ATTRIBUTE_RECALL_ON_OPEN.0, CLOUD), attr::DIR | attr::ONLINE_ONLY);
    assert_eq!(map_attrs(placeholder | FILE_ATTRIBUTE_PINNED.0, CLOUD), attr::PINNED);
    assert_eq!(map_attrs(FILE_ATTRIBUTE_OFFLINE.0 | FILE_ATTRIBUTE_ARCHIVE.0, 0), attr::OFFLINE | attr::ARCHIVE_MARK);
    assert_eq!(map_attrs(placeholder, CLOUD), 0, "a hydrated, unpinned file is plainly local");
    assert_ne!(attr::NOT_LOCAL & attr::OFFLINE, 0);
    assert_eq!(attr::NOT_LOCAL & attr::PINNED, 0);
}

#[test]
fn local_files_are_not_reported_as_online_only() {
    let t = Temp::new("not-local");
    std::fs::write(t.0.join("here.txt"), b"x").unwrap();
    let file = FsPath::parse(&t.0.join("here.txt").to_string_lossy()).unwrap();
    assert!(!not_local(&file));
    assert!(!not_local(&file.join(b"missing")));
}

struct Temp(PathBuf);

impl Temp {
    fn new(tag: &str) -> Self {
        let root = crate::test_temp().join(format!("flit-sizes-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self(root)
    }
    fn dir(&self, rel: &str) {
        std::fs::create_dir_all(self.0.join(rel)).unwrap();
    }
    fn file(&self, rel: &str, len: usize) -> u64 {
        std::fs::write(self.0.join(rel), vec![b'x'; len]).unwrap();
        len as u64
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fs_path(p: &Path) -> FsPath {
    FsPath::parse(p.to_str().unwrap()).unwrap()
}

fn junction(link: &Path, target: &Path) -> bool {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("cmd").arg("/c").arg("mklink").arg("/J").arg(link).arg(target).creation_flags(0x0800_0000).output().is_ok_and(|o| o.status.success())
}

struct Listed;

impl Fs for Listed {
    fn read_dir(&self, dir: &FsPath, out: &mut ListingBuilder<'_>) -> Result<(), FsError> {
        NtFs.read_dir(dir, out)
    }
    fn seek_penalty(&self, path: &FsPath) -> Option<bool> {
        NtFs.seek_penalty(path)
    }
}

fn sizes(fs: &impl Fs, dir: &FsPath, items: &[(u32, Vec<u8>)], keep_going: &(dyn Fn() -> bool + Sync)) -> Vec<(u32, u64)> {
    let got = Mutex::new(Vec::new());
    fs.dir_sizes(dir, items, keep_going, &|idx, stats| got.lock().unwrap().push((idx, stats.size)));
    let mut got = got.into_inner().unwrap();
    got.sort();
    got
}

fn items(names: &[&str]) -> Vec<(u32, Vec<u8>)> {
    names.iter().enumerate().map(|(i, n)| (i as u32 * 10, n.as_bytes().to_vec())).collect()
}

#[test]
fn parallel_walk_matches_the_listing_walk_and_skips_junctions() {
    let t = Temp::new("eq");
    t.dir("outside");
    t.file("outside/big", 5000);
    t.dir("items/a/sub");
    let mut a = t.file("items/a/f1", 10) + t.file("items/a/f2", 20) + t.file("items/a/sub/f3", 30);
    let mut chain = String::from("items/a/sub");
    for k in 0..40 {
        chain.push_str(&format!("/d{k}"));
        t.dir(&chain);
        a += t.file(&format!("{chain}/leaf"), k + 1);
    }
    let linked = junction(&t.0.join("items/a/link"), &t.0.join("outside"));
    t.dir("items/b");
    let long = "n".repeat(120);
    let b: u64 = (0..600).map(|k| t.file(&format!("items/b/{long}{k:04}"), k % 7)).sum();
    t.dir("items/c");
    let dir = fs_path(&t.0.join("items"));
    let items = items(&["a", "b", "c", "missing"]);
    let fast = sizes(&NtFs, &dir, &items, &|| true);
    assert_eq!(fast, [(0, a), (10, b), (20, 0), (30, 0)], "junction created: {linked}");
    assert_eq!(fast, sizes(&Listed, &dir, &items, &|| true));
}

#[test]
fn cancelled_walk_stops_early() {
    let t = Temp::new("cancel");
    for a in 0..20 {
        for b in 0..30 {
            t.dir(&format!("tree/a{a}/b{b}"));
        }
    }
    let dir = fs_path(&t.0);
    let items = items(&["tree"]);
    let calls = AtomicUsize::new(0);
    sizes(&NtFs, &dir, &items, &|| calls.fetch_add(1, Ordering::Relaxed) < usize::MAX);
    let full = calls.swap(0, Ordering::Relaxed);
    sizes(&NtFs, &dir, &items, &|| calls.fetch_add(1, Ordering::Relaxed) < 10);
    let cancelled = calls.load(Ordering::Relaxed);
    assert!(cancelled * 4 < full, "{cancelled} checks after cancel vs {full} for the full walk");
}

#[test]
fn listing_a_file_reports_that_it_is_not_a_folder() {
    let t = Temp::new("notdir");
    t.file("plain.txt", 3);
    let mut go = |_: &ListingBuilder<'_>| true;
    let mut b = ListingBuilder::new(flit_core::sort::CaseMode::Insensitive, &mut go);
    let err = NtFs.read_dir(&fs_path(&t.0.join("plain.txt")), &mut b).unwrap_err();
    assert_eq!(err.kind, FsErrorKind::NotADirectory);
    let err = NtFs.read_dir(&fs_path(&t.0.join("missing")), &mut b).unwrap_err();
    assert_eq!(err.kind, FsErrorKind::NotFound);
}

#[test]
fn alternate_data_streams_are_listed_only_on_request() {
    let t = Temp::new("streams");
    t.file("a.txt", 3);
    t.dir("sub");
    std::fs::write(t.0.join("a.txt:meta"), b"12345").unwrap();
    let list = |streams: bool| {
        let mut go = |_: &ListingBuilder<'_>| true;
        let mut b = ListingBuilder::new(flit_core::sort::CaseMode::Insensitive, &mut go).with_streams(streams);
        NtFs.read_dir(&fs_path(&t.0), &mut b).unwrap();
        let l = b.listing;
        let mut out: Vec<(String, u64, bool)> = (0..l.len() as u32).map(|i| (String::from_utf8_lossy(l.name(i)).into_owned(), l.entries[i as usize].size, l.entries[i as usize].attrs & attr::STREAM != 0)).collect();
        out.sort();
        out
    };
    assert_eq!(list(false), [("a.txt".to_owned(), 3, false), ("sub".to_owned(), 0, false)]);
    assert_eq!(list(true), [("a.txt".to_owned(), 3, false), ("a.txt:meta".to_owned(), 5, true), ("sub".to_owned(), 0, false)]);
}

#[test]
fn names_the_file_system_of_a_path() {
    let fs = NtFs.file_system(&FsPath::parse(&crate::test_temp().to_string_lossy()).unwrap()).unwrap();
    assert!(["NTFS", "ReFS", "FAT32", "exFAT"].contains(&fs.as_str()), "{fs}");
}

#[test]
fn directory_query_keeps_the_first_io_error_without_retrying() {
    for failure in [STATUS_IO_DEVICE_ERROR, STATUS_ACCESS_DENIED, STATUS_IO_TIMEOUT] {
        let mut record = DirectoryRecord::Full;
        let mut calls = 0;
        let result = query_records(true, &mut record, |_| {
            calls += 1;
            if calls == 1 {
                failure
            } else {
                STATUS_INVALID_PARAMETER
            }
        });
        assert_eq!(calls, 1);
        assert_eq!(result.unwrap_err(), nt_error(failure));
        assert_eq!(record, DirectoryRecord::Full);
    }
}

#[test]
fn directory_query_retries_unsupported_records_only_on_the_first_compact_read() {
    for failure in [STATUS_INVALID_INFO_CLASS, STATUS_NOT_SUPPORTED, STATUS_INVALID_PARAMETER] {
        let mut record = DirectoryRecord::Full;
        let mut calls = Vec::new();
        let result = query_records(true, &mut record, |kind| {
            calls.push(kind);
            if kind == DirectoryRecord::Full {
                failure
            } else {
                STATUS_SUCCESS
            }
        });
        assert_eq!(result, Ok(true));
        assert_eq!(calls, [DirectoryRecord::Full, DirectoryRecord::WithId]);
        assert_eq!(record, DirectoryRecord::WithId);
        for (first, mut kind) in [(true, DirectoryRecord::WithId), (false, DirectoryRecord::Full)] {
            calls.clear();
            assert!(query_records(first, &mut kind, |current| {
                calls.push(current);
                failure
            })
            .is_err());
            assert_eq!(calls, [kind]);
        }
    }
}

#[test]
fn directory_records_never_deliver_half_a_utf16_unit() {
    let mut buf = [0u64; 16];
    let offset = offset_of!(FILE_FULL_DIR_INFORMATION, FileNameLength);
    buf[offset / 8] = 3 << (8 * (offset % 8));
    let mut delivered = 0;
    for record in [DirectoryRecord::Full, DirectoryRecord::WithId] {
        assert!(each_entry(&buf, size_of_val(&buf), record, &mut |_, _, _, _, _| delivered += 1).is_err());
    }
    assert_eq!(delivered, 0);
}

#[test]
fn directory_records_stop_at_the_returned_byte_count_and_next_header() {
    let mut buf = [0u64; 32];
    let offset = offset_of!(FILE_FULL_DIR_INFORMATION, FileNameLength);
    buf[offset / 8] = 2 << (8 * (offset % 8));
    for (record, header) in [(DirectoryRecord::Full, offset_of!(FILE_FULL_DIR_INFORMATION, FileName)), (DirectoryRecord::WithId, offset_of!(FILE_ID_BOTH_DIR_INFORMATION, FileName))] {
        let mut delivered = 0;
        let mut visit = |_: &[u16], _: Meta, _: u64, _: i64, _: bool| delivered += 1;
        for used in [0, header - 1, header + 1, size_of_val(&buf) + 1] {
            assert!(each_entry(&buf, used, record, &mut visit).is_err());
        }
        for next in [8, 113, 512] {
            buf[0] = next;
            assert!(each_entry(&buf, size_of_val(&buf), record, &mut visit).is_err());
        }
        buf[0] = 0;
        each_entry(&buf, header + 2, record, &mut visit).unwrap();
        assert_eq!(delivered, 1);
    }
}

#[test]
fn compact_and_tagged_directory_records_return_the_same_files_and_metadata() {
    let t = Temp::new("directory-records");
    t.dir("каталог");
    t.file("é😀.txt", 183);
    t.file(".hidden", 17);
    let read = |mut record| {
        let h = Handle(open_dir(&fs_path(&t.0), FILE_LIST_DIRECTORY.0, false).unwrap());
        let mut buf = vec![0; BUFFER / 8];
        let used = query_dir(h.0, &mut buf, true, &mut record).unwrap().unwrap();
        let mut files = std::collections::BTreeMap::new();
        each_entry(&buf, used, record, &mut |name, meta, id, accessed, reparse| {
            assert_eq!(id == 0, record == DirectoryRecord::Full);
            files.insert(String::from_utf16(name).unwrap(), (meta, accessed, reparse));
        })
        .unwrap();
        files
    };
    let compact = read(DirectoryRecord::Full);
    assert_eq!(compact.len(), 3);
    assert_eq!(compact["é😀.txt"].0.size, 183);
    assert_eq!(compact, read(DirectoryRecord::WithId));
}

#[test]
fn directory_read_ahead_keeps_every_entry_once_and_stops_at_the_cancelled_batch() {
    let t = Temp::new("parallel-list");
    let names: Vec<String> = (0..12_000).map(|k| format!("{k} {}.txt", "Длинное имя файла для проверки параллельного чтения ".repeat(3))).collect();
    for (k, n) in names.iter().enumerate() {
        t.file(n, k % 7);
    }
    let dir = fs_path(&t.0);
    let mut calls = 0;
    let mut go = |_: &ListingBuilder<'_>| {
        calls += 1;
        true
    };
    let mut b = ListingBuilder::new(flit_core::sort::CaseMode::Insensitive, &mut go);
    NtFs.read_dir(&dir, &mut b).unwrap();
    let l = &b.listing;
    let mut got: Vec<(String, u64)> = (0..l.len() as u32).map(|i| (String::from_utf8(l.name(i).to_vec()).unwrap(), l.entries[i as usize].size)).collect();
    got.sort();
    let mut want: Vec<(String, u64)> = names.iter().enumerate().map(|(k, n)| (n.clone(), (k % 7) as u64)).collect();
    want.sort();
    assert_eq!(got, want);
    for i in 0..l.len() as u32 {
        let mut key = Vec::new();
        flit_core::sort::encode_key(l.name(i), flit_core::sort::CaseMode::Insensitive, &mut key);
        assert_eq!(b.keys.key(i), key.as_slice());
    }
    let full = b.listing;
    assert!(calls > SERIAL_BUFFERS + READ_AHEAD, "{calls} batches");

    let mut batches = 0;
    let mut stop = |_: &ListingBuilder<'_>| {
        batches += 1;
        batches <= SERIAL_BUFFERS
    };
    let mut b = ListingBuilder::new(flit_core::sort::CaseMode::Insensitive, &mut stop);
    NtFs.read_dir(&dir, &mut b).unwrap();
    assert!(!b.listing.is_empty() && b.listing.len() < full.len());
    assert_eq!(b.listing.names, full.names[..full.entries[b.listing.len()].name_off as usize]);
    drop(b);
    assert_eq!(batches, SERIAL_BUFFERS + 1);
}

#[test]
fn directory_read_ahead_does_not_query_after_cancellation_or_parse_error() {
    for outcome in [Ok(false), Err(fs_error(ERROR_INVALID_DATA))] {
        let reads = AtomicUsize::new(0);
        let expected = outcome.clone().map(|_| true);
        let (consumer, stopped) = std::sync::mpsc::channel::<()>();
        let buffers = (0..2).map(move |i| {
            if i == 1 {
                assert_eq!(stopped.recv_timeout(std::time::Duration::from_secs(5)), Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
            }
            vec![0; 1]
        });
        let result = read_batches(
            buffers,
            |_| {
                reads.fetch_add(1, Ordering::Relaxed);
                Ok(Some(8))
            },
            move |_, _| {
                let _guard = &consumer;
                outcome.clone()
            },
        );
        assert_eq!(result, expected);
        assert_eq!(reads.load(Ordering::Relaxed), 1, "{expected:?}");
    }
}

#[test]
fn directory_read_ahead_defers_the_worker_after_a_short_batch() {
    assert!(!should_read_ahead(SERIAL_BUFFERS - 1, BUFFER));
    assert!(!should_read_ahead(SERIAL_BUFFERS, BUFFER / 2));
    assert!(should_read_ahead(SERIAL_BUFFERS, BUFFER - 128));
    assert!(should_read_ahead(SERIAL_BUFFERS + 1, BUFFER - 128));
}

#[test]
fn directory_read_ahead_propagates_query_errors() {
    let t = Temp::new("read-ahead-error");
    t.file("plain.txt", 3);
    let file = fs_path(&t.0.join("plain.txt"));
    let handle = Handle(open_dir(&file, FILE_LIST_DIRECTORY.0, false).unwrap());
    let mut go = |_: &ListingBuilder<'_>| true;
    let mut b = ListingBuilder::new(flit_core::sort::CaseMode::Insensitive, &mut go);
    assert!(list_ahead(&handle, &file, DirectoryRecord::Full, &mut b).is_err());
    assert!(b.listing.is_empty());
}

#[test]
fn compressed_encrypted_and_archive_attributes_are_kept_for_colour_and_the_attributes_column() {
    assert_eq!(map_attrs(FILE_ATTRIBUTE_COMPRESSED.0, 0), attr::COMPRESSED);
    assert_eq!(map_attrs(FILE_ATTRIBUTE_ENCRYPTED.0 | FILE_ATTRIBUTE_DIRECTORY.0, 0), attr::ENCRYPTED | attr::DIR);
    assert_eq!(map_attrs(FILE_ATTRIBUTE_ARCHIVE.0 | FILE_ATTRIBUTE_READONLY.0, 0), attr::ARCHIVE_MARK | attr::READONLY);
}

#[test]
fn a_junction_a_hard_link_and_a_symbolic_link_report_their_kind_and_target() {
    let t = Temp::new("links");
    t.dir("target");
    t.file("file.txt", 3);
    let linked = junction(&t.0.join("jump"), &t.0.join("target"));
    assert!(linked, "mklink /J failed");
    assert_eq!(link_info(&fs_path(&t.0.join("jump"))), Some(LinkInfo::Junction(Some(fs_path(&t.0.join("target"))))));
    std::fs::hard_link(t.0.join("file.txt"), t.0.join("second.txt")).unwrap();
    assert_eq!(link_info(&fs_path(&t.0.join("file.txt"))), Some(LinkInfo::Hard(2)));
    assert_eq!(link_info(&fs_path(&t.0.join("second.txt"))), Some(LinkInfo::Hard(2)));
    if std::os::windows::fs::symlink_file(r"file.txt", t.0.join("soft.txt")).is_ok() {
        assert_eq!(link_info(&fs_path(&t.0.join("soft.txt"))), Some(LinkInfo::Symbolic(FsPath::parse("file.txt"))));
    }
}

#[test]
fn plain_files_folders_and_missing_paths_are_not_links() {
    let t = Temp::new("nolinks");
    t.dir("folder");
    t.file("one.txt", 1);
    assert_eq!(link_info(&fs_path(&t.0.join("one.txt"))), None);
    assert_eq!(link_info(&fs_path(&t.0.join("folder"))), None);
    assert_eq!(link_info(&fs_path(&t.0.join("missing"))), None);
}

#[test]
fn link_targets_lose_their_verbatim_prefixes() {
    assert_eq!(shown_target(Path::new(r"\\?\C:\Users\x")), FsPath::parse(r"C:\Users\x"));
    assert_eq!(shown_target(Path::new(r"\??\D:\data")), FsPath::parse(r"D:\data"));
    assert_eq!(shown_target(Path::new(r"\\?\UNC\server\share\dir")), FsPath::parse(r"\\server\share\dir"));
    assert_eq!(shown_target(Path::new(r"C:\plain")), FsPath::parse(r"C:\plain"));
}

#[test]
fn large_property_totals_saturate_inside_a_directory() {
    let t = Temp::new("max-scan");
    t.file("x", 1);
    let handle = Handle(open_dir(&fs_path(&t.0), FILE_LIST_DIRECTORY.0, false).unwrap());
    let mut counts = DirStats { size: u64::MAX, ..Default::default() };
    scan(&handle, &|| true, &mut counts, |_| unreachable!()).unwrap();
    assert_eq!(counts, DirStats { size: u64::MAX, files: 1, folders: 0, partial: true });
}

#[test]
fn large_property_totals_saturate_across_subdirectories() {
    let t = Temp::new("max-tree");
    t.file("x", 1);
    let handle = Handle(open_dir(&fs_path(&t.0), FILE_LIST_DIRECTORY.0, false).unwrap());
    let tree = Tree {
        idx: 0,
        bytes: AtomicU64::new(u64::MAX),
        files: AtomicU64::new(0),
        folders: AtomicU64::new(0),
        partial: AtomicBool::new(false),
        open: AtomicUsize::new(1),
        keep_going: &|| true,
        report: &|_, stats| assert_eq!(stats, DirStats { size: u64::MAX, files: 1, folders: 0, partial: true }),
    };
    rayon::scope(|s| tree.visit(s, Some(handle)));
}

#[test]
fn a_failed_size_query_returns_its_ntstatus() {
    let mut counts = DirStats::default();
    let invalid = Handle(HANDLE::default());
    let error = scan(&invalid, &|| true, &mut counts, |_| panic!("invalid directory produced an entry")).unwrap_err();
    assert_eq!(error.code, STATUS_INVALID_HANDLE.0 as u32 as i64);
    assert_eq!(counts, DirStats::default());
    assert!(scan(&invalid, &|| false, &mut counts, |_| unreachable!()).is_ok());
}

#[test]
fn names_too_wide_for_a_listing_are_rejected_after_measuring_wtf8() {
    for (record, header) in [(DirectoryRecord::Full, offset_of!(FILE_FULL_DIR_INFORMATION, FileName)), (DirectoryRecord::WithId, offset_of!(FILE_ID_BOTH_DIR_INFORMATION, FileName))] {
        let units = u16::MAX as usize / 3;
        let mut buf = vec![0u64; (header + (units + 1) * 2).div_ceil(8)];
        let field = offset_of!(FILE_FULL_DIR_INFORMATION, FileNameLength);
        for extra in [0, 1] {
            let len = (units + extra) * 2;
            buf[field / 8] = (len as u64) << (8 * (field % 8));
            for i in 0..units + extra {
                let at = header + i * 2;
                let unit = if i < extra { 97 } else { 0x4e00 };
                let shift = 8 * (at % 8);
                buf[at / 8] = (buf[at / 8] & !(0xffff << shift)) | (unit << shift);
            }
            let mut delivered = 0;
            let result = each_entry(&buf, header + len, record, &mut |_, _, _, _, _| delivered += 1);
            assert_eq!((result.is_ok(), delivered), (extra == 0, usize::from(extra == 0)));
        }
    }
}
