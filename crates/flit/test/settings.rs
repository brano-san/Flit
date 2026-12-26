use super::*;

#[test]
fn shutdown_drains_pending_background_state_and_settings_writes() {
    let root = std::env::temp_dir().join(format!("flit-bg-save-{}", std::process::id()));
    let path = root.join("settings.json");
    let state = root.join("state.bin");
    let (jobs, pending) = unbounded();
    let (reply, replies) = unbounded();
    let settings_file = path.clone();
    let worker = std::thread::spawn(move || work::<crate::P>(Some(settings_file), None, None, String::new(), pending, reply, Arc::new(|| {})));
    let mut settings = Settings { values: Vec::new(), unknown: Map::new(), replies, read_only: false, jobs: Some(jobs), thread: Some(worker) };
    let location = flit_core::Location::parse("/tmp").unwrap();
    let saved = crate::state::Saved::new(flit_core::ui::Persisted { path: location, ..Default::default() }, None);
    settings.send(Job::SaveState(store(&state), Box::new(saved)));
    settings.send(Job::Write("{\"after-close\":true}".into()));
    settings.finish();
    assert!(std::fs::metadata(state).unwrap().len() > 0);
    assert_eq!(std::fs::read_to_string(path).unwrap(), "{\"after-close\":true}");
    let _ = std::fs::remove_dir_all(root);
}
use std::time::Duration;

struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn store(path: &Path) -> Arc<Mutex<crate::state::Store>> {
    let loaded = crate::state::Saved::new(flit_core::ui::Persisted::default(), None);
    Arc::new(Mutex::new(crate::state::Store::new(path.to_owned(), &loaded)))
}

