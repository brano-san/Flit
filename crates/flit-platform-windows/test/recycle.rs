use super::*;
use flit_core::listing::Entry;
use std::path::PathBuf;
use windows::Win32::Storage::FileSystem::{SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY};

pub(crate) struct FakeBin {
    top: PathBuf,
    pub root: PathBuf,
}

impl FakeBin {
    pub fn new(tag: &str) -> Self {
        let top = crate::test_temp().join(format!("flit-bin-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let root = top.join(r"$Recycle.Bin\S-1-5-21-0-0-0-1001");
        std::fs::create_dir_all(&root).unwrap();
        Self { top, root }
    }

    pub fn path(&self) -> FsPath {
        FsPath::parse(self.root.to_str().unwrap()).unwrap()
    }

    pub fn recycle(&self, id: &str, original: &str, version: u64, dir: bool) -> FsPath {
        let payload = self.root.join(format!("$R{id}"));
        if dir {
            std::fs::create_dir_all(payload.join("inner")).unwrap();
            std::fs::write(payload.join(r"inner\f.txt"), b"x").unwrap();
        } else {
            std::fs::write(&payload, b"payload").unwrap();
        }
        std::fs::write(self.root.join(format!("$I{id}")), info_bytes(version, 7, 1000, original)).unwrap();
        FsPath::parse(payload.to_str().unwrap()).unwrap()
    }

    pub fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&self.root).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }
}

impl Drop for FakeBin {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.top);
    }
}

pub(crate) fn info_bytes(version: u64, size: u64, deleted: i64, path: &str) -> Vec<u8> {
    let mut units: Vec<u16> = path.encode_utf16().collect();
    let mut b: Vec<u8> = [version.to_le_bytes(), size.to_le_bytes(), deleted.to_le_bytes()].concat();
    if version == 1 {
        units.resize(V1_PATH_UNITS, 0);
    } else {
        units.push(0);
        b.extend((units.len() as u32).to_le_bytes());
    }
    b.extend(units.iter().flat_map(|c| c.to_le_bytes()));
    b
}

fn set_attrs(p: &std::path::Path, attrs: u32) {
    let w: Vec<u16> = p.to_str().unwrap().encode_utf16().chain(Some(0)).collect();
    unsafe { SetFileAttributesW(PCWSTR(w.as_ptr()), windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(attrs)) }.unwrap();
}

fn listed(roots: &[FsPath]) -> Listing {
    let mut go = |_: &ListingBuilder<'_>| true;
    let mut b = ListingBuilder::new(CaseMode::Insensitive, &mut go);
    list(roots, &mut b).unwrap();
    b.listing
}

fn find<'a>(l: &'a Listing, name: &str) -> (u32, &'a Entry) {
    let i = (0..l.len() as u32).find(|&i| l.name(i) == name.as_bytes()).unwrap_or_else(|| panic!("{name} is not listed"));
    (i, &l.entries[i as usize])
}

#[test]
fn info_files_of_both_versions_are_parsed() {
    let long = format!(r"C:\{}\отчёт.txt", "d".repeat(400));
    for (version, path) in [(1, r"C:\Users\me\a.txt"), (2, r"C:\Users\me\a.txt"), (2, long.as_str())] {
        let info = parse_info(&info_bytes(version, 42, -5, path)).unwrap();
        assert_eq!((info.size, info.deleted, String::from_utf16(&info.path).unwrap()), (42, -5, path.to_owned()), "v{version}");
    }
    let v2 = info_bytes(2, 1, 1, r"C:\x");
    assert!(parse_info(&v2[..v2.len() - 4]).is_none(), "a v2 path shorter than its length is rejected");
    assert!(parse_info(&info_bytes(3, 1, 1, r"C:\x")).is_none());
    assert!(parse_info(&info_bytes(1, 1, 1, "")).is_none());
    assert!(parse_info(&v2[..20]).is_none());
}

