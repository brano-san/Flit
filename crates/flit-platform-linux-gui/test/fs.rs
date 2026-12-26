use super::*;
use crate::temp::Temp;
use crossbeam_channel::{unbounded, Receiver};
use flit_core::sort::CaseMode;
use std::os::unix::ffi::OsStrExt;
use std::sync::Arc;
use std::time::Instant;

fn fs_path(p: &Path) -> FsPath {
    FsPath::parse_exact(p.as_os_str().as_bytes()).unwrap()
}

fn watcher() -> (LinuxGuiWatcher, Receiver<ProviderEvent>) {
    let (tx, rx) = unbounded();
    (LinuxGuiWatcher::new(tx, Arc::new(|| {})).unwrap(), rx)
}

#[test]
fn read_dir_lists_folders_with_hidden_dotfiles() {
    let t = Temp::new("read");
    t.file("visible", 3);
    t.file(".dot", 1);
    std::fs::create_dir(t.path().join("sub")).unwrap();
    let mut go = |_: &ListingBuilder<'_>| true;
    let mut b = ListingBuilder::new(CaseMode::Sensitive, &mut go);
    LinuxGuiFs.read_dir(&fs_path(t.path()), &mut b).unwrap();
    let l = b.listing;
    let attrs = |n: &[u8]| (0..l.len() as u32).find(|&i| l.name(i) == n).map(|i| l.entries[i as usize].attrs).unwrap();
    assert_ne!(attrs(b".dot") & flit_core::attr::HIDDEN, 0);
    assert_eq!(attrs(b"visible") & flit_core::attr::HIDDEN, 0);
    assert_ne!(attrs(b"sub") & flit_core::attr::DIR, 0);
}

fn names_in(dir: &FsPath) -> Result<Vec<(String, bool)>, flit_core::FsError> {
    let mut go = |_: &ListingBuilder<'_>| true;
    let mut b = ListingBuilder::new(CaseMode::Sensitive, &mut go);
    LinuxGuiFs.read_dir(dir, &mut b)?;
    let l = b.listing;
    let mut v: Vec<(String, bool)> = (0..l.len() as u32).map(|i| (String::from_utf8_lossy(l.name(i)).into_owned(), l.entries[i as usize].is_dir())).collect();
    v.sort();
    Ok(v)
}

#[test]
fn zip_7z_and_tar_gz_archives_open_as_folders_and_extract() {
    use flit_core::archive::{ArchiveOp, Compression, Format, Place};
    use flit_core::provider::{FileOp, Resolve};
    use flit_platform::{FileOps, Job};
    let t = Temp::new("archives");
    t.file("src/docs/report.txt", 7);
    t.file("src/readme.md", 3);
    let items = vec![fs_path(&t.path().join("src/docs")), fs_path(&t.path().join("src/readme.md"))];
    let mut shell = crate::shell::LinuxShell;
    let job = Job::detached(Resolve::Replace);
    for (format, ext) in [(Format::Zip, "zip"), (Format::SevenZ, "7z"), (Format::TarGz, "tar.gz")] {
        let archive = fs_path(&t.path().join(format!("pack.{ext}")));
        let options = Compression { format, level: format.default_level(), ..Compression::default() };
        let made = shell.file_op(&FileOp::Archive(ArchiveOp::Compress { items: items.clone(), archive: archive.clone(), options }), &job);
        assert!(made.error.is_none(), "{ext}: {:?}", made.error);
        assert_eq!(names_in(&archive).unwrap(), [("docs".to_owned(), true), ("readme.md".to_owned(), false)], "{ext}");
        assert_eq!(names_in(&archive.join(b"docs")).unwrap(), [("report.txt".to_owned(), false)], "{ext}");
        let dest = fs_path(&t.path().join(format!("out-{ext}")));
        let out = shell.file_op(&FileOp::Archive(ArchiveOp::Extract { archives: vec![archive.clone()], dest: Some(dest), place: Place::Here }), &job);
        assert!(out.error.is_none(), "{ext}: {:?}", out.error);
        assert_eq!(std::fs::read(t.path().join(format!("out-{ext}/docs/report.txt"))).unwrap(), b"xxxxxxx", "{ext}");
        let copied = shell.file_op(&FileOp::Copy { items: vec![archive.join(b"readme.md")], dest: fs_path(&t.path().join(format!("out-{ext}/docs"))) }, &job);
        assert!(copied.error.is_none(), "{ext}: {:?}", copied.error);
        assert_eq!(std::fs::read(t.path().join(format!("out-{ext}/docs/readme.md"))).unwrap(), b"xxx", "{ext}");
    }
    assert!(names_in(&fs_path(&t.path().join("pack.zip/missing"))).is_err());
}

