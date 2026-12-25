use super::*;
use flit_core::attr;
use std::sync::Mutex;

type Step = Result<Option<Vec<(u64, &'static str)>>, String>;

#[derive(Clone, Default)]
struct Script {
    scans: Arc<Mutex<u32>>,
    changes: Arc<Mutex<Vec<Step>>>,
    plugged: Arc<Mutex<Option<Vec<&'static str>>>>,
    disk: Arc<Mutex<&'static str>>,
    listed: Arc<Mutex<u32>>,
    refreshed: Arc<Mutex<u32>>,
}

struct Fake(Script);

impl IndexSource for Fake {
    fn new() -> Result<Self, PlatformError> {
        Ok(Fake(Script::default()))
    }
    fn volumes(&self) -> Result<Vec<VolumeInfo>, PlatformError> {
        *self.0.listed.lock().unwrap() += 1;
        let ids = self.0.plugged.lock().unwrap().clone().unwrap_or_else(|| vec!["T:"]);
        Ok(ids.into_iter().map(|id| VolumeInfo { id: id.into(), label: String::new(), file_system: "TEST".into(), files: 0, state: VolumeState::Scanning { progress: 0.0 } }).collect())
    }
    fn snapshot_key(&self, volume: &str) -> String {
        format!("{volume}{}", self.0.disk.lock().unwrap())
    }
    fn refresh(&mut self) -> bool {
        *self.0.refreshed.lock().unwrap() += 1;
        self.0.plugged.lock().unwrap().is_some()
    }
    fn scan<S: IndexSink>(&mut self, _: &str, sink: &mut S) -> Result<Checkpoint, PlatformError> {
        let n = {
            let mut s = self.0.scans.lock().unwrap();
            *s += 1;
            *s
        };
        sink.upsert(&IndexRecord { id: 5, parent: 5, name: b".", size: 0, modified: 0, attrs: attr::DIR });
        for k in 0..10 {
            let name = format!("scan{n}-{k}.txt");
            sink.upsert(&IndexRecord { id: 100 + k, parent: 5, name: name.as_bytes(), size: k, modified: 0, attrs: 0 });
            sink.progress(k + 1, 10);
        }
        Ok(Checkpoint { journal: n as u64, next: 0 })
    }
    fn changes<S: IndexSink>(&mut self, _: &str, from: Checkpoint, sink: &mut S) -> Result<Option<Checkpoint>, PlatformError> {
        let step = { self.0.changes.lock().unwrap().pop() };
        match step {
            None => Ok(Some(from)),
            Some(Err(e)) => Err(PlatformError::new(5, e)),
            Some(Ok(None)) => Ok(None),
            Some(Ok(Some(items))) => {
                for (id, name) in items {
                    if name.is_empty() {
                        sink.remove(id);
                    } else {
                        sink.upsert(&IndexRecord { id, parent: 5, name: name.as_bytes(), size: 1, modified: 0, attrs: 0 });
                    }
                }
                Ok(Some(Checkpoint { next: from.next + 1, ..from }))
            }
        }
    }
}

fn start_fast(source: Fake, shared: &Arc<SharedIndex>, snapshots: Option<&Path>) -> std::thread::JoinHandle<()> {
    let (shared, snapshots) = (shared.clone(), snapshots.map(Path::to_path_buf));
    std::thread::spawn(move || run(source, shared, snapshots, Pace { poll: Duration::from_millis(20), volumes: Duration::from_millis(100) }))
}

fn wait_for_refreshes(script: &Script, more: u32) {
    let seen = *script.refreshed.lock().unwrap();
    wait_until("the next look at the volumes", || *script.refreshed.lock().unwrap() >= seen + more);
}

fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn names(shared: &SharedIndex) -> Vec<String> {
    let e = shared.read();
    let Some(v) = e.volumes.first() else { return Vec::new() };
    let mut out: Vec<String> = (0..v.len() as u32).filter(|&i| v.listed(i)).map(|i| String::from_utf8_lossy(v.name(i)).into_owned()).collect();
    out.sort();
    out
}

#[test]
fn scans_applies_changes_and_rescans() {
    let script = Script::default();
    script.changes.lock().unwrap().extend([Ok(None), Ok(Some(vec![(100, ""), (500, "added.txt")]))]);
    let shared = SharedIndex::new();
    start_indexer(Fake(script.clone()), shared.clone(), None).unwrap();
    wait_until("the first scan", || shared.status().1.first().is_some_and(|v| v.state == VolumeState::Ready));
    assert_eq!(shared.status().1[0].files, 10);
    wait_until("the change batch", || names(&shared).contains(&"added.txt".to_string()));
    assert!(!names(&shared).contains(&"scan1-0.txt".to_string()));
    wait_until("the rescan", || *script.scans.lock().unwrap() == 2 && names(&shared).iter().all(|n| n.starts_with("scan2")));
    assert_eq!(names(&shared).len(), 10);
    assert_eq!(shared.read().volumes.len(), 1);
    script.changes.lock().unwrap().push(Err("volume went away".into()));
    wait_until("the error state", || matches!(&shared.status().1[0].state, VolumeState::Error(m) if m == "volume went away"));
}

#[test]
fn snapshots_let_a_restart_resume_without_scanning() {
    let dir = std::env::temp_dir().join(format!("flit-snapshots-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let file = dir.join(snapshot::file_name("T:"));
    let first = Script::default();
    let shared = SharedIndex::new();
    let indexer = start_fast(Fake(first.clone()), &shared, Some(&dir));
    wait_until("the snapshot after the first scan", || file.exists());
    let (_, cp) = snapshot::load(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(cp, Checkpoint { journal: 1, next: 0 });
    drop(shared);
    indexer.join().unwrap();
    let second = Script::default();
    second.changes.lock().unwrap().push(Ok(Some(vec![(500, "after-restart.txt")])));
    let shared = SharedIndex::new();
    let indexer = start_fast(Fake(second.clone()), &shared, Some(&dir));
    wait_until("the resumed change", || names(&shared).contains(&"after-restart.txt".to_string()));
    assert_eq!(*second.scans.lock().unwrap(), 0, "the snapshot replaces the scan");
    assert!(names(&shared).contains(&"scan1-9.txt".to_string()));
    assert_eq!(shared.status().1[0].state, VolumeState::Ready);
    wait_until("the caught-up snapshot", || std::fs::read(&file).ok().and_then(|b| snapshot::load(&b).ok()).is_some_and(|(v, _)| (0..v.len() as u32).any(|i| v.name(i) == b"after-restart.txt")));
    drop(shared);
    indexer.join().unwrap();
    std::fs::write(&file, b"garbage").unwrap();
    let third = Script::default();
    let shared = SharedIndex::new();
    let indexer = start_fast(Fake(third.clone()), &shared, Some(&dir));
    wait_until("a scan instead of the damaged snapshot", || *third.scans.lock().unwrap() == 1 && shared.status().1[0].state == VolumeState::Ready);
    drop(shared);
    indexer.join().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

fn snapshot_slot() -> Slot {
    let info = Fake::new().unwrap().volumes().unwrap().remove(0);
    Slot::new(info, "T:".into())
}

#[test]
fn a_busy_volume_finishes_its_snapshot_on_the_second_attempt() {
    let dir = std::env::temp_dir().join(format!("flit-snapshot-busy-{}", std::process::id()));
    let shared = SharedIndex::new();
    let mut v = empty_volume("T:");
    v.upsert(&IndexRecord { id: 5, parent: 5, name: b".", size: 0, modified: 0, attrs: attr::DIR });
    v.commit();
    shared.write().volumes.push(v);
    let cp = Checkpoint { journal: 7, next: 19 };
    let mut attempts = 0;
    snapshot_slot()
        .save_snapshot(&dir, &shared, cp, |path| {
            attempts += 1;
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let mut engine = shared.write();
                    let v = engine.volume_mut("T:").unwrap();
                    v.upsert(&IndexRecord { id: 10, parent: 5, name: b"busy.txt", size: attempts, modified: 0, attrs: 0 });
                    assert!(v.commit());
                    engine.version += 1;
                });
            });
            std::fs::File::create(path)
        })
        .unwrap();
    assert_eq!(attempts, 2);
    let (saved, point) = load_snapshot(&dir, "T:", "T:").unwrap();
    assert_eq!(point, cp);
    assert_eq!(saved.live(), 1);
    assert_eq!(saved.sizes[saved.lookup(10).unwrap() as usize], 1);
    let engine = shared.read();
    let current = &engine.volumes[0];
    assert_eq!(current.sizes[current.lookup(10).unwrap() as usize], 2);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn snapshot_io_errors_do_not_trigger_a_locked_retry() {
    let dir = std::env::temp_dir().join(format!("flit-snapshot-io-error-{}", std::process::id()));
    let shared = SharedIndex::new();
    shared.write().volumes.push(empty_volume("T:"));
    let mut attempts = 0;
    let error = snapshot_slot()
        .save_snapshot(&dir, &shared, Checkpoint::default(), |_| {
            attempts += 1;
            Err::<std::fs::File, _>(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
        })
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    assert_eq!(attempts, 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn saving_a_snapshot_does_not_hold_the_index_during_disk_io() {
    let dir = std::env::temp_dir().join(format!("flit-snapshot-lock-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut v = empty_volume("T:");
    v.upsert(&IndexRecord { id: 5, parent: 5, name: b".", size: 0, modified: 0, attrs: attr::DIR });
    for k in 0..1_000_000u64 {
        let name = format!("some fairly long file name number {k}.txt");
        v.upsert(&IndexRecord { id: 100 + k, parent: 5, name: name.as_bytes(), size: k, modified: 0, attrs: 0 });
    }
    v.commit();
    let shared = SharedIndex::new();
    shared.write().volumes.push(v);
    let slot = snapshot_slot();
    let done = std::sync::atomic::AtomicBool::new(false);
    let (saved, waited) = std::thread::scope(|s| {
        let probe = s.spawn(|| {
            let mut worst = Duration::ZERO;
            while !done.load(std::sync::atomic::Ordering::Acquire) {
                let t = Instant::now();
                drop(shared.write());
                worst = worst.max(t.elapsed());
                std::thread::yield_now();
            }
            worst
        });
        let t = Instant::now();
        slot.save_snapshot(&dir, &shared, Checkpoint::default(), |path| std::fs::File::create(path)).unwrap();
        let saved = t.elapsed();
        done.store(true, std::sync::atomic::Ordering::Release);
        (saved, probe.join().unwrap())
    });
    std::fs::remove_dir_all(&dir).unwrap();
    eprintln!("BENCH snapshot save took {saved:?}, a writer waited at most {waited:?}");
    assert!(waited * 4 < saved * 3, "a writer waited {waited:?} of a {saved:?} save");
}

#[test]
fn volume_ids_map_to_roots() {
    assert_eq!(root_of("C:"), (br"C:\".to_vec(), b'\\'));
    assert_eq!(root_of(r"D:\data\tree"), (br"D:\data\tree".to_vec(), b'\\'));
    assert_eq!(root_of(r"/home/a\b"), (br"/home/a\b".to_vec(), b'/'));
    assert_eq!(root_of("/home/u"), (b"/home/u".to_vec(), b'/'));
}

fn ids(shared: &SharedIndex) -> (Vec<String>, Vec<String>) {
    let mut status: Vec<String> = shared.status().1.into_iter().map(|v| v.id).collect();
    let mut indexed: Vec<String> = shared.read().volumes.iter().map(|v| v.id.clone()).collect();
    status.sort();
    indexed.sort();
    (status, indexed)
}

fn ready(shared: &SharedIndex, id: &str) -> bool {
    shared.status().1.iter().any(|v| v.id == id && v.state == VolumeState::Ready && v.files == 10)
}

#[test]
fn a_drive_attached_later_is_indexed_and_a_detached_one_leaves_the_results() {
    let script = Script::default();
    let shared = SharedIndex::new();
    start_fast(Fake(script.clone()), &shared, None);
    wait_until("the first drive", || ready(&shared, "T:"));
    *script.plugged.lock().unwrap() = Some(vec!["T:", "U:"]);
    wait_until("the attached drive", || ready(&shared, "U:"));
    assert_eq!(ids(&shared), (vec!["T:".to_owned(), "U:".to_owned()], vec!["T:".to_owned(), "U:".to_owned()]));
    assert_eq!(*script.scans.lock().unwrap(), 2, "the drive that stayed is not scanned again");
    let version = shared.read().version;
    *script.plugged.lock().unwrap() = Some(vec!["U:"]);
    wait_until("the detached drive to leave", || ids(&shared) == (vec!["U:".to_owned()], vec!["U:".to_owned()]));
    assert!(shared.read().version > version, "open searches run again without the detached drive");
    assert!(ready(&shared, "U:"));
    assert_eq!(*script.scans.lock().unwrap(), 2);
}

#[test]
fn another_disk_under_the_same_name_replaces_the_old_one_s_files() {
    let script = Script::default();
    script.plugged.lock().unwrap().replace(vec!["T:"]);
    let shared = SharedIndex::new();
    start_fast(Fake(script.clone()), &shared, None);
    wait_until("the first disk", || ready(&shared, "T:"));
    wait_for_refreshes(&script, 2);
    assert_eq!(*script.scans.lock().unwrap(), 1, "an unchanged list rescans nothing");
    *script.disk.lock().unwrap() = "-other";
    wait_until("the other disk", || *script.scans.lock().unwrap() == 2 && ready(&shared, "T:"));
    assert!(names(&shared).iter().all(|n| n.starts_with("scan2")), "{:?}", names(&shared));
    assert_eq!(ids(&shared), (vec!["T:".to_owned()], vec!["T:".to_owned()]));
}

#[test]
fn a_source_with_fixed_volumes_is_never_asked_again() {
    let script = Script::default();
    let shared = SharedIndex::new();
    start_fast(Fake(script.clone()), &shared, None);
    wait_until("the drive", || ready(&shared, "T:"));
    wait_for_refreshes(&script, 2);
    assert_eq!(*script.listed.lock().unwrap(), 1);
    assert_eq!(ids(&shared), (vec!["T:".to_owned()], vec!["T:".to_owned()]));
}

#[test]
fn replay_only_changes_the_version_and_snapshot_when_a_record_changes() {
    let shared = SharedIndex::new();
    let info = Fake::new().unwrap().volumes().unwrap().remove(0);
    shared.write().volumes.push(empty_volume(&info.id));
    let replay = |changed: bool| {
        let mut feed = Feed::new(&shared, info.clone(), None);
        feed.next = Instant::now() + Duration::from_secs(60);
        feed.upsert(&IndexRecord { id: 5, parent: 5, name: b".", size: 0, modified: 0, attrs: attr::DIR });
        for id in 100..5100 {
            let name = format!("{id}.txt");
            let size = id + u64::from(changed && id == 4500);
            feed.upsert(&IndexRecord { id, parent: 5, name: name.as_bytes(), size, modified: 17, attrs: 0 });
        }
        feed.flush(VolumeState::Ready);
        feed.dirty
    };
    assert!(replay(false));
    let version = shared.read().version;
    assert!(!replay(false));
    assert_eq!(shared.read().version, version);
    assert!(replay(true));
    assert_eq!(shared.read().version, version + 1);
    assert!(!replay(true));
}

#[test]
fn files_created_and_deleted_for_a_long_time_do_not_grow_the_index() {
    let script = Script::default();
    let mut source = Fake(script.clone());
    let shared = SharedIndex::new();
    let _client = shared.clone();
    let mut slot = adopt(&source, &shared, None, source.volumes().unwrap()).remove(0);
    slot.step(&mut source, &shared, None);
    for round in 0..60u64 {
        let ids = 1000 + round * 20..1020 + round * 20;
        let created = ids.clone().map(|id| (id, "temporary.txt")).collect();
        let deleted = ids.map(|id| (id, "")).collect();
        script.changes.lock().unwrap().extend([Ok(Some(deleted)), Ok(Some(created))]);
        slot.step(&mut source, &shared, None);
        slot.step(&mut source, &shared, None);
        let e = shared.read();
        let v = &e.volumes[0];
        assert_eq!(v.live(), 10);
        assert!(v.len() <= v.live() + 1 + DEAD_FLOOR + 20, "{} slots after round {round}", v.len());
        assert!((100..110).all(|id| v.lookup(id).is_some()));
    }
}

struct Endless {
    scanned: Arc<Mutex<Vec<String>>>,
}

impl IndexSource for Endless {
    fn new() -> Result<Self, PlatformError> {
        Ok(Self { scanned: Arc::default() })
    }
    fn volumes(&self) -> Result<Vec<VolumeInfo>, PlatformError> {
        Ok(["T:", "U:"].map(|id| VolumeInfo { id: id.into(), label: String::new(), file_system: "TEST".into(), files: 0, state: VolumeState::Scanning { progress: 0.0 } }).into())
    }
    fn snapshot_key(&self, volume: &str) -> String {
        volume.into()
    }
    fn refresh(&mut self) -> bool {
        false
    }
    fn scan<S: IndexSink>(&mut self, volume: &str, sink: &mut S) -> Result<Checkpoint, PlatformError> {
        self.scanned.lock().unwrap().push(volume.into());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !sink.cancelled() && Instant::now() < deadline {
            sink.upsert(&IndexRecord { id: 5, parent: 5, name: b".", size: 0, modified: 0, attrs: attr::DIR });
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(Checkpoint::default())
    }
    fn changes<S: IndexSink>(&mut self, _: &str, from: Checkpoint, _: &mut S) -> Result<Option<Checkpoint>, PlatformError> {
        Ok(Some(from))
    }
}

#[test]
fn an_index_nobody_uses_stops_in_the_middle_of_a_scan_and_saves_nothing() {
    let dir = std::env::temp_dir().join(format!("flit-snapshots-abandoned-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let source = Endless::new().unwrap();
    let scanned = source.scanned.clone();
    let shared = SharedIndex::new();
    let (owner, snapshots) = (shared.clone(), dir.clone());
    let indexer = std::thread::spawn(move || run(source, owner, Some(snapshots), PACE));
    wait_until("the first scan", || !scanned.lock().unwrap().is_empty());
    let started = Instant::now();
    drop(shared);
    indexer.join().unwrap();
    assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
    assert_eq!(*scanned.lock().unwrap(), ["T:"]);
    assert!(!dir.exists(), "half a scan is not a snapshot");
}

#[test]
fn a_large_volume_is_saved_less_often_than_a_small_one() {
    for (records, seconds) in [(0, 300), (90_000, 300), (120_000, 400), (1_000_000, 3333), (50_000_000, 3600)] {
        assert_eq!(save_interval(records), Duration::from_secs(seconds), "{records}");
    }
    let dir = std::env::temp_dir().join(format!("flit-snapshot-pace-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let file = dir.join(snapshot::file_name("T:"));
    let script = Script::default();
    let mut source = Fake(script.clone());
    let shared = SharedIndex::new();
    let _client = shared.clone();
    let mut slot = adopt(&source, &shared, None, source.volumes().unwrap()).remove(0);
    let mut step = |slot: &mut Slot, dir: &Path, change: u64| {
        if change > 0 {
            script.changes.lock().unwrap().push(Ok(Some(vec![(change, "changed.txt")])));
        }
        slot.step(&mut source, &shared, Some(dir));
        let written = file.exists();
        let _ = std::fs::remove_file(&file);
        (written, slot.save_at.saturating_duration_since(Instant::now()).as_secs_f64().round() as u64)
    };
    assert_eq!(step(&mut slot, &dir, 0), (true, 300), "a finished scan is saved at once");
    assert_eq!(step(&mut slot, &dir, 500), (false, 300));
    slot.save_at = Instant::now();
    assert_eq!(step(&mut slot, &dir, 0), (true, 300), "the change is saved when its time comes");
    slot.save_at = Instant::now();
    assert!(!step(&mut slot, &dir, 0).0, "nothing changed since");
    {
        let mut e = shared.write();
        let v = e.volume_mut("T:").unwrap();
        for id in 1000..121_000u64 {
            v.upsert(&IndexRecord { id, parent: 5, name: b"many", size: 0, modified: 0, attrs: 0 });
        }
        v.commit();
    }
    slot.save_at = Instant::now();
    assert_eq!(step(&mut slot, &dir, 501), (true, 400));
    let blocked = dir.join("occupied");
    std::fs::write(&blocked, b"").unwrap();
    slot.save_at = Instant::now();
    assert_eq!(step(&mut slot, &blocked, 502), (false, 300), "a failed save is tried again soon");
    std::fs::remove_dir_all(&dir).unwrap();
}