#[test]
fn payloads_are_paired_with_their_info_files() {
    let p = |s: &str| FsPath::parse(s).unwrap();
    assert_eq!(info_file(&p(r"C:\$Recycle.Bin\S-1\$RAB12CD.txt")), Some(p(r"C:\$Recycle.Bin\S-1\$IAB12CD.txt")));
    assert_eq!(info_file(&p(r"C:\temp\S-1\$RAB12CD.txt")), None);
    assert_eq!(info_file(&p(r"C:\$Recycle.Bin\S-1\notes.txt")), None);
}

#[test]
fn every_fixed_drive_has_a_bin_root_for_the_current_user() {
    let sid = user_sid().unwrap();
    let roots = roots();
    let system = std::env::var("SystemDrive").unwrap();
    assert!(roots.iter().any(|r| r.as_bytes().starts_with(system.as_bytes())), "{roots:?}");
    for r in &roots {
        assert_eq!(r.file_name(), sid.as_bytes());
        assert!(r.parent().unwrap().file_name().eq_ignore_ascii_case(BIN_FOLDER));
    }
}

#[test]
fn a_fake_bin_lists_original_names_locations_dates_and_sizes() {
    let bin = FakeBin::new("list");
    let report = bin.recycle("AB12CD.txt", r"C:\Users\me\Документы\отчёт.txt", 2, false);
    bin.recycle("000001", r"D:\old", 1, true);
    bin.recycle("ZZ.log", r"E:\root.log", 2, false);
    std::fs::write(bin.root.join("$IORPHAN.txt"), info_bytes(2, 1, 1, r"C:\gone.txt")).unwrap();
    std::fs::write(bin.root.join("$RLONELY"), b"").unwrap();
    std::fs::write(bin.root.join("$IBROKEN"), b"junk").unwrap();
    std::fs::write(bin.root.join("$RBROKEN"), b"").unwrap();
    std::fs::write(bin.root.join("desktop.ini"), b"").unwrap();
    set_attrs(&bin.root.join("$RAB12CD.txt"), FILE_ATTRIBUTE_HIDDEN.0);
    let missing = FsPath::parse(r"C:\no-such-flit-dir\$Recycle.Bin\S-1").unwrap();
    let l = listed(&[missing, bin.path()]);
    assert_eq!(l.len(), 3);
    assert_eq!(count(&[bin.path()]), 3);
    let (i, e) = find(&l, "отчёт.txt");
    assert_eq!((e.size, e.modified, e.is_dir()), (7, 1000, false));
    assert_eq!(e.attrs & (attr::HIDDEN | attr::SIZE_KNOWN), attr::SIZE_KNOWN, "a hidden item still shows in the bin");
    assert_eq!(bin::recycled(&l, i), Some(report));
    assert_eq!(bin::origin(&l, i), r"C:\Users\me\Документы".as_bytes());
    assert_eq!(l.ext(i), b"txt");
    let (i, e) = find(&l, "old");
    assert!(e.is_dir());
    assert_eq!(bin::origin(&l, i), br"D:\");
    let (i, _) = find(&l, "root.log");
    assert_eq!(bin::original(&l, i), FsPath::parse(r"E:\root.log"));
}

#[test]
fn purging_removes_payload_and_info_and_refuses_paths_outside_a_bin() {
    let bin = FakeBin::new("purge");
    let file = bin.recycle("F1.txt", r"C:\a\f.txt", 2, false);
    let dir = bin.recycle("D1", r"C:\a\d", 2, true);
    bin.recycle("KEEP.txt", r"C:\a\keep.txt", 2, false);
    set_attrs(&bin.root.join("$RF1.txt"), FILE_ATTRIBUTE_READONLY.0);
    set_attrs(&bin.root.join(r"$RD1\inner\f.txt"), FILE_ATTRIBUTE_READONLY.0);
    let original = |s: &str| FsPath::parse(s).unwrap();
    let out = purge(&[(file.clone(), original(r"C:\a\f.txt")), (dir.clone(), original(r"C:\a\d"))]);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.items.len(), 2);
    assert_eq!(bin.names(), ["$IKEEP.txt", "$RKEEP.txt"]);

    let outside = bin.top.join("$Rplain.txt");
    std::fs::write(&outside, b"mine").unwrap();
    let outside = FsPath::parse(outside.to_str().unwrap()).unwrap();
    let out = purge(&[(outside.clone(), outside.clone())]);
    assert!(out.error.is_some() && out.items.is_empty());
    assert!(bin.top.join("$Rplain.txt").exists(), "nothing outside a bin is ever deleted");
}