fn temp(tag: &str) -> Temp {
    let d = std::env::temp_dir().join(format!("flit-settings-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    Temp(d)
}

fn worker(path: &Path, first: &str) -> (Sender<Job>, Receiver<Reply>, JoinHandle<()>) {
    let (jobs, rx) = unbounded();
    let (tx, replies) = unbounded();
    let (path, first) = (path.to_path_buf(), first.to_owned());
    let thread = std::thread::spawn(move || work::<crate::P>(Some(path), None, None, first, rx, tx, Arc::new(|| {})));
    (jobs, replies, thread)
}

fn reply(r: &Receiver<Reply>) -> Reply {
    r.recv_timeout(Duration::from_secs(5)).expect("a reply")
}

#[test]
fn writes_are_atomic_coalesced_and_leave_no_temporary_files() {
    let d = temp("write");
    let file = d.0.join("Flit").join("settings.json");
    let (jobs, replies, thread) = worker(&file, "");
    for k in 0..50 {
        jobs.send(Job::Write(format!("{{\"n\": {k}}}"))).unwrap();
    }
    jobs.send(Job::Check).unwrap();
    drop(jobs);
    thread.join().unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{\"n\": 49}");
    assert!(replies.try_recv().is_err(), "our own write is not reported as a change");
    let names: Vec<_> = std::fs::read_dir(file.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names, ["settings.json"]);
}

#[test]
fn edits_from_outside_are_reported_once_and_broken_files_are_backed_up() {
    let d = temp("check");
    let file = d.0.join("settings.json");
    write_atomic(&file, b"{}").unwrap();
    std::fs::write(&file, "{\"files.show_hidden\": true}").unwrap();
    let (jobs, replies, thread) = worker(&file, "{}");
    jobs.send(Job::Check).unwrap();
    jobs.send(Job::Check).unwrap();
    jobs.send(Job::Import(7, d.0.join("missing.json"))).unwrap();
    assert!(matches!(reply(&replies), Reply::Changed(t) if t.contains("show_hidden")));
    assert!(matches!(reply(&replies), Reply::Imported(7, Err(_))), "both checks ran before the file changes again");
    std::fs::write(&file, "{ broken").unwrap();
    jobs.send(Job::Backup).unwrap();
    jobs.send(Job::Write("{\"fresh\": 1}".into())).unwrap();
    let export = d.0.join("out").join("flit-settings.json");
    jobs.send(Job::Export(7, export.clone(), "{\"tags\": []}".into(), false)).unwrap();
    jobs.send(Job::Import(7, export.clone())).unwrap();
    jobs.send(Job::Import(7, d.0.join("missing.json"))).unwrap();
    assert!(matches!(reply(&replies), Reply::Exported(7,Ok(p)) if p == export));
    assert!(matches!(reply(&replies), Reply::Imported(7, Ok(doc)) if !doc.broken && doc.values.is_empty() && doc.tags.is_empty()));
    assert!(matches!(reply(&replies), Reply::Imported(7, Err(_))));
    drop(jobs);
    thread.join().unwrap();
    assert!(replies.try_recv().is_err(), "the second check saw nothing new");
    assert_eq!(std::fs::read_to_string(d.0.join("settings.broken.json")).unwrap(), "{ broken");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{\"fresh\": 1}");
}

#[test]
fn export_writes_a_new_file_but_asks_before_replacing_and_refuses_folders() {
    let d = temp("export");
    let to = d.0.join("out.json");
    assert!(matches!(export(7,to.clone(), "one".into(), false), Reply::Exported(7,Ok(p)) if p == to));
    assert_eq!(std::fs::read_to_string(&to).unwrap(), "one");
    assert!(matches!(export(7,to.clone(), "two".into(), false), Reply::ExportExists { size: 3, modified, .. } if modified > 0));
    assert_eq!(std::fs::read_to_string(&to).unwrap(), "one", "an existing file is not touched without an answer");
    assert!(matches!(export(7, to.clone(), "two".into(), true), Reply::Exported(7, Ok(_))));
    assert_eq!(std::fs::read_to_string(&to).unwrap(), "two");
    assert!(matches!(export(7,d.0.clone(), "three".into(), true), Reply::Exported(7,Err(e)) if e.ends_with("is a folder")));
}

#[test]
fn the_file_is_written_only_when_it_is_missing_broken_incomplete_or_wrong() {
    let d = temp("adopt");
    let file = d.0.join("settings.json");
    let defaults = settings::defaults().to_vec();
    let full = settings::render(&defaults, &Map::new(), None);
    for (text, written) in [(None, true), (Some("{ nope".to_owned()), true), (Some("{\"files.show_hidden\": true}".to_owned()), true), (Some(full.replace("\"files.size_units\": \"binary\"", "\"files.size_units\": \"metric\"")), true), (Some(full.clone()), false)] {
        let _ = std::fs::remove_dir_all(&d.0);
        if let Some(t) = &text {
            write_atomic(&file, t.as_bytes()).unwrap();
        }
        let doc = text.as_deref().map(settings::parse).unwrap_or_default();
        let mut s = Settings::start::<crate::P>(Some(file.clone()), text.clone(), None, false, Arc::new(|| {}));
        s.adopt(&doc, defaults.clone());
        s.finish();
        let now = std::fs::read_to_string(&file).ok();
        assert_eq!(now.as_deref() == Some(full.as_str()) && now != text, written, "{text:?}");
        let kept = std::fs::read_to_string(d.0.join("settings.broken.json")).ok();
        assert_eq!(kept, text.filter(|_| doc.broken || !doc.bad.is_empty()), "a file with values that cannot be read is kept");
    }
}

#[test]
fn a_file_from_a_newer_flit_is_never_rewritten() {
    let d = temp("newer");
    let file = d.0.join("settings.json");
    let text = "{\"schema\": 9, \"files.show_hidden\": true}".to_owned();
    write_atomic(&file, text.as_bytes()).unwrap();
    let doc = settings::parse(&text);
    let mut s = Settings::start::<crate::P>(Some(file.clone()), Some(text.clone()), None, false, Arc::new(|| {}));
    s.adopt(&doc, settings::defaults().to_vec());
    s.save();
    s.finish();
    assert!(s.read_only);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
}

#[test]
fn unknown_keys_survive_a_rewrite_and_cache_limits_are_read() {
    let doc = settings::parse("{\"advanced.thumb_cache_mb\": 1200, \"theme.name\": \"Storm\"}");
    assert_eq!(thumb_cache_mb(&doc), Some(1200));
    let mut s = Settings::start::<crate::P>(None, None, None, false, Arc::new(|| {}));
    s.adopt(&doc, settings::defaults().to_vec());
    assert!(s.text().contains("\"theme.name\": \"Storm\""));
    assert_eq!(cache_limit(&s.values), Some(500));
    s.adopt(&settings::parse("{ broken"), settings::defaults().to_vec());
    assert!(s.text().contains("\"theme.name\": \"Storm\""), "a broken file does not drop the unknown keys read before");
    s.finish();
    assert_eq!(thumb_cache_mb(&settings::parse("{\"advanced.thumb_cache_mb\": 1}")), None, "out of range values do not reach the cache");
}

fn with(id: &str, on: bool) -> Vec<Value> {
    let mut v = settings::defaults().to_vec();
    v[settings::index(id).unwrap()] = Value::Bool(on);
    v
}

#[test]
fn integration_runs_on_changes_and_reasserts_only_what_is_on_at_start() {
    let on = with(settings::DEFAULT_MANAGER, true);
    let off = settings::defaults().to_vec();
    assert_eq!(integration_change(&[], &off), None);
    assert_eq!(integration_change(&[], &on), Some(true));
    assert_eq!(integration_change(&off, &off), None);
    assert_eq!(integration_change(&on, &on), None);
    assert_eq!(integration_change(&off, &on), Some(true));
    assert_eq!(integration_change(&on, &off), Some(false));
}

static CALLS: Mutex<Vec<bool>> = Mutex::new(Vec::new());

fn fake(on: bool) -> Result<(), PlatformError> {
    CALLS.lock().unwrap().push(on);
    if on {
        Err(PlatformError::new(5, "access denied"))
    } else {
        Ok(())
    }
}

#[test]
fn the_worker_reports_integration_failures() {
    let (jobs, rx) = unbounded();
    let (tx, replies) = unbounded();
    let thread = std::thread::spawn(move || work::<crate::P>(None, None, Some(fake), String::new(), rx, tx, Arc::new(|| {})));
    jobs.send(Job::Integrate(false)).unwrap();
    jobs.send(Job::Integrate(true)).unwrap();
    drop(jobs);
    thread.join().unwrap();
    assert_eq!(*CALLS.lock().unwrap(), [false, true]);
    match replies.try_recv() {
        Ok(Reply::IntegrationFailed(true, e)) => assert_eq!(e, "access denied"),
        _ => panic!("expected one failure"),
    }
    assert!(replies.try_recv().is_err());
}
#[test]
fn a_failed_write_reaches_the_window_and_changes_are_not_silently_lost() {
    let d = temp("save-fail");
    let blocker = d.0.join("blocker");
    std::fs::create_dir_all(&d.0).unwrap();
    std::fs::write(&blocker, "x").unwrap();
    let (jobs, replies, thread) = worker(&blocker.join("settings.json"), "{}");
    jobs.send(Job::Write("{\"n\": 1}".into())).unwrap();
    assert!(matches!(reply(&replies), Reply::SaveFailed(_)), "the failure reaches the window");
    jobs.send(Job::Check).unwrap();
    jobs.send(Job::Import(7, d.0.join("missing.json"))).unwrap();
    assert!(matches!(reply(&replies), Reply::Imported(7, Err(_))));
    std::fs::remove_file(&blocker).unwrap();
    jobs.send(Job::Write("{\"n\": 2}".into())).unwrap();
    drop(jobs);
    thread.join().unwrap();
    assert!(replies.try_recv().is_err());
    assert_eq!(std::fs::read_to_string(blocker.join("settings.json")).unwrap(), "{\"n\": 2}");
}

#[test]
fn system_changes_reply_when_integration_is_disabled() {
    use crate::system_changes::Action;
    let d = temp("system-unavailable");
    let (jobs, replies, thread) = worker(&d.0.join("settings.json"), "");
    for action in [Action::Refresh, Action::Autostart { on: true, startup: false, background: false }, Action::Protocol { on: true, startup: false }] {
        jobs.send(Job::SystemChanges(action)).unwrap();
    }
    drop(jobs);
    thread.join().unwrap();
    assert!(matches!(replies.try_recv().unwrap(), Reply::SystemChangesUnavailable { notify: false }));
    for _ in 0..2 {
        assert!(matches!(replies.try_recv().unwrap(), Reply::SystemChangesUnavailable { notify: true }));
    }
    assert!(replies.try_recv().is_err());
    assert!(!d.0.exists());
}

#[test]
fn autostart_follows_background_mode_while_it_is_on() {
    use crate::system_changes::Action;
    let both = |autostart: bool, background: bool| {
        let mut v = with(settings::AUTOSTART, autostart);
        v[settings::index(settings::BACKGROUND).unwrap()] = Value::Bool(background);
        v
    };
    assert!(matches!(autostart_change(&[], &both(true, true)), Some(Action::Autostart { on: true, startup: true, background: true })));
    assert!(matches!(autostart_change(&both(true, false), &both(true, true)), Some(Action::Autostart { on: true, startup: false, background: true })));
    assert!(matches!(autostart_change(&both(true, true), &both(true, false)), Some(Action::Autostart { on: true, startup: false, background: false })));
    assert!(autostart_change(&both(false, false), &both(false, true)).is_none());
    assert!(autostart_change(&both(true, true), &both(true, true)).is_none());
    assert!(matches!(autostart_change(&both(false, true), &both(true, true)), Some(Action::Autostart { on: true, startup: false, background: true })));
}

#[test]
fn backup_preserves_the_reviewed_settings_and_refuses_an_external_edit() {
    let d = temp("import-backup");
    let file = d.0.join("settings.json");
    let original = "{\"files.show_hidden\": false}";
    write_atomic(&file, original.as_bytes()).unwrap();
    let reviewed = "{\"files.show_hidden\": false, \"tags\": []}";
    let copy = backup_import(Some(&file), original, reviewed).unwrap();
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), reviewed);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
    assert_ne!(copy, file);

    write_atomic(&file, b"{}").unwrap();
    assert!(backup_import(Some(&file), original, reviewed).is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{}");
    assert_eq!(std::fs::read_dir(file.parent().unwrap()).unwrap().count(), 2);
}

#[test]
fn unreadable_settings_are_backed_up_byte_for_byte_before_adopting_defaults() {
    let d = temp("invalid-utf8");
    let file = d.0.join("settings.json");
    let bytes = b"{\xff\xfe}";
    write_atomic(&file, bytes).unwrap();
    let (text, doc) = load(Some(&file)).unwrap();
    assert!(text.is_none() && doc.broken);
    let mut s = Settings::start::<crate::P>(Some(file.clone()), text, None, false, Arc::new(|| {}));
    s.adopt(&doc, settings::defaults().to_vec());
    s.finish();
    assert_eq!(std::fs::read(backup_path(&file)).unwrap(), bytes);
    assert_eq!(std::fs::read_to_string(file).unwrap(), s.text());
}

#[test]
fn failed_backup_preserves_both_invalid_utf8_and_malformed_json_for_the_session() {
    let d = temp("failed-backup");
    let file = d.0.join("settings.json");
    std::fs::create_dir_all(backup_path(&file)).unwrap();
    for bytes in [b"{\xff}".as_slice(), b"{ broken"] {
        write_atomic(&file, bytes).unwrap();
        let (text, doc) = load(Some(&file)).unwrap();
        assert!(doc.broken);
        let mut s = Settings::start::<crate::P>(Some(file.clone()), text, None, false, Arc::new(|| {}));
        s.adopt(&doc, settings::defaults().to_vec());
        s.save();
        s.finish();
        assert!(s.replies.try_iter().any(|reply| matches!(reply, Reply::SaveFailed(_))));
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
    }
}

#[test]
fn export_replies_keep_the_requesting_window_and_original_snapshot() {
    let dir = temp("export-origins");
    let path = dir.0.join("file");
    write_atomic(&path, b"old").unwrap();
    let (jobs, replies, thread) = worker(&dir.0.join("settings.json"), "");
    for id in [1, 2] {
        jobs.send(Job::Export(id, path.clone(), format!("settings-{id}"), false)).unwrap();
    }
    drop(jobs);
    thread.join().unwrap();
    for id in [1, 2] {
        assert!(matches!(reply(&replies), Reply::ExportExists { window,text,.. } if window == id && text == format!("settings-{id}")));
    }
    assert_eq!(std::fs::read_to_string(path).unwrap(), "old");
}

#[test]
fn repeated_backups_never_replace_previous_settings() {
    let d = temp("backups");
    let path = d.0.join("settings.json");
    for broken in ["{ first", "{ second"] {
        write_atomic(&path, broken.as_bytes()).unwrap();
        let (jobs, _, worker) = worker(&path, broken);
        jobs.send(Job::Backup).unwrap();
        jobs.send(Job::Write("{}".into())).unwrap();
        drop(jobs);
        worker.join().unwrap();
    }
    assert_eq!(std::fs::read_to_string(backup_path(&path)).unwrap(), "{ first");
    assert_eq!(std::fs::read_to_string(crate::schema::aside(&backup_path(&path), "2")).unwrap(), "{ second");
}

#[test]
fn window_state_is_on_disk_after_a_flush_and_only_the_newest_is_written() {
    let d = temp("state-flush");
    std::fs::create_dir_all(&d.0).unwrap();
    let state = d.0.join("state.bin");
    let skipped = d.0.join("skipped.bin");
    let (jobs, pending) = unbounded();
    let (reply, replies) = unbounded();
    let saved = |path: &str| {
        let location = flit_core::Location::parse(path).unwrap();
        Box::new(crate::state::Saved::new(flit_core::ui::Persisted::default(), None).with_nav(flit_core::ui::NavState { pinned: vec![location], ..Default::default() }))
    };
    jobs.send(Job::SaveState(store(&skipped), saved("/first"))).unwrap();
    jobs.send(Job::SaveState(store(&state), saved("/second"))).unwrap();
    let worker = std::thread::spawn(move || work::<crate::P>(None, None, None, String::new(), pending, reply, Arc::new(|| {})));
    let mut settings = Settings { values: Vec::new(), unknown: Map::new(), replies, read_only: false, jobs: Some(jobs), thread: Some(worker) };
    settings.flush(Duration::from_secs(20));
    let read = crate::state::load_file(Some(state), || panic!("the state was not written")).saved;
    assert_eq!(read.nav.pinned, [flit_core::Location::parse("/second").unwrap()]);
    assert!(!skipped.exists());
    settings.finish();
}

#[cfg(unix)]
#[test]
fn a_linked_settings_file_stays_a_link_and_its_target_gets_the_text() {
    let dir = temp("linked");
    let (dotfiles, config) = (dir.0.join("dotfiles"), dir.0.join("config"));
    std::fs::create_dir_all(&dotfiles).unwrap();
    std::fs::create_dir_all(&config).unwrap();
    let (target, link) = (dotfiles.join("flit.json"), config.join("settings.json"));
    std::fs::write(&target, "{}").unwrap();
    std::os::unix::fs::symlink("../dotfiles/flit.json", &link).unwrap();
    write_atomic(&link, b"{\"a\": 1}").unwrap();
    assert!(link.is_symlink());
    assert_eq!(std::fs::read(&target).unwrap(), b"{\"a\": 1}");
    assert_eq!(std::fs::read_dir(&dotfiles).unwrap().count() + std::fs::read_dir(&config).unwrap().count(), 2, "no temporary file is left");
    std::fs::remove_file(&target).unwrap();
    std::fs::remove_dir(&dotfiles).unwrap();
    write_atomic(&link, b"{}").unwrap();
    assert!(link.is_symlink(), "a link to a missing file stays a link too");
    assert_eq!(std::fs::read(&target).unwrap(), b"{}");
}
