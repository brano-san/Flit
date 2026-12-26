use super::*;
use crate::temp::Temp;
use std::collections::HashMap;
use std::os::unix::fs::{symlink, PermissionsExt};

fn now_filetime() -> i64 {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
    filetime(d.as_secs() as i64, d.subsec_nanos() as i64)
}

fn scanned(dir: &Path) -> HashMap<Vec<u8>, Meta> {
    let mut out = HashMap::new();
    scan(dir, |name, meta| out.insert(name.to_vec(), meta).is_none()).unwrap();
    out
}

#[test]
fn filetime_counts_from_1601() {
    assert_eq!(filetime(0, 0), 116_444_736_000_000_000);
    assert_eq!(filetime(1, 550), 116_444_736_010_000_005);
    assert_eq!(filetime(-11_644_473_600, 0), 0);
}

#[test]
fn scan_reports_raw_names_and_linux_metadata() {
    let t = Temp::new("scan");
    t.file("a.txt", 5);
    t.file(".hidden", 1);
    t.file("x:y\\z", 2);
    std::fs::write(t.path().join(OsStr::from_bytes(b"bad\xFFname")), b"abc").unwrap();
    let ro = t.file("ro", 0);
    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o444)).unwrap();
    std::fs::create_dir(t.path().join("sub")).unwrap();
    symlink(t.path().join("sub"), t.path().join("to-dir")).unwrap();
    symlink("a.txt", t.path().join("to-file")).unwrap();
    symlink("missing", t.path().join("broken")).unwrap();
    let m = scanned(t.path());
    assert_eq!(m.len(), 9);
    assert_eq!(m[&b"a.txt"[..]].size, 5);
    assert_eq!(m[&b"a.txt"[..]].attrs, 0);
    assert_eq!(m[&b".hidden"[..]].attrs, attr::HIDDEN);
    assert_eq!(m[&b"x:y\\z"[..]].size, 2);
    assert_eq!(m[&b"bad\xFFname"[..]].size, 3);
    assert_eq!(m[&b"ro"[..]].attrs, attr::READONLY);
    assert_eq!(m[&b"sub"[..]].attrs, attr::DIR);
    assert_eq!(m[&b"to-dir"[..]].attrs, attr::DIR | attr::LINK);
    assert_eq!(m[&b"to-file"[..]].attrs, attr::LINK);
    assert_eq!(m[&b"broken"[..]].attrs, attr::LINK);
    let now = now_filetime();
    let day = 864_000_000_000;
    for (name, meta) in &m {
        assert!((now - meta.modified).abs() < day, "{name:?} modified {}", meta.modified);
        assert!(meta.created == 0 || (now - meta.created).abs() < day, "{name:?} created {}", meta.created);
    }
    assert!(m.values().any(|meta| meta.created != 0), "ext4 under WSL2 reports birth times");
}

#[test]
fn stat_path_follows_the_same_rules() {
    let t = Temp::new("stat");
    std::fs::create_dir(t.path().join(".git")).unwrap();
    assert_eq!(stat_path(&t.path().join(".git")).unwrap().attrs, attr::DIR | attr::HIDDEN);
    assert_eq!(stat_path(&t.path().join("nope")).unwrap_err().raw_os_error(), Some(libc::ENOENT));
    assert_eq!(fs_error(&stat_path(&t.path().join("nope")).unwrap_err()).kind, FsErrorKind::NotFound);
}

#[test]
fn linux_fs_lists_in_batches_and_reports_errors() {
    let t = Temp::new("readdir");
    for i in 0..3000 {
        t.file(&format!("f{i}"), i % 7);
    }
    let mut batches = 0;
    let mut on_batch = |_: &ListingBuilder<'_>| {
        batches += 1;
        true
    };
    let mut b = ListingBuilder::new(flit_core::sort::CaseMode::Sensitive, &mut on_batch);
    let dir = FsPath::parse(t.path().to_str().unwrap()).unwrap();
    LinuxFs.read_dir(&dir, &mut b).unwrap();
    assert_eq!(b.listing.len(), 3000);
    drop(b);
    assert!(batches >= 3, "{batches}");
    let mut stop = |_: &ListingBuilder<'_>| false;
    let mut b = ListingBuilder::new(flit_core::sort::CaseMode::Sensitive, &mut stop);
    LinuxFs.read_dir(&dir, &mut b).unwrap();
    assert_eq!(b.listing.len(), 1024);
    let missing = FsPath::parse(t.path().join("missing").to_str().unwrap()).unwrap();
    let mut keep = |_: &ListingBuilder<'_>| true;
    let mut b = ListingBuilder::new(flit_core::sort::CaseMode::Sensitive, &mut keep);
    assert_eq!(LinuxFs.read_dir(&missing, &mut b).unwrap_err().kind, FsErrorKind::NotFound);
    assert_eq!(LinuxFs.read_dir(&FsPath::parse(r"C:\x").unwrap(), &mut b).unwrap_err().kind, FsErrorKind::Unavailable);
}