#[test]
fn files_are_recycled_directly_in_the_shell_format_and_folders_are_left_to_the_shell() {
    let bin = FakeBin::new("direct");
    let src = bin.top.join("src");
    std::fs::create_dir_all(src.join("folder")).unwrap();
    let file = |name: &str, body: &[u8]| {
        std::fs::write(src.join(name), body).unwrap();
        FsPath::parse(src.join(name).to_str().unwrap()).unwrap()
    };
    let photos: Vec<FsPath> = (0..300).map(|k| file(&format!("IMG_{k:04}.jpg"), b"jpeg")).collect();
    let (plain, folder) = (file("README", b"12345"), FsPath::parse(src.join("folder").to_str().unwrap()).unwrap());
    let (mut budget, mut seed) = (u64::MAX, 7);
    let started = std::time::Instant::now();
    let recycled: Vec<FsPath> = photos.iter().chain([&plain]).map(|p| recycle_into(&bin.path(), p, &mut budget, &mut seed).unwrap()).collect();
    assert!(started.elapsed() < std::time::Duration::from_secs(3), "{:?} for 301 files", started.elapsed());
    assert_eq!(recycle_into(&bin.path(), &folder, &mut budget, &mut seed), None);
    assert!(src.join("folder").exists());
    assert!(photos.iter().all(|p| !std_path(p).exists()));
    assert!(recycled[0].file_name().starts_with(b"$R") && recycled[0].file_name().ends_with(b".jpg"));
    assert_eq!(recycled[300].file_name().len(), 8);
    let l = listed(&[bin.path()]);
    assert_eq!(l.len(), 301);
    let (i, e) = find(&l, "README");
    assert_eq!((e.size, bin::original(&l, i)), (5, Some(plain.clone())));
    assert_eq!(bin::recycled(&l, i).as_ref(), recycled.last());
    assert!(e.modified > 133_000_000_000_000_000, "deleted now, as a FILETIME");
    assert_eq!(std::fs::read(std_path(&recycled[0])).unwrap(), b"jpeg");
    let mut tight = 3;
    assert_eq!(recycle_into(&bin.path(), &file("big.bin", b"four"), &mut tight, &mut seed), None, "over the byte budget the shell decides");
    assert!(src.join("big.bin").exists());
    let other_drive = FsPath::parse(r"Q:\$Recycle.Bin\S-1").unwrap();
    assert!(!same_drive(&other_drive, &plain) && same_drive(&bin.path(), &plain));
}

#[test]
fn emptying_a_fake_bin_removes_items_and_orphans_but_keeps_desktop_ini() {
    let bin = FakeBin::new("empty");
    bin.recycle("A.txt", r"C:\a.txt", 2, false);
    bin.recycle("B", r"C:\b", 1, true);
    std::fs::write(bin.root.join("$IORPHAN.txt"), info_bytes(2, 1, 1, r"C:\gone.txt")).unwrap();
    std::fs::write(bin.root.join("$RLONELY"), b"").unwrap();
    std::fs::write(bin.root.join("desktop.ini"), b"").unwrap();
    let out = empty(&[bin.path()], &flit_platform::Job::detached(flit_core::provider::Resolve::Skip));
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(bin.names(), ["desktop.ini"]);
    assert_eq!(count(&[bin.path()]), 0);
}

#[test]
fn recycling_a_staged_duplicate_records_the_live_name_and_folder() {
    let bin = FakeBin::new("dedup-origin");
    let staged = bin.top.join(".flit-parts").join("original");
    let original = bin.top.join("download photo.jpg");
    std::fs::create_dir(staged.parent().unwrap()).unwrap();
    std::fs::write(&staged, b"original bytes").unwrap();
    std::fs::write(&original, b"replacement bytes").unwrap();
    let staged = FsPath::parse(staged.to_str().unwrap()).unwrap();
    let original = FsPath::parse(original.to_str().unwrap()).unwrap();
    let (mut budget, mut seed) = (u64::MAX, 7);
    let recycled = recycle_payload(&bin.path(), &staged, &original, &mut budget, &mut seed, false).unwrap();
    assert!(!std_path(&staged).exists());
    assert!(recycled.file_name().ends_with(b".jpg"));
    let list = listed(&[bin.path()]);
    let (i, _) = find(&list, "download photo.jpg");
    assert_eq!(bin::original(&list, i), Some(original.clone()));
    assert_eq!(std::fs::read(std_path(&original)).unwrap(), b"replacement bytes");
    assert_eq!(std::fs::read(std_path(&recycled)).unwrap(), b"original bytes");
}