#[test]
fn measuring_archives_still_counts_what_they_hold_and_folders_count_real_blocks() {
    use flit_core::archive::{ArchiveOp, Compression, Format};
    use flit_core::provider::{FileOp, Resolve};
    use flit_platform::{FileOps, Job};
    use std::os::unix::fs::MetadataExt;
    let t = Temp::new("measure-archive");
    t.file("src/docs/report.txt", 7);
    t.file("src/readme.md", 3);
    let archive = fs_path(&t.path().join("pack.zip"));
    let options = Compression { format: Format::Zip, level: Format::Zip.default_level(), ..Compression::default() };
    let made = crate::shell::LinuxShell.file_op(&FileOp::Archive(ArchiveOp::Compress { items: vec![fs_path(&t.path().join("src"))], archive: archive.clone(), options }), &Job::detached(Resolve::Replace));
    assert!(made.error.is_none(), "{:?}", made.error);
    let zip_size = std::fs::metadata(t.path().join("pack.zip")).unwrap().len();
    let packed = LinuxGuiFs.measure(&[(archive.clone(), Some(zip_size)), (archive, None)], &|| true, &mut |_| {});
    assert_eq!((packed.unpacked, packed.size), (10, zip_size));
    let src = LinuxGuiFs.measure(&[(fs_path(&t.path().join("src")), None)], &|| true, &mut |_| {});
    let blocks = |p: &str| std::fs::metadata(t.path().join(p)).unwrap().blocks() * 512;
    assert_eq!((src.files, src.folders, src.size), (2, 1, 10));
    assert_eq!(src.on_disk, blocks("src/docs/report.txt") + blocks("src/readme.md"));
}

#[test]
fn volume_key_follows_the_device_of_the_nearest_existing_folder() {
    let t = Temp::new("volume");
    let fs = LinuxGuiFs;
    let here = fs.volume_key(&fs_path(t.path()));
    assert!(here.starts_with(b"dev:"));
    assert_eq!(fs.volume_key(&fs_path(&t.path().join("not/yet/there"))), here);
    assert_eq!(fs.volume_key(&FsPath::parse("/tmp").unwrap()), here);
    assert_ne!(fs.volume_key(&FsPath::parse("/proc").unwrap()), here);
    assert_eq!(fs.volume_key(&FsPath::computer()), FsPath::computer().root_bytes());
}

#[test]
fn changes_are_coalesced_into_few_events() {
    let t = Temp::new("coalesce");
    let (mut w, rx) = watcher();
    w.watch(7, 1, Some(&fs_path(t.path())));
    for k in 0..200 {
        t.file(&format!("f{k}"), 1);
    }
    let mut names = std::collections::HashSet::new();
    let mut events = 0;
    while let Ok(e) = rx.recv_timeout(Duration::from_millis(300)) {
        if let ProviderEvent::Changes { tab: 7, gen: 1, changes } = e {
            events += 1;
            names.extend(changes.into_iter().map(|c| c.name));
        }
    }
    assert_eq!(names.len(), 200);
    assert!(events <= 20, "{events} events for 200 files");
}

#[test]
fn switching_folders_stops_the_old_watch() {
    let t = Temp::new("switch");
    std::fs::create_dir(t.path().join("a")).unwrap();
    std::fs::create_dir(t.path().join("b")).unwrap();
    let (mut w, rx) = watcher();
    w.watch(3, 1, Some(&fs_path(&t.path().join("a"))));
    w.watch(3, 2, Some(&fs_path(&t.path().join("b"))));
    t.file("a/x", 1);
    t.file("b/y", 1);
    let gens: Vec<u64> = std::iter::from_fn(|| rx.recv_timeout(Duration::from_millis(200)).ok())
        .filter_map(|e| match e {
            ProviderEvent::Changes { tab: 3, gen, .. } => Some(gen),
            _ => None,
        })
        .collect();
    assert!(!gens.is_empty() && gens.iter().all(|&g| g == 2), "{gens:?}");
    w.watch(3, 2, None);
    t.file("b/z", 1);
    assert!(rx.recv_timeout(Duration::from_millis(150)).is_err());
}