#[test]
fn folder_sizes_finish_when_worker_threads_are_unavailable() {
    const CHILD: &str = "FLIT_TEST_NO_SIZE_THREADS";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", "fs::tests::folder_sizes_finish_when_worker_threads_are_unavailable", "--nocapture"]).env(CHILD, "1").status().unwrap();
        assert!(status.success());
        return;
    }
    let limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NPROC, &limit) }, 0);
    folder_sizes_skip_links_and_honour_cancellation();
}

#[test]
fn nested_directory_reads_keep_the_outer_buffer_and_count_hidden_files() {
    let t = Temp::new("nested-dents");
    std::fs::create_dir(t.path().join("child")).unwrap();
    t.file("first", 11);
    t.file("second", 17);
    t.file("child/third", 23);
    std::fs::write(t.path().join(".hidden"), b"first\n").unwrap();
    let mut names = Vec::new();
    scan(t.path(), |name, meta| {
        let inner = scanned(&t.path().join("child"));
        assert_eq!(inner[&b"third"[..]].size, 23);
        if name == b"first" {
            assert_ne!(meta.attrs & attr::HIDDEN, 0);
        }
        names.push(name.to_vec());
        true
    })
    .unwrap();
    names.sort();
    assert_eq!(names, [b".hidden".as_slice(), b"child", b"first", b"second"]);
    let stats = tree_size(t.path(), &[], &|| true);
    assert_eq!((stats.size, stats.files, stats.folders, stats.partial), (57, 4, 1, false));
}

#[test]
fn folder_sizes_skip_links_and_honour_cancellation() {
    let t = Temp::new("sizes");
    let outside = Temp::new("sizes-outside");
    outside.file("big", 100_000);
    std::fs::create_dir_all(t.path().join("a/deep/er")).unwrap();
    t.file("a/one", 100);
    t.file("a/deep/er/two", 200);
    symlink(outside.path(), t.path().join("a/link")).unwrap();
    std::fs::create_dir(t.path().join("b")).unwrap();
    t.file("b/three", 300);
    let st = tree_size(&t.path().join("a"), &[], &|| true);
    assert_eq!((st.size, st.folders, st.partial), (300, 3, false), "a link to a folder counts but is not followed");
    let got = std::sync::Mutex::new(Vec::new());
    let items = vec![(4, PathBuf::from("a")), (9, PathBuf::from("b"))];
    dir_sizes(t.path(), &items, &|| true, &|i, s| got.lock().unwrap().push((i, s.size)));
    let mut got = got.into_inner().unwrap();
    got.sort();
    assert_eq!(got, [(4, 300), (9, 300)]);
    let none = std::sync::Mutex::new(Vec::new());
    dir_sizes(t.path(), &items, &|| false, &|i, s| none.lock().unwrap().push((i, s.size)));
    assert!(none.into_inner().unwrap().is_empty());
}

fn deep(root: &Path, walls: &HashMap<Vec<u8>, bool>, limit: usize, keep_going: &dyn Fn() -> bool) -> Vec<String> {
    let mut go = |_: &ListingBuilder<'_>| true;
    let mut b = ListingBuilder::new(flit_core::sort::CaseMode::Sensitive, &mut go);
    LinuxFs.read_dir(&FsPath::parse(root.to_str().unwrap()).unwrap(), &mut b).unwrap();
    read_deep(root, &mut b, &ViewSpec::default(), walls, limit, keep_going);
    let l = &b.listing;
    let full = |i: u32| if l.folder(i).is_empty() { l.name(i).to_vec() } else { [l.folder(i), b"/", l.name(i)].concat() };
    let mut names: Vec<String> = (0..l.len() as u32).map(|i| String::from_utf8_lossy(&full(i)).into_owned()).collect();
    names.sort();
    names
}

