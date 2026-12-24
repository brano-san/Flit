use super::*;
use crate::temp::Temp;
use crossbeam_channel::{unbounded, Receiver};

fn notify() -> (Notify<u32>, Receiver<(u32, Notice)>) {
    let (tx, rx) = unbounded();
    (Notify::new(move |k, n| tx.send((k, n)).unwrap()).unwrap(), rx)
}

#[test]
fn dropping_idle_and_active_watchers_releases_readers_and_descriptors() {
    let dir = Temp::new("notify-drop");
    let mut resources = Vec::new();
    for key in 0..16 {
        let (watcher, receiver) = notify();
        if key % 2 == 0 {
            watcher.watch(key, dir.path()).unwrap();
        }
        resources.push((Arc::downgrade(&watcher.fd), receiver));
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while resources.iter().any(|(fd, rx)| fd.strong_count() != 0 || !matches!(rx.try_recv(), Err(crossbeam_channel::TryRecvError::Disconnected))) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let descriptors = resources.iter().filter(|(fd, _)| fd.strong_count() != 0).count();
    let readers = resources.iter().filter(|(_, rx)| !matches!(rx.try_recv(), Err(crossbeam_channel::TryRecvError::Disconnected))).count();
    assert_eq!((descriptors, readers), (0, 0));
}

#[test]
fn overflow_rescans_allow_callbacks_to_change_subscriptions() {
    let dir = Temp::new("notify-rescan");
    let (watcher, _rx) = notify();
    watcher.watch(1, dir.path()).unwrap();
    watcher.watch(2, dir.path()).unwrap();
    flush(&watcher.watches, HashMap::new(), true, Delivery::Detailed, &|key, notice| {
        assert!(matches!(notice, Notice::Rescan));
        assert!(watcher.watches.try_lock().is_ok());
        assert!(watcher.unwatch(&key));
    });
    assert!(lock(&watcher.watches).keys.is_empty());
}

fn settle(rx: &Receiver<(u32, Notice)>, key: u32) -> (HashMap<Vec<u8>, DirChange>, bool) {
    let mut last = HashMap::new();
    let mut rescan = false;
    while let Ok((k, n)) = rx.recv_timeout(Duration::from_millis(400)) {
        if k != key {
            continue;
        }
        match n {
            Notice::Changes(changes) => changes.into_iter().for_each(|c| {
                last.insert(c.name.clone(), c);
            }),
            Notice::Rescan => rescan = true,
        }
    }
    (last, rescan)
}

#[test]
fn changes_carry_final_state_and_metadata() {
    let t = Temp::new("notify");
    t.file("gone", 1);
    t.file("touched", 1);
    let (n, rx) = notify();
    n.watch(1, t.path()).unwrap();
    t.file("new", 3);
    std::fs::write(t.path().join("touched"), b"12345").unwrap();
    std::fs::remove_file(t.path().join("gone")).unwrap();
    t.file("flash", 1);
    std::fs::remove_file(t.path().join("flash")).unwrap();
    std::fs::rename(t.path().join("new"), t.path().join(OsStr::from_bytes(b"re\xFFnamed"))).unwrap();
    let (last, rescan) = settle(&rx, 1);
    assert!(!rescan);
    let kind = |name: &[u8]| last.get(name).map(|c| c.kind.clone());
    assert_eq!(kind(b"gone"), Some(ChangeKind::Removed));
    assert_eq!(kind(b"flash"), Some(ChangeKind::Removed));
    assert_eq!(kind(b"new"), Some(ChangeKind::Removed));
    assert_eq!(kind(b"re\xFFnamed"), Some(ChangeKind::Added));
    assert_eq!(last[&b"re\xFFnamed"[..]].meta.unwrap().size, 3);
    assert_eq!(last[&b"touched"[..]].meta.unwrap().size, 5);
}

#[test]
fn shared_directories_and_unwatch() {
    let t = Temp::new("notify-shared");
    let (n, rx) = notify();
    n.watch(1, t.path()).unwrap();
    n.watch(2, t.path()).unwrap();
    t.file("a", 1);
    let mut keys: Vec<u32> = std::iter::from_fn(|| rx.recv_timeout(Duration::from_millis(400)).ok()).map(|(k, _)| k).collect();
    keys.sort();
    keys.dedup();
    assert_eq!(keys, [1, 2]);
    assert!(n.unwatch(&1));
    assert!(!n.unwatch(&1));
    t.file("b", 1);
    let keys: Vec<u32> = std::iter::from_fn(|| rx.recv_timeout(Duration::from_millis(400)).ok()).map(|(k, _)| k).collect();
    assert!(!keys.is_empty() && keys.iter().all(|&k| k == 2), "{keys:?}");
    assert!(n.unwatch(&2));
    t.file("c", 1);
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
}

#[test]
fn deleting_the_watched_folder_asks_for_a_rescan() {
    let t = Temp::new("notify-self");
    let sub = t.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let (n, rx) = notify();
    n.watch(5, &sub).unwrap();
    std::fs::remove_dir(&sub).unwrap();
    assert!(settle(&rx, 5).1);
    assert!(n.watch(6, &sub).is_err());
}

fn event(wd: i32, mask: u32, name: &[u8]) -> Vec<u8> {
    let len = name.len().div_ceil(16) * 16;
    let mut e = Vec::new();
    e.extend(wd.to_ne_bytes());
    e.extend(mask.to_ne_bytes());
    e.extend(0u32.to_ne_bytes());
    e.extend((len as u32).to_ne_bytes());
    e.extend(name);
    e.resize(HEADER + len, 0);
    e
}

#[test]
fn directory_permissions_rescan_the_watch_while_named_attributes_stay_incremental() {
    let (mut pending, mut overflow) = (HashMap::new(), false);
    parse(&event(1, libc::IN_ATTRIB | libc::IN_ISDIR, b"docs"), &mut pending, &mut overflow);
    parse(&event(2, libc::IN_ATTRIB | libc::IN_ISDIR, b""), &mut pending, &mut overflow);
    assert!(!overflow);
    assert!(!pending[&1].rescan && pending[&1].names == [b"docs".to_vec()]);
    assert!(pending[&2].rescan);
}

#[test]
fn queue_overflow_and_truncated_events_ask_for_a_full_rescan() {
    let whole = event(1, libc::IN_CREATE, b"a.txt");
    let (mut pending, mut overflow) = (HashMap::new(), false);
    parse(&whole, &mut pending, &mut overflow);
    assert!(!overflow && pending[&1].names == [b"a.txt".to_vec()]);
    for buf in [event(-1, libc::IN_Q_OVERFLOW, b""), [whole.clone(), event(1, libc::IN_CREATE, b"b.txt")[..HEADER + 3].to_vec()].concat(), [whole.clone(), vec![0; 5]].concat()] {
        let (mut pending, mut overflow) = (HashMap::new(), false);
        parse(&buf, &mut pending, &mut overflow);
        assert!(overflow, "{buf:?}");
    }
}

#[test]
fn changes_honour_the_dot_hidden_list_and_editing_it_rescans() {
    let t = Temp::new("notify-dothidden");
    std::fs::write(t.path().join(".hidden"), b"secret\n").unwrap();
    let (n, rx) = notify();
    n.watch(4, t.path()).unwrap();
    t.file("secret", 1);
    t.file("plain", 1);
    let (last, rescan) = settle(&rx, 4);
    assert!(!rescan);
    assert_ne!(last[&b"secret"[..]].meta.unwrap().attrs & flit_core::listing::attr::HIDDEN, 0);
    assert_eq!(last[&b"plain"[..]].meta.unwrap().attrs & flit_core::listing::attr::HIDDEN, 0);
    std::fs::write(t.path().join(".hidden"), b"secret\nplain\n").unwrap();
    let (_, rescan) = settle(&rx, 4);
    assert!(rescan);
}

#[test]
fn launcher_names_follow_renames_new_launchers_and_trust_changes() {
    use std::os::unix::fs::PermissionsExt;
    let t = Temp::new("notify-launchers");
    let launcher = |name: &str, mode: u32| {
        let path = t.path().join(name);
        std::fs::write(&path, "[Desktop Entry]\nType=Application\nName=Firefox\nExec=firefox\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    launcher("firefox.desktop", 0o700);
    let (n, rx) = notify();
    n.watch(1, t.path()).unwrap();
    std::fs::rename(t.path().join("firefox.desktop"), t.path().join("web.desktop")).unwrap();
    launcher("untrusted.desktop", 0o600);
    launcher("later.desktop", 0o600);
    std::fs::set_permissions(t.path().join("later.desktop"), std::fs::Permissions::from_mode(0o700)).unwrap();
    t.file("plain.txt", 3);
    let (last, rescan) = settle(&rx, 1);
    assert!(!rescan);
    assert_eq!(last[&b"web.desktop"[..]].label, Label::Set("Firefox".into()));
    assert_eq!(last[&b"firefox.desktop"[..]].kind, ChangeKind::Removed);
    assert_eq!(last[&b"untrusted.desktop"[..]].label, Label::Clear);
    assert_eq!(last[&b"later.desktop"[..]].label, Label::Set("Firefox".into()));
    assert_eq!(last[&b"plain.txt"[..]].label, Label::Keep);
    std::fs::set_permissions(t.path().join("web.desktop"), std::fs::Permissions::from_mode(0o600)).unwrap();
    let (last, _) = settle(&rx, 1);
    assert_eq!(last[&b"web.desktop"[..]].label, Label::Clear, "a launcher that is no longer trusted loses its name");
}

#[test]
fn staged_writes_do_not_wake_subscribers_and_one_subscriber_takes_the_original_names() {
    let dir = Temp::new("notify-batch");
    let keys = vec![1, 2];
    let watches = Mutex::new(Watches { dirs: HashMap::from([(1, (dir.path().to_owned(), keys))]), keys: HashMap::new() });
    let (mut pending, mut overflow) = (HashMap::new(), false);
    let (tx, rx) = unbounded();
    let emit = |key, notice| tx.send((key, notice)).unwrap();
    for _ in 0..100 {
        parse(&event(1, libc::IN_MODIFY, b".flit-stage-data.flit-partial"), &mut pending, &mut overflow);
        flush(&watches, std::mem::take(&mut pending), overflow, Delivery::Detailed, &emit);
    }
    let empty = rx.try_iter().count();
    for i in 0..256 {
        let bytes = event(1, libc::IN_DELETE, format!("name{i}").as_bytes());
        parse(&bytes, &mut pending, &mut overflow);
        parse(&bytes, &mut pending, &mut overflow);
    }
    let names: Vec<_> = pending[&1].names.iter().map(|name| name.as_ptr()).collect();
    flush(&watches, pending, overflow, Delivery::Detailed, &emit);
    let mut reused = 0;
    for key in [1, 2] {
        let (actual, Notice::Changes(changes)) = rx.try_recv().unwrap() else { panic!("unexpected rescan") };
        assert_eq!((actual, changes.len()), (key, 256));
        for (i, change) in changes.iter().enumerate() {
            assert_eq!(change.name, format!("name{i}").as_bytes());
            reused += usize::from(change.name.as_ptr() == names[i]);
        }
    }
    assert_eq!((empty, reused), (0, 256));
}

#[test]
fn dirty_batches_emit_the_same_keys_as_detailed_batches_without_records() {
    let dir = Temp::new("dirty-batches");
    let watches = Mutex::new(Watches { dirs: HashMap::from([(1, (dir.path().to_owned(), vec![1, 2])), (2, (dir.path().to_owned(), vec![3]))]), keys: HashMap::from([(1, 1), (2, 1), (3, 2)]) });
    let stage = event(2, libc::IN_CREATE, b".flit-stage-data.flit-partial");
    let named = event(1, libc::IN_MODIFY, b"file");
    for (bytes, expected) in [
        (stage.clone(), vec![]),
        ([named.clone(), named, stage].concat(), vec![1, 2]),
        (event(2, libc::IN_ATTRIB, b""), vec![3]),
        (event(1, libc::IN_DELETE, b".hidden"), vec![1, 2]),
        (event(2, libc::IN_IGNORED, b""), vec![3]),
        (event(-1, libc::IN_Q_OVERFLOW, b""), vec![1, 2, 3]),
    ] {
        for delivery in [Delivery::Detailed, Delivery::Dirty] {
            let (mut pending, mut overflow) = (HashMap::new(), false);
            parse(&bytes, &mut pending, &mut overflow);
            let keys = std::cell::RefCell::new(Vec::new());
            flush(&watches, pending, overflow, delivery, &|key, notice| {
                if delivery == Delivery::Dirty {
                    assert!(matches!(notice, Notice::Rescan));
                }
                keys.borrow_mut().push(key);
            });
            let mut keys = keys.into_inner();
            keys.sort_unstable();
            assert_eq!(keys, expected);
        }
    }
}

#[test]
fn a_folder_renamed_elsewhere_reports_changes_under_its_new_path() {
    let t = Temp::new("notify-renamed");
    std::fs::create_dir_all(t.path().join("p/a")).unwrap();
    let (n, rx) = notify();
    n.watch(1, &t.path().join("p/a")).unwrap();
    std::fs::rename(t.path().join("p"), t.path().join("q")).unwrap();
    n.watch(2, &t.path().join("q/a")).unwrap();
    std::fs::write(t.path().join("q/a/new"), b"hello").unwrap();
    let (changes, _) = settle(&rx, 2);
    let change = &changes[&b"new"[..]];
    assert_eq!((&change.kind, change.meta.map(|m| m.size)), (&ChangeKind::Added, Some(5)));
}