#[test]
fn failed_watch_reports_status_and_rescans_after_own_operations() {
    let (w, rx) = watcher();
    w.blind(41, 9, &io::Error::from_raw_os_error(libc::ENOSPC));
    match rx.recv_timeout(Duration::from_millis(100)).unwrap() {
        ProviderEvent::Unwatched { tab: 41, gen: 9, limit } => assert!(limit, "a full inotify table offers to raise the limit"),
        other => panic!("{other:?}"),
    }
    let (mut w2, rx2) = watcher();
    w2.watch(42, 3, Some(&FsPath::parse("/tmp/flit-gui-test-missing-folder").unwrap()));
    assert!(matches!(rx2.recv_timeout(Duration::from_millis(100)).unwrap(), ProviderEvent::Unwatched { tab: 42, gen: 3, limit: false }), "another failure has nothing to raise");
    rescan_blind();
    assert!(matches!(rx.recv_timeout(Duration::from_millis(100)).unwrap(), ProviderEvent::Rescan { tab: 41, gen: 9 }));
    assert!(matches!(rx2.recv_timeout(Duration::from_millis(100)).unwrap(), ProviderEvent::Rescan { tab: 42, gen: 3 }));
    rescan_blind();
    assert!(rx.try_recv().is_err() && rx2.try_recv().is_err());
}

#[test]
fn measure_listing_and_change_latency() {
    let t = Temp::new("measure");
    for k in 0..10_000 {
        std::fs::write(t.path().join(format!("file-{k:05}.txt")), b"").unwrap();
    }
    let dir = fs_path(t.path());
    let mut first = Vec::new();
    let mut full = Vec::new();
    for _ in 0..7 {
        let start = Instant::now();
        let mut first_at = None;
        let mut go = |_: &ListingBuilder<'_>| {
            first_at.get_or_insert_with(|| start.elapsed());
            true
        };
        let mut b = ListingBuilder::new(CaseMode::Sensitive, &mut go);
        LinuxGuiFs.read_dir(&dir, &mut b).unwrap();
        assert_eq!(b.listing.len(), 10_000);
        drop(b);
        full.push(start.elapsed());
        first.push(first_at.unwrap());
    }
    first.sort();
    full.sort();
    let (mut w, rx) = watcher();
    w.watch(1, 1, Some(&dir));
    let mut latency = Vec::new();
    for k in 0..15 {
        let start = Instant::now();
        std::fs::write(t.path().join(format!("new-{k}")), b"x").unwrap();
        loop {
            if let ProviderEvent::Changes { .. } = rx.recv_timeout(Duration::from_secs(2)).unwrap() {
                break;
            }
        }
        latency.push(start.elapsed());
        std::thread::sleep(Duration::from_millis(30));
    }
    latency.sort();
    eprintln!("measure: 10k listing first batch median {:?}, full median {:?}; external change to event median {:?}, max {:?}", first[3], full[3], latency[7], latency[14]);
}

#[test]
fn the_trash_view_rescans_when_its_files_folder_changes() {
    let trash = places::trash().unwrap();
    let files = trash.dirs(&[]).remove(0).join("files");
    std::fs::create_dir_all(&files).unwrap();
    let (mut w, rx) = watcher();
    w.watch(51, 4, Some(&FsPath::recycle_bin()));
    let item = files.join(format!("flit-watch-{}", std::process::id()));
    std::fs::write(&item, b"x").unwrap();
    let seen = std::iter::from_fn(|| rx.recv_timeout(Duration::from_millis(300)).ok()).any(|e| matches!(e, ProviderEvent::Rescan { tab: 51, gen: 4 }));
    std::fs::remove_file(&item).unwrap();
    assert!(seen);
    w.watch(51, 5, None);
    std::fs::write(&item, b"x").unwrap();
    std::fs::remove_file(&item).unwrap();
    assert!(rx.recv_timeout(Duration::from_millis(150)).is_err());
}

#[test]
fn network_folders_are_also_polled_and_local_ones_only_watched() {
    let t = Temp::new("polled");
    let (mut w, rx) = watcher();
    w.watch(61, 1, Some(&fs_path(t.path())));
    assert!(!w.poll.running(), "a local folder relies on inotify alone");
    w.poll = crate::poll::Poll::new(w.events.clone(), w.wake.clone(), Duration::from_millis(40));
    w.remote = |_| true;
    w.watch(61, 2, Some(&fs_path(t.path())));
    assert!(w.poll.running());
    std::thread::sleep(Duration::from_millis(60));
    t.file("written-by-the-server", 1);
    let seen = std::iter::from_fn(|| rx.recv_timeout(Duration::from_millis(300)).ok()).any(|e| matches!(e, ProviderEvent::Rescan { tab: 61, gen: 2 }));
    assert!(seen);
    w.watch(61, 3, None);
    t.file("after-leaving", 1);
    assert!(!std::iter::from_fn(|| rx.recv_timeout(Duration::from_millis(200)).ok()).any(|e| matches!(e, ProviderEvent::Rescan { tab: 61, .. })));
}