#[test]
fn subfolders_never_follow_links_or_enter_walled_mounts_and_stop_on_cancel_or_limit() {
    let t = Temp::new("deep");
    for dir in ["a/b", "proc/1", "c"] {
        std::fs::create_dir_all(t.path().join(dir)).unwrap();
    }
    t.file("a/b/f.txt", 1);
    t.file("proc/1/status", 1);
    symlink(t.path(), t.path().join("a/up")).unwrap();
    let walls = HashMap::from([(t.path().join("proc").as_os_str().as_bytes().to_vec(), true)]);
    assert_eq!(deep(t.path(), &walls, usize::MAX, &|| true), ["a", "a/b", "a/b/f.txt", "a/up", "c", "proc"]);
    assert_eq!(deep(t.path(), &walls, 4, &|| true).len(), 4);
    assert_eq!(deep(t.path(), &walls, usize::MAX, &|| false), ["a", "c", "proc"]);
    assert_eq!(deep(&t.path().join("proc"), &walls, usize::MAX, &|| true), ["1"], "a walled folder lists only its own entries");
}

#[test]
fn hidden_folders_are_not_entered_unless_hidden_items_show() {
    let t = Temp::new("deep-hidden");
    for dir in [".git/objects", "a/.cache"] {
        std::fs::create_dir_all(t.path().join(dir)).unwrap();
    }
    t.file(".git/objects/pack", 1);
    t.file("a/.cache/x", 1);
    t.file("a/f.txt", 1);
    assert_eq!(deep(t.path(), &HashMap::new(), usize::MAX, &|| true), [".git", "a", "a/.cache", "a/f.txt"]);
}

#[test]
fn virtual_and_network_file_systems_are_walled_off() {
    let table = crate::mounts::parse(b"1 0 8:2 / / rw - ext4 /dev/sda2 rw\n2 1 0:21 / /proc rw - proc proc rw\n3 1 0:22 / /sys rw - sysfs sysfs rw\n4 1 0:24 / /run rw - tmpfs tmpfs rw\n5 4 8:17 / /run/media/u/S rw - exfat /dev/sdb1 rw\n6 1 0:60 / /mnt/nas rw - nfs4 nas:/x rw\n7 1 0:61 / /home/u/remote rw - fuse.rclone r: rw\n8 1 0:62 / /mnt/sshfs rw - fuse.sshfs h:/ rw\n");
    let w = walls(&table);
    for (path, wall) in [("/proc/1/task", true), ("/sys", true), ("/run/user/1000", true), ("/run/media/u/S/photos", false), ("/mnt/nas", true), ("/home/u/remote", true), ("/home/u", false), ("/", false)] {
        assert_eq!(walled(path.as_bytes(), &w), wall, "{path}");
    }
}

#[test]
fn names_the_file_system_of_a_path() {
    let t = Temp::new("fstype");
    let fs = LinuxFs.file_system(&FsPath::parse(t.path().to_str().unwrap()).unwrap()).unwrap();
    assert!(!fs.is_empty());
    assert_eq!(LinuxFs.file_system(&FsPath::parse("/proc/self").unwrap()).as_deref(), Some("proc"));
}

#[test]
fn names_listed_in_a_dot_hidden_file_are_hidden_in_listings_scans_and_deep_reads() {
    let t = Temp::new("dothidden");
    std::fs::create_dir(t.path().join("sub")).unwrap();
    for name in ["shown.txt", "snap", "Desktop.ini", "sub/inner.log", "sub/keep.txt"] {
        t.file(name, 1);
    }
    std::fs::write(t.path().join(".hidden"), b"snap\r\nDesktop.ini\n\nmissing\nsub\n").unwrap();
    std::fs::write(t.path().join("sub/.hidden"), b"inner.log").unwrap();
    assert_eq!(parse_hidden_list(b"a\n\nb\r\n").into_iter().collect::<std::collections::BTreeSet<_>>(), [b"a".to_vec(), b"b".to_vec()].into());
    let hidden = |m: &Meta| m.attrs & attr::HIDDEN != 0;
    let m = scanned(t.path());
    assert!(hidden(&m[&b"snap"[..]]) && hidden(&m[&b"Desktop.ini"[..]]) && hidden(&m[&b"sub"[..]]) && hidden(&m[&b".hidden"[..]]));
    assert!(!hidden(&m[&b"shown.txt"[..]]));
    let mut keep = |_: &ListingBuilder<'_>| true;
    let mut b = ListingBuilder::new(flit_core::sort::CaseMode::Sensitive, &mut keep);
    LinuxFs.read_dir(&FsPath::parse(t.path().to_str().unwrap()).unwrap(), &mut b).unwrap();
    read_deep(t.path(), &mut b, &ViewSpec { show_hidden: true, ..ViewSpec::default() }, &HashMap::new(), DEEP_LIMIT, &|| true);
    let l = b.listing;
    let attrs = |n: &[u8]| (0..l.len() as u32).filter(|&i| l.name(i) == n).map(|i| l.entries[i as usize].attrs & attr::HIDDEN != 0).collect::<Vec<_>>();
    assert_eq!(attrs(b"snap"), [true]);
    assert_eq!(attrs(b"shown.txt"), [false]);
    assert_eq!(attrs(b"inner.log"), [true]);
    assert_eq!(attrs(b"keep.txt"), [false]);
}