#[test]
fn bin_review_removes_unpaired_payloads_and_broken_records() {
    let bin = FakeBin::new("unpaired");
    assert!(!full(&[bin.path()]));
    std::fs::write(bin.root.join("$RLOST"), b"payload").unwrap();
    std::fs::write(bin.root.join("$ILOST"), b"invalid").unwrap();
    assert!(full(&[bin.path()]));
    let out = empty(&[bin.path()], &flit_platform::Job::detached(flit_core::provider::Resolve::Skip));
    assert_eq!(out.items.len(), 1);
    assert!(!full(&[bin.path()]));
    assert!(bin.names().is_empty());
}

#[test]
fn bin_review_progress_counts_children_and_cancel_keeps_payload_and_record() {
    let bin = FakeBin::new("progress");
    bin.recycle("A", r"C:\folder", 2, true);
    bin.recycle("B", r"C:\file", 2, false);
    let cancel = flit_core::provider::OpCtl::new(None);
    let stop = cancel.clone();
    let job = flit_platform::Job::new(
        cancel,
        Box::new(move |progress| {
            if progress.total_items == 2 {
                stop.cancel();
            }
        }),
        Box::new(|_| {}),
    );
    let out = empty(&[bin.path()], &job);
    assert!(job.cancelled() && out.items.is_empty() && out.error.is_some());
    assert_eq!(bin.names().len(), 4);
    let job = flit_platform::Job::detached(flit_core::provider::Resolve::Skip);
    let out = empty(&[bin.path()], &job);
    assert_eq!(out.items.len(), 2);
    assert!(bin.names().is_empty());
    assert_eq!((job.progress().items, job.progress().total_items), (4, 4));
}

#[test]
fn review_bin_rejects_a_directory_replaced_by_a_junction_after_listing() {
    let bin = FakeBin::new("swapped");
    let payload = bin.recycle("A", r"C:\folder", 2, true);
    let meta = crate::engine::stat(&payload).unwrap();
    let outside = bin.top.join("outside");
    std::fs::rename(bin.root.join("$RA"), &outside).unwrap();
    let target = FsPath::parse(outside.to_str().unwrap()).unwrap();
    crate::links::create(flit_core::provider::LinkKind::Junction, &target, &payload).unwrap();
    let job = flit_platform::Job::detached(flit_core::provider::Resolve::Skip);
    let out = crate::engine::Engine::delete_payloads(vec![(payload, meta)], &job);
    assert!(outside.join("inner/f.txt").exists(), "removed data outside the bin");
    assert!(out.error.is_some() && out.items.is_empty());
}

#[test]
fn review_bin_deletes_staging_names_inside_a_trashed_folder() {
    let bin = FakeBin::new("stage");
    bin.recycle("A", r"C:\folder", 2, true);
    std::fs::write(bin.root.join("$RA/inner/.flit-stage-old.flit-partial"), b"stale").unwrap();
    let out = empty(&[bin.path()], &flit_platform::Job::detached(flit_core::provider::Resolve::Skip));
    assert!(out.error.is_none(), "{:?}", out.error);
    assert!(bin.names().is_empty());
}

#[test]
fn review_bin_reports_an_unreadable_root_but_allows_absent_bins() {
    let bin = FakeBin::new("broken");
    let job = flit_platform::Job::detached(flit_core::provider::Resolve::Skip);
    assert!(empty(&[bin.path().join(b"missing")], &job).error.is_none());
    std::fs::write(bin.root.join("file"), b"data").unwrap();
    assert!(empty(&[bin.path().join(b"file")], &job).error.is_some());
}

