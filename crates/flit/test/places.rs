use super::*;
use flit_core::ui::{Drive, Recent};
use std::time::{Duration, Instant};

struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp(tag: &str) -> Temp {
    let d = std::env::temp_dir().join(format!("flit-places-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    Temp(d)
}

fn path(s: &str) -> FsPath {
    FsPath::parse(s).unwrap()
}

fn places() -> Places {
    Places {
        folders: vec![(KnownFolder::Downloads, Location::from_local(path(r"C:\Users\me\Downloads")))],
        drives: vec![Drive { path: path(r"D:\"), label: "Data".into(), total: 0, free: 0, file_system: String::new(), removable: false, unmounted: false, kind: None, remote: None }],
        wsl: vec!["Ubuntu".into()],
        recycle_bin: true,
        recent: vec![Recent { name: "notes.txt".into(), target: path(r"C:\notes.txt"), dir: false, at: 7 }],
        ..Default::default()
    }
}

fn request(key: u64, gen: u64, kind: IconKind) -> IconRequest {
    IconRequest { key, kind, path: path(r"C:\Windows"), size: 20, gen, row: 0 }
}

fn icon(seed: u8) -> Bitmap {
    Bitmap { width: 20, height: 20, rgba: vec![seed; 20 * 20 * 4] }
}

#[test]
fn the_sidebar_comes_back_from_the_last_run_before_anything_is_collected() {
    let d = temp("snapshot");
    let file = d.0.join(PLACES_FILE);
    store(&file, &encode(&places()).unwrap());
    assert_eq!(load_places(&file), Some(places()));
    let mut with_business = places();
    with_business.business_onedrive.push(("Example".into(), Location::from_local(path(r"D:\OneDrive - Example"))));
    store(&file, &encode_places(&with_business).unwrap());
    assert_eq!(load_places(&file), Some(with_business));
    assert_eq!(load::<Places>(&file), Some(places()), "the old reader still sees the original places");
    std::fs::write(&file, b"\x02garbage").unwrap();
    assert_eq!(load_places(&file), None, "a snapshot from another version is ignored");
}

#[test]
fn chrome_and_file_type_icons_are_kept_and_they_survive_a_restart() {
    let d = temp("icons");
    let file = d.0.join(ICONS_FILE);
    let mut icons = KeptIcons::load(Some(file.clone()));
    icons.keep(&request(1, 0, IconKind::Place), &icon(1));
    icons.keep(&request(2, 5, IconKind::Type), &icon(2));
    icons.keep(&request(3, 0, IconKind::Thumbnail), &icon(3));
    icons.keep(&request(4, 5, IconKind::Place), &icon(4));
    icons.keep(&IconRequest { size: 256, ..request(5, 5, IconKind::Folder) }, &icon(5));
    icons.keep(&request(6, 5, IconKind::CustomFolder), &icon(6));
    icons.keep(&request(1, 0, IconKind::Place), &icon(9));
    icons.finish();
    let previous: Vec<_> = icons.kept.iter().map(|i| (i.key, i.kind, &i.path, i.size, i.image.as_ref())).collect();
    assert_eq!(std::fs::read(&file).unwrap(), postcard::to_stdvec(&(SNAPSHOT_VERSION, previous)).unwrap());
    let back = KeptIcons::load(Some(file));
    assert_eq!(back.kept.iter().map(|k| (k.key, k.image.rgba[0])).collect::<Vec<_>>(), vec![(2, 2), (1, 9)]);
    assert!(back.kept.iter().all(|k| k.request().gen == 0));
}

#[test]
fn the_kept_icons_stay_bounded() {
    let mut icons = KeptIcons::load(None);
    for k in 0..KEPT_ICONS as u64 + 10 {
        icons.keep(&request(k, 0, IconKind::Place), &icon(0));
    }
    assert_eq!(icons.kept.len(), KEPT_ICONS);
    assert_eq!(icons.kept[0].key, 10, "the oldest go first");
}

#[test]
#[cfg_attr(debug_assertions, ignore)]
fn loading_the_kept_sidebar_fits_in_a_frame() {
    let d = temp("budget");
    let mut icons = KeptIcons::load(Some(d.0.join(ICONS_FILE)));
    for k in 0..KEPT_ICONS as u64 {
        icons.keep(&request(k, 0, IconKind::Place), &icon(k as u8));
    }
    icons.finish();
    let file = d.0.join(PLACES_FILE);
    store(&file, &encode(&places()).unwrap());
    let t = Instant::now();
    let back = KeptIcons::load(Some(d.0.join(ICONS_FILE)));
    let snapshot = load::<Places>(&file);
    let took = t.elapsed();
    assert_eq!((back.kept.len(), snapshot.is_some()), (KEPT_ICONS, true));
    assert!(took < Duration::from_millis(8), "{took:?}");
}

#[test]
fn deleted_places_count_as_gone_but_places_on_an_offline_root_stay() {
    let dir = temp("gone");
    let kept = dir.0.join("kept");
    std::fs::create_dir_all(&kept).unwrap();
    let fs = |p: &Path| FsPath::parse(p.to_str().unwrap()).unwrap();
    assert!(!gone(&fs(&kept)));
    assert!(gone(&fs(&dir.0.join("deleted"))));
    assert!(gone(&fs(&dir.0.join("deleted.txt"))));
    if cfg!(windows) {
        let free = (b'H'..=b'Z').rev().map(|c| format!("{}:\\", c as char)).find(|r| std::fs::metadata(r).is_err()).unwrap();
        assert!(!gone(&FsPath::parse(&format!("{free}Photos")).unwrap()), "a bookmark on a drive that is not connected is kept");
    }
    let docs = FsPath::parse(r"\\server\share\docs").unwrap();
    assert!(!missing(&docs, |_| false), "a bookmark on an unreachable share is kept");
    assert!(missing(&docs, |p| p.is_root()), "one deleted from a reachable share is gone");
    for stick in ["/run/media/u/STICK", "/media/u/STICK", "/media/STICK", "/mnt/disk"] {
        let stick = FsPath::parse(stick).unwrap();
        assert!(!missing(&stick, |p| *p != stick), "a bookmark on an unmounted drive is kept");
        let inside = stick.join(b"folder").join(b"deleted");
        assert!(missing(&inside, |p| *p != inside), "one deleted from a mounted drive is gone");
    }
}

#[test]
fn one_drive_is_listed_only_when_its_folder_exists() {
    let t = temp("onedrive");
    let here = |p: &Path| Location::from_local(FsPath::parse(&p.to_string_lossy()).unwrap());
    assert!(!shown(KnownFolder::OneDrive, &here(&t.0)), "OneDrive that was never set up is hidden");
    std::fs::create_dir_all(&t.0).unwrap();
    assert!(shown(KnownFolder::OneDrive, &here(&t.0)));
    assert!(shown(KnownFolder::Downloads, &here(&t.0.join("missing"))), "other known folders are listed as before");
}

#[test]
fn content_and_emblems_do_not_pollute_the_persisted_icon_cache() {
    for kind in [IconKind::Content, IconKind::LinkEmblem, IconKind::UnreadableEmblem] {
        assert!(!worth_keeping(&request(0, 0, kind)));
    }
    assert!(worth_keeping(&request(0, 0, IconKind::Type)));
}

#[test]
fn places_requests_and_results_retain_distinct_window_ids() {
    let (requests, jobs) = unbounded();
    let (send, results) = unbounded();
    let mut worker = PlacesWorker { requests, results, current: Arc::default(), pending: None };
    worker.pin(1, vec![]);
    worker.pin(2, vec![]);
    for job in jobs.try_iter() {
        if let Job::Pin(id, _) = job {
            send.send(Reply::Pin(id, vec![], vec![])).unwrap();
        }
    }
    send.send(Reply::Failed(1, "failed".into())).unwrap();
    assert!(matches!(worker.poll().as_slice(), [Reply::Pin(1, ..), Reply::Pin(2, ..), Reply::Failed(1, _)]));
}