#[test]
fn a_dot_hidden_that_is_not_a_regular_file_hides_nothing() {
    let t = Temp::new("dothidden-fifo");
    t.file("a", 1);
    let fifo = std::ffi::CString::new(t.path().join(".hidden").as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    assert!(hidden_list_in(t.path()).is_empty());
    assert_eq!(scanned(t.path())[&b"a"[..]].attrs & attr::HIDDEN, 0);
}

fn sparse(p: &Path, size: u64, data_at: u64) {
    use std::os::unix::fs::FileExt;
    let f = std::fs::File::create(p).unwrap();
    f.set_len(size).unwrap();
    f.write_all_at(b"data", data_at).unwrap();
}

fn fs_path(p: &Path) -> FsPath {
    FsPath::parse_exact(p.as_os_str().as_bytes()).unwrap()
}

#[test]
fn large_property_totals_saturate_for_a_selection() {
    let t = Temp::new("max-selection");
    let items = [(fs_path(&t.path().join("a")), Some(u64::MAX)), (fs_path(&t.path().join("b")), Some(1))];
    let totals = LinuxFs.measure(&items, &|| true, &mut |_| {});
    assert_eq!(totals.size, u64::MAX);
}

#[test]
fn size_on_disk_counts_the_blocks_files_really_take() {
    use std::os::unix::fs::MetadataExt;
    let t = Temp::new("on-disk");
    std::fs::create_dir(t.path().join("d")).unwrap();
    sparse(&t.path().join("d/disk.img"), 64 << 20, 1 << 20);
    t.file("d/small", 10);
    let img = t.path().join("img");
    sparse(&img, 32 << 20, 0);
    let blocks = |p: &Path| std::fs::metadata(p).unwrap().blocks() * 512;
    let reports = std::cell::Cell::new(0);
    let total = LinuxFs.measure(&[(fs_path(&t.path().join("d")), None), (fs_path(&img), Some(32 << 20))], &|| true, &mut |_| reports.set(reports.get() + 1));
    assert_eq!((total.files, total.folders, total.size), (2, 0, (64 << 20) + 10 + (32 << 20)));
    assert_eq!(total.on_disk, blocks(&t.path().join("d/disk.img")) + blocks(&t.path().join("d/small")) + blocks(&img));
    assert!(total.on_disk < 1 << 20, "holes take no space: {}", total.on_disk);
    assert!(total.accessed > 0);
}

#[test]
fn measuring_counts_folders_and_links_like_before_and_stops_when_cancelled() {
    let t = Temp::new("on-disk-tree");
    let outside = Temp::new("on-disk-outside");
    outside.file("big", 100_000);
    std::fs::create_dir_all(t.path().join("a/deep/er")).unwrap();
    t.file("a/one", 100);
    t.file("a/deep/er/two", 200);
    symlink(outside.path(), t.path().join("a/dirlink")).unwrap();
    symlink("one", t.path().join("a/filelink")).unwrap();
    let a = fs_path(&t.path().join("a"));
    let total = LinuxFs.measure(&[(a.clone(), None)], &|| true, &mut |_| {});
    assert_eq!((total.files, total.folders, total.size), (3, 3, 303), "a link to a folder counts as a folder and is not followed");
    let one = LinuxFs.measure(&[(fs_path(&t.path().join("a/one")), None)], &|| true, &mut |_| {});
    assert_eq!((one.files, one.size), (0, 100));
    assert!(one.on_disk >= 100);
    let gone = LinuxFs.measure(&[(fs_path(&t.path().join("gone")), None)], &|| true, &mut |_| {});
    assert_eq!((gone.size, gone.on_disk), (0, 0));
    let stopped = LinuxFs.measure(&[(a, None)], &|| false, &mut |_| {});
    assert_eq!(stopped.files, 0);
}

#[test]
fn size_on_disk_counts_in_blocks_of_the_volume() {
    use std::os::unix::fs::MetadataExt;
    let t = Temp::new("blocks");
    let f = t.file("one", 1);
    let unit = LinuxFs.cluster_size(&FsPath::parse(f.to_str().unwrap()).unwrap());
    assert!(unit >= 512 && unit.is_power_of_two(), "{unit}");
    assert!(std::fs::metadata(&f).unwrap().blocks() * 512 <= unit, "a one-byte file takes at most one block");
    assert_eq!(LinuxFs.cluster_size(&FsPath::parse(t.path().join("missing").to_str().unwrap()).unwrap()), 0, "nothing is guessed for a missing path");
}

fn launcher_listing(dir: &Path) -> flit_core::Listing {
    let mut keep = |_: &ListingBuilder<'_>| true;
    let mut out = ListingBuilder::new(flit_core::sort::CaseMode::Sensitive, &mut keep).with_labels(true);
    LinuxFs.read_dir(&FsPath::parse(dir.to_str().unwrap()).unwrap(), &mut out).unwrap();
    out.listing
}

fn launcher_file(dir: &Path, name: &str, text: &str, mode: u32) -> PathBuf {
    let file = dir.join(name);
    std::fs::write(&file, text).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
    file
}

#[test]
fn trusted_desktop_launchers_show_the_interface_language_without_changing_the_filename() {
    let t = Temp::new("launcher-label");
    launcher_file(t.path(), "firefox.desktop", "[Desktop Entry]\nType=Application\nName=Firefox\nName[en]=Browser\nExec=firefox\n[Desktop Action Private]\nName=Private\n", 0o700);
    let listing = launcher_listing(t.path());
    assert_eq!(listing.labeled(0), Some("Browser"));
    assert_eq!(listing.name(0), b"firefox.desktop");
}

#[test]
fn untrusted_broken_and_oversized_launchers_keep_their_real_filenames() {
    let t = Temp::new("launcher-boundaries");
    let valid = "[Desktop Entry]\nType=Link\nName=Documents\nURL=file:///tmp\n";
    launcher_file(t.path(), "trusted.desktop", valid, 0o700);
    launcher_file(t.path(), "evil.desktop", valid, 0o600);
    launcher_file(t.path(), "ordinary.txt", valid, 0o700);
    launcher_file(t.path(), "empty.desktop", "", 0o700);
    launcher_file(t.path(), "broken.desktop", "[Other]\nName=Wrong\n", 0o700);
    launcher_file(t.path(), "oversized.desktop", &format!("{valid}{}", "x".repeat(65536)), 0o700);
    std::fs::create_dir(t.path().join("folder.desktop")).unwrap();
    symlink("missing", t.path().join("missing.desktop")).unwrap();
    let fifo = CString::new(t.path().join("pipe.desktop").as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o700) }, 0);
    let listing = launcher_listing(t.path());
    for i in 0..listing.len() as u32 {
        if listing.name(i) == b"trusted.desktop" {
            assert_eq!(listing.labeled(i), Some("Documents"));
        } else {
            assert!(listing.labeled(i).is_none(), "{:?}", listing.name(i));
            assert_eq!(listing.label(i), listing.name(i));
        }
    }
}