#[test]
fn review_bin_skips_an_unavailable_volume_but_reports_a_locked_sid_on_a_ready_volume() {
    use windows::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_TRAVERSE};

    let lock = |dir: &std::path::Path| std::fs::OpenOptions::new().access_mode(FILE_TRAVERSE.0).share_mode(0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0).open(dir).unwrap();
    let offline = FakeBin::new("offline");
    let ready = FakeBin::new("ready");
    offline.recycle("A", r"C:\a", 2, false);
    ready.recycle("B", r"D:\b", 2, false);
    let roots = [offline.path(), ready.path()];
    let sid = lock(&offline.root);
    let parent = lock(offline.root.parent().unwrap());
    let volume = lock(&offline.top);
    let job = flit_platform::Job::detached(flit_core::provider::Resolve::Skip);
    assert!(!full(&roots[..1]));
    assert!(full(&roots));
    let out = empty(&roots, &job);
    assert_eq!(out.items.len(), 1);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert!(!full(&roots));
    drop(parent);
    assert!(empty(&roots, &job).error.is_none());
    drop(volume);
    assert!(empty(&roots, &job).error.is_some());
    drop(sid);
    assert!(full(&roots));
    assert_eq!(offline.names(), ["$IA", "$RA"]);
    let _parent = lock(offline.root.parent().unwrap());
    let missing = offline.path().parent().unwrap().join(b"missing");
    assert!(empty(&[missing], &job).error.is_none());
    assert!(empty(&roots, &job).error.is_some());
}

#[test]
fn review_bin_cancellation_stops_orphan_cleanup() {
    let bin = FakeBin::new("stop");
    bin.recycle("A", r"C:\file", 2, false);
    std::fs::write(bin.root.join("$IORPHAN"), b"orphan").unwrap();
    let ctl = flit_core::provider::OpCtl::new(None);
    let stop = ctl.clone();
    let job = flit_platform::Job::new(ctl, Box::new(move |_| stop.cancel()), Box::new(|_| {}));
    let out = empty(&[bin.path()], &job);
    assert!(out.error.is_some() && out.items.is_empty());
    assert!(bin.root.join("$IORPHAN").exists());
}

#[test]
#[ignore]
fn measure_private_recycle_bin_batches() {
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessIoCounters, IO_COUNTERS};
    let counters = || {
        let mut io = IO_COUNTERS::default();
        unsafe { GetProcessIoCounters(GetCurrentProcess(), &mut io) }.unwrap();
        io
    };
    for (count, size) in [(128, 4096), (2, 8 << 20)] {
        let bin = FakeBin::new("batch");
        let root = bin.path();
        let data = vec![1; size];
        let files = (0..count)
            .map(|i| {
                let path = bin.top.join(format!("report-{i}.txt"));
                std::fs::write(&path, &data).unwrap();
                FsPath::parse(path.to_str().unwrap()).unwrap()
            })
            .collect::<Vec<_>>();
        let (mut budget, mut seed) = (u64::MAX, 1);
        let before = counters();
        for file in &files {
            recycle_into(&root, file, &mut budget, &mut seed).unwrap();
        }
        let after = counters();
        assert_eq!(bin.names().len(), count * 2);
        eprintln!("recycle {count} {} {} {}", after.ReadOperationCount - before.ReadOperationCount, after.WriteOperationCount - before.WriteOperationCount, after.OtherOperationCount - before.OtherOperationCount);
    }
}

#[test]
fn review_bin_keeps_the_root_in_place_until_cleanup_finishes() {
    let bin = FakeBin::new("held");
    bin.recycle("A", r"C:\folder", 2, true);
    let root = bin.root.clone();
    let moved = bin.top.join("moved");
    let job = flit_platform::Job::new(flit_core::provider::OpCtl::new(None), Box::new(move |_| assert!(std::fs::rename(&root, &moved).is_err(), "bin root could be moved during cleanup")), Box::new(|_| {}));
    let out = empty(&[bin.path()], &job);
    assert!(out.error.is_none(), "{:?}", out.error);
    std::fs::rename(&bin.root, bin.top.join("released")).unwrap();
}