#[test]
fn a_missing_network_folder_is_read_again_after_an_operation_of_flit() {
    let t = Temp::new("missing-share-folder");
    let (mut w, rx) = watcher();
    w.poll = crate::poll::Poll::new(w.events.clone(), w.wake.clone(), Duration::from_secs(3600));
    w.remote = |_| true;
    w.watch(62, 4, Some(&fs_path(&t.path().join("new"))));
    assert!(matches!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), ProviderEvent::Unwatched { tab: 62, gen: 4, .. }));
    rescan_blind();
    assert!(std::iter::from_fn(|| rx.recv_timeout(Duration::from_millis(500)).ok()).any(|e| matches!(e, ProviderEvent::Rescan { tab: 62, gen: 4 })));
}

#[test]
fn a_drive_mounted_while_the_trash_is_shown_reloads_only_the_trash_tabs() {
    let (mut w, rx) = watcher();
    let t = Temp::new("trash-mount");
    w.trash = Some(flit_platform_linux::Trash::new(t.path().join("Trash"), unsafe { libc::getuid() }));
    w.watch(61, 1, Some(&FsPath::recycle_bin()));
    w.watch(62, 1, Some(&fs_path(t.path())));
    while rx.try_recv().is_ok() {}
    rescan_trash(&w.trash_tabs, &w.events, &w.wake);
    let got: Vec<ProviderEvent> = std::iter::from_fn(|| rx.recv_timeout(Duration::from_millis(100)).ok()).collect();
    assert!(matches!(got.as_slice(), [ProviderEvent::Rescan { tab: 61, gen: 1 }]), "{got:?}");
    w.watch(61, 2, Some(&fs_path(t.path())));
    rescan_trash(&w.trash_tabs, &w.events, &w.wake);
    assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
}

#[test]
fn raising_the_watch_limit_asks_once_and_survives_a_reboot() {
    assert_eq!(raised_limit(Some(8192)), WATCH_LIMIT_TARGET);
    assert_eq!(raised_limit(None), WATCH_LIMIT_TARGET);
    assert_eq!(raised_limit(Some(WATCH_LIMIT_TARGET)), 2 * WATCH_LIMIT_TARGET, "a limit already at the target still grows");
    let args = raise_args(524_288);
    assert_eq!(&args[..2], ["/bin/sh", "-c"]);
    assert_eq!(&args[3..], ["sh", "524288", WATCH_LIMIT_CONF]);
    assert!(args[2].contains("sysctl -q -w fs.inotify.max_user_watches") && args[2].contains("> \"$2\""), "{}", args[2]);
    assert_eq!(raise_outcome(524_288, Some(0), ""), WatchLimit::Raised(524_288));
}

#[test]
fn a_dismissed_password_prompt_is_quiet_and_other_failures_are_explained() {
    assert_eq!(raise_outcome(1, Some(126), ""), WatchLimit::Cancelled);
    assert_eq!(raise_outcome(1, Some(127), "Error executing command as another user: Not authorized\n"), WatchLimit::Failed("Error executing command as another user: Not authorized".into()));
    assert_eq!(raise_outcome(1, Some(1), ""), WatchLimit::Failed("pkexec exit code 1".into()));
    assert!(matches!(raise_outcome(1, None, ""), WatchLimit::Failed(_)));
}

#[test]
fn missing_watch_limit_authorization_names_its_package_and_present_helper_stays_usable() {
    crate::temp::with_tools(&[], || {
        let outcome = raise_watch_limit();
        assert_eq!(outcome, WatchLimit::Failed(crate::shell::tool_missing("pkexec").message));
        let WatchLimit::Failed(message) = outcome else { panic!("the helper should be missing") };
        crate::temp::assert_missing(&message, "pkexec");
    });
    crate::temp::with_tools(&["pkexec"], || {
        assert!(matches!(raise_watch_limit(), WatchLimit::Raised(_)));
    });
}

#[test]
fn editing_the_shown_folders_directory_file_drops_its_remembered_icon() {
    let t = Temp::new("dot-directory-watch");
    let dir = t.path().join("Shown");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join(".directory"), "[Desktop Entry]\nIcon=folder-red\n").unwrap();
    let (mut w, rx) = watcher();
    w.watch(11, 1, Some(&fs_path(&dir)));
    let _ = crate::folder_icons::sources(&dir);
    t.file("Shown/other.txt", 3);
    let saw = |name: &[u8]| std::iter::from_fn(|| rx.recv_timeout(Duration::from_millis(300)).ok()).any(|e| matches!(e, ProviderEvent::Changes { tab: 11, changes, .. } if changes.iter().any(|c| c.name == name)));
    assert!(saw(b"other.txt"));
    assert!(crate::folder_icons::remembered(&dir), "other files leave the icon alone");
    std::fs::write(dir.join(".directory"), "[Desktop Entry]\nIcon=folder-tan\n").unwrap();
    assert!(saw(b".directory"));
    assert!(!crate::folder_icons::remembered(&dir));
}