#[test]
fn launcher_labels_are_already_sorted_at_each_published_batch() {
    let t = Temp::new("launcher-sort");
    for i in 0..2050 {
        launcher_file(t.path(), &format!("file{i:04}.desktop"), &format!("[Desktop Entry]\nType=Application\nName=App {:04}\n", 2050 - i), 0o700);
    }
    let mut batches = 0;
    let mut verify = |out: &ListingBuilder<'_>| {
        batches += 1;
        assert_eq!(out.listing.labels.len(), out.listing.len());
        let mut order = Vec::new();
        flit_core::sort::sort(&out.listing, &out.keys, flit_core::sort::ViewSpec::default(), &mut order);
        let labels: Vec<_> = order.iter().map(|&i| out.listing.label(i)).collect();
        assert!(labels.windows(2).all(|w| w[0] <= w[1]));
        true
    };
    let mut out = ListingBuilder::new(flit_core::sort::CaseMode::Sensitive, &mut verify).with_labels(true);
    LinuxFs.read_dir(&FsPath::parse(t.path().to_str().unwrap()).unwrap(), &mut out).unwrap();
    assert_eq!(out.listing.len(), 2050);
    drop(out);
    assert_eq!(batches, 3);
}

#[test]
#[ignore]
fn bench_ten_thousand_desktop_labels_against_plain_directory_listing() {
    let t = Temp::new("launcher-budget");
    for i in 0..10_000 {
        launcher_file(t.path(), &format!("file{i:05}.desktop"), &format!("[Desktop Entry]\nType=Application\nName=Application {i:05}\n"), 0o700);
    }
    let baseline = std::time::Instant::now();
    assert_eq!(scanned(t.path()).len(), 10_000);
    let baseline = baseline.elapsed();
    let began = std::time::Instant::now();
    let mut first_batch = None;
    let mut batch = |_: &ListingBuilder<'_>| {
        first_batch.get_or_insert_with(|| began.elapsed());
        true
    };
    let mut out = ListingBuilder::new(flit_core::sort::CaseMode::Sensitive, &mut batch).with_labels(true);
    LinuxFs.read_dir(&FsPath::parse(t.path().to_str().unwrap()).unwrap(), &mut out).unwrap();
    let elapsed = began.elapsed();
    assert_eq!(out.listing.labels.len(), 10_000);
    drop(out);
    eprintln!("10k desktop listing: baseline {:?}, first batch {:?}, full {:?}", baseline, first_batch, elapsed);
}

