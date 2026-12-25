use super::*;

#[test]
fn only_global_notices_can_fall_back_to_the_active_window() {
    let done = |tab, id| ProviderEvent::OpDone { tab, id, error: Some("notice".into()), report: None };
    let active = Some(2);
    for ev in [done(1, 1), ProviderEvent::Untrashable { tab: 1, id: 1, items: Vec::new() }, ProviderEvent::Denied { tab: 1, error: "denied".into() }] {
        assert_eq!(recipient(&ev, |_| Some(1), active), Some(1));
        assert_eq!(recipient(&ev, |_| None, active), None);
    }
    assert_eq!(recipient(&done(1, 0), |_| None, active), active);
    assert_eq!(recipient(&done(1, 0), |_| Some(1), active), Some(1));
    assert_eq!(recipient(&done(0, 0), |_| Some(1), active), active);
}

#[test]
fn a_recovery_error_without_a_window_waits_for_the_first_one() {
    let failed = |tab, id, error: Option<&str>| ProviderEvent::OpDone { tab, id, error: error.map(Into::into), report: None };
    let mut kept = None;
    keep_recovery_error(&mut kept, &failed(0, 0, None));
    keep_recovery_error(&mut kept, &failed(1, 0, Some("a closed tab")));
    keep_recovery_error(&mut kept, &failed(0, 3, Some("an operation")));
    assert_eq!(kept, None);
    keep_recovery_error(&mut kept, &failed(0, 0, Some("first")));
    keep_recovery_error(&mut kept, &failed(0, 0, Some("second")));
    assert_eq!(kept.as_deref(), Some("first\nsecond"));
}

#[test]
fn every_provider_event_reaches_the_window_that_owns_its_tab() {
    let path = || FsPath::parse("/tmp").unwrap();
    let (tab, id, gen) = (7, 3, 1);
    let events = vec![
        ProviderEvent::Changes { tab, gen, changes: Vec::new() },
        ProviderEvent::Rescan { tab, gen },
        ProviderEvent::DirSize { tab, gen, idx: 0, stats: Default::default() },
        ProviderEvent::DirSizeBatch { tab, gen, items: Vec::new() },
        ProviderEvent::SizesSkipped { tab, gen, items: Vec::new() },
        ProviderEvent::OpDone { tab, id, error: None, report: None },
        ProviderEvent::OpProgress { tab, id, progress: Default::default() },
        ProviderEvent::OpNotice { tab, text: String::new() },
        ProviderEvent::OpConflicts { tab, id, conflicts: Vec::new() },
        ProviderEvent::Untrashable { tab, id, items: Vec::new() },
        ProviderEvent::Navigate { tab, path: path() },
        ProviderEvent::NetworkConnected { tab, gen, result: Ok(None) },
        ProviderEvent::SavedServerConnected { tab, address: String::new(), path: path() },
        ProviderEvent::NetworkDiscovery { tab, gen, warning: None },
        ProviderEvent::Reveal { tab, path: path(), new_tab: false },
        ProviderEvent::Hashed { tab, id, result: Ok(Vec::new()) },
        ProviderEvent::Measured { tab, id, totals: Default::default(), file_system: None, done: true },
        ProviderEvent::Status { tab, gen, text: String::new() },
        ProviderEvent::Unwatched { tab, gen, limit: false },
        ProviderEvent::Access { tab, id, items: Vec::new(), accounts: Default::default() },
        ProviderEvent::NotExecutable { tab, path: path() },
        ProviderEvent::WrongPassphrase { tab, device: path() },
        ProviderEvent::MountAskDone { tab, id: 1 },
        ProviderEvent::Denied { tab, error: String::new() },
    ];
    let owner = |asked: TabId| (asked == 7).then_some(1);
    for event in &events {
        assert_eq!(recipient(event, owner, Some(2)), Some(1), "{event:?}");
        assert_eq!(recipient(event, |_| None, Some(2)), None, "{event:?}");
    }
}

#[test]
fn git_events_reach_only_the_app_that_owns_their_tab() {
    let folder = Location::from_local(FsPath::parse(if cfg!(windows) { r"C:\repo" } else { "/repo" }).unwrap());
    let mut persisted = flit_core::ui::Persisted::default();
    persisted.prefs.git_integration = true;
    let app = |base| App::new(persisted.clone(), vec![Route { folder: folder.clone(), select: None }], base, false, 1.0, (800, 600), Instant::now());
    let mut apps = [app(0), app(TAB_STRIDE)];
    let second = apps[1].tab().id;
    let mut refreshed_by = |tab| {
        apps.iter_mut().for_each(|app| app.drain_effects().for_each(drop));
        deliver_git(apps.iter_mut(), GitEvent::Done { tab, op: flit_core::git::GitOp::Init, error: None, url: None });
        apps.each_mut().map(|app| app.drain_effects().any(|effect| matches!(effect, Effect::Git(_))))
    };
    assert_eq!(refreshed_by(TAB_STRIDE * 5), [false, false]);
    assert_eq!(refreshed_by(second), [false, true]);
}