#[test]
fn unreadable_metadata_uses_the_owners_and_groups_actual_read_bits() {
    let user = Identity { uid: 42, groups: vec![100, 200] };
    let node = |uid, gid, mode| Node { uid, gid, mode: libc::S_IFREG | mode, ..Node::default() };
    assert!(!user.readable(&node(99, 300, 0o600)));
    assert!(user.readable(&node(42, 300, 0o600)));
    assert!(user.readable(&node(99, 200, 0o640)));
    assert!(!user.readable(&node(42, 200, 0o040)));
    assert!(!user.readable(&node(99, 300, 0o640)));
    assert!(user.readable(&node(99, 300, 0o604)));
    assert!(Identity { uid: 0, groups: vec![] }.readable(&node(99, 300, 0)));
    assert!(user.readable(&Node { mode: libc::S_IFLNK, ..Node::default() }));
}

#[test]
fn permission_changes_flow_through_listing_and_stat_without_reading_file_data() {
    use std::os::unix::fs::PermissionsExt;
    let temp = Temp::new("unreadable-metadata");
    let file = temp.path().join("private");
    std::fs::write(&file, b"private").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o0)).unwrap();
    let expected = if unsafe { libc::geteuid() } == 0 { 0 } else { attr::UNREADABLE };
    assert_eq!(stat_path(&file).unwrap().attrs & attr::UNREADABLE, expected);
    assert_eq!(scanned(temp.path())[&b"private"[..]].attrs & attr::UNREADABLE, expected);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(stat_path(&file).unwrap().attrs & attr::UNREADABLE, 0);
}

#[test]
fn launchers_are_named_only_when_a_folder_is_listed_for_display() {
    let t = Temp::new("launcher-walk");
    launcher_file(t.path(), "firefox.desktop", "[Desktop Entry]\nType=Application\nName=Firefox\n", 0o700);
    let mut keep = |_: &ListingBuilder<'_>| true;
    let mut walk = ListingBuilder::new(flit_core::sort::CaseMode::Sensitive, &mut keep);
    LinuxFs.read_dir(&FsPath::parse(t.path().to_str().unwrap()).unwrap(), &mut walk).unwrap();
    assert_eq!(walk.listing.len(), 1);
    assert!(walk.listing.labeled(0).is_none(), "searches, sizes and tree walks do not open launchers");
    assert_eq!(launcher_listing(t.path()).labeled(0), Some("Firefox"));
}

#[test]
fn parent_folder_size_does_not_enter_a_network_mount() {
    let t = Temp::new("sizes-mount");
    let mount = t.path().join("Media");
    std::fs::create_dir(&mount).unwrap();
    t.file("Media/remote", 1234);
    t.file("local", 10);
    let points = [mount.clone()];
    let result = tree_size(t.path(), &points, &|| true);
    assert_eq!((result.size, result.folders, result.partial), (10, 1, true));
    assert!(tree_size(&mount, &points, &|| true).partial);
}

#[test]
fn truncated_directory_records_are_not_eof() {
    let mut record = vec![0u8; 20];
    record[16..18].copy_from_slice(&20u16.to_ne_bytes());
    let parse = |bytes: &[u8]| dirent::for_each(bytes, |_, _, _| true);
    assert!(parse(&record[..19]).is_none());
    record[19] = b'x';
    assert!(parse(&record).is_none());
    record[19] = 0;
    record.push(0);
    assert!(parse(&record).is_none());
}

#[test]
fn empty_attributes_can_grow_before_the_read() {
    let size = std::cell::Cell::new(0);
    let value = grown(
        8,
        || Ok(size.get()),
        |buf| {
            if size.get() == 0 {
                assert_eq!(buf.len(), 1);
                size.set(2);
                return Err(rustix::io::Errno::RANGE);
            }
            assert_eq!(buf.len(), 2);
            buf.fill(7);
            Ok(2)
        },
    )
    .unwrap();
    assert_eq!(value, [7, 7]);
    assert!(grown(8, || Ok(0), |_| Ok(0)).unwrap().is_empty());
    assert!(grown(1, || Ok(2), |_| Ok(0)).is_err());
}

#[test]
fn attribute_growth_retries_only_range_errors_and_stops_after_three_reads() {
    let mut reads = 0;
    let err = grown(
        8,
        || Ok(1),
        |_| {
            reads += 1;
            Err(rustix::io::Errno::RANGE)
        },
    )
    .unwrap_err();
    assert_eq!(reads, 3);
    assert_eq!(err.kind(), io::ErrorKind::Other);
    let error = grown(8, || Ok(1), |_| Err(rustix::io::Errno::ACCESS)).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(libc::EACCES));
}

#[test]
fn every_listing_skips_items_flit_is_working_on_and_shows_what_a_crash_left() {
    let t = Temp::new("stage-names");
    std::fs::create_dir(t.path().join("sub")).unwrap();
    let state = t.path().join("state");
    let mut records = Vec::new();
    for dir in [t.path().to_path_buf(), t.path().join("sub")] {
        std::fs::create_dir(dir.join(".flit-stage-1-0.flit-partial")).unwrap();
        std::fs::write(dir.join("doomed"), b"x").unwrap();
        let original = fs_path(&dir.join("doomed"));
        let stamp = (crate::ops::undo_fs().stamp)(&original).unwrap().0;
        records.push(flit_platform::pending::stage_delete(&state, &original, stamp, false, rename_local_noreplace).unwrap());
    }
    let staged: Vec<Vec<u8>> = records.iter().map(|(path, _)| path.file_name().to_vec()).collect();
    let listed = || {
        let mut keep = |_: &ListingBuilder<'_>| true;
        let mut b = ListingBuilder::new(flit_core::sort::CaseMode::Sensitive, &mut keep);
        LinuxFs.read_dir(&fs_path(t.path()), &mut b).unwrap();
        read_deep(t.path(), &mut b, &ViewSpec { show_hidden: true, ..ViewSpec::default() }, &HashMap::new(), DEEP_LIMIT, &|| true);
        let l = b.listing;
        let mut found: Vec<_> = (0..l.len() as u32).map(|i| (l.name(i).to_vec(), l.entries[i as usize].attrs & attr::HIDDEN != 0)).filter(|(name, _)| name.windows(6).any(|part| part == b".flit-")).collect();
        found.sort();
        let mut scans: Vec<_> = [t.path().to_path_buf(), t.path().join("sub")].iter().flat_map(|dir| scanned(dir)).map(|(name, meta)| (name, meta.attrs & attr::HIDDEN != 0)).filter(|(name, _)| name.starts_with(b".flit-")).collect();
        scans.sort();
        (found, scans)
    };
    assert_eq!(listed(), (vec![], vec![]));
    drop(records);
    let mut left: Vec<_> = staged.into_iter().map(|name| (name, false)).collect();
    left.sort();
    assert_eq!(listed(), (left.clone(), left));
}
