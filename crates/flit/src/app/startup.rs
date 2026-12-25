use super::*;
use super::workers::{Cache, ShellJob};
use flit_core::ui::Persisted;
use std::path::PathBuf;
use crate::places::{KeptIcon, ICONS_FILE, PLACES_FILE};
use crate::thumbs::ThumbCache;
use flit_core::path::PathKind;

const FS_THREADS: usize = 4;
const ACTIVATION_WAIT: Duration = Duration::from_secs(2);

fn apply_preferences(saved: &mut Saved, doc: &flit_core::ui::settings::Doc) {
    if let Some(Value::Choice(i)) = doc.value(flit_core::ui::settings::LANGUAGE) {
        flit_core::i18n::set_lang(flit_core::ui::settings::language_of(*i));
    }
    if let Some(startup) = doc.startup() {
        saved.persisted.startup = startup;
    }
    if doc.value(flit_core::ui::settings::CHECKBOXES).is_none() {
        saved.persisted.prefs.checkboxes = true;
    }
    if let Some(mb) = settings::thumb_cache_mb(doc) {
        saved.persisted.prefs.thumb_cache_mb = mb;
    }
}

fn load_error(settings: Option<String>, state: Option<String>) -> Option<String> {
    let settings = settings.map(|error| flit_core::tr!(S::ErrorsSettingsWriteFailed, error = error));
    settings.or_else(|| state.map(|error| flit_core::tr!(S::ErrorsSettingsSessionUnsaved, error = error)))
}

fn startup_opens(open: Open, unix: bool) -> (Open, Vec<Open>) {
    let (servers, plain): (Vec<_>, Vec<_>) = open.paths.into_iter().partition(|p| unix && std::str::from_utf8(p).ok().and_then(flit_core::ui::server_uri).is_some());
    let mut queued: Vec<Open> = (!servers.is_empty()).then(|| Open { paths: servers, ..Default::default() }).into_iter().collect();
    let open = Open { paths: plain, ..open };
    let open = if crate::system_link::handles(&open) {
        queued.push(open);
        Open::default()
    } else {
        open
    };
    (open, queued)
}

fn early_effects(app: &mut App) -> Vec<Effect> {
    let effects = app.drain_effects().collect();
    app.request_backdrop();
    effects
}

impl<P: Platform> Handler<P> {
    pub(super) fn new_app(&mut self, routes: Vec<Route>, persisted: Persisted) -> App {
        let base = self.next_base;
        self.next_base += TAB_STRIDE;
        let mut app = App::new(persisted, routes, base, P::dark_mode(), 1.0, (1100, 720), Instant::now());
        app.utc_offset_min = P::utc_offset_minutes();
        app.double_click = P::double_click_time();
        app.wheel_lines = P::wheel_lines();
        app.set_caps(P::caps());
        app.set_tray_available(tray_controls_available(self.tray.as_ref()));
        app.set_shell_overlays(P::Shell::ICON_OVERLAYS);
        flit_core::i18n::set_unix_terms(app.caps.unix_paths);
        if base == 0 && P::elevated() {
            app.warn_elevated();
        }
        app.set_nav_state(self.saved.nav.clone());
        app.set_nav_prefs(self.saved.side.clone());
        app.set_pane_state(self.saved.pane);
        app.set_search_history(self.saved.tools.searches.clone());
        app.share_command_usage(self.command_usage.clone());
        app.set_places(self.places.current());
        app.share_typed(self.typed.clone());
        app.set_tags(self.tags.current());
        app.set_date_patterns(self.dates.0.clone(), self.dates.1.clone());
        app.about = self.about.clone();
        app.set_layouts(crate::layouts::dir(P::state_dir()).map(|d| crate::layouts::list(&d)).unwrap_or_default());
        if !self.settings.values.is_empty() {
            let all: Vec<(usize, Value)> = self.settings.values.iter().cloned().enumerate().collect();
            app.apply_settings(&all);
        }
        set_remember_recent(app.keeps_recents());
        for e in early_effects(&mut app) {
            match e {
                Effect::Provider { provider, req } => self.submit(provider, req),
                Effect::Git(req) => self.git.submit(req),
                Effect::Search(flit_core::ui::SearchRequest::Indexing(on)) => self.search.set_indexing(on),
                _ => {}
            }
        }
        app
    }

    pub(super) fn restored_app(&mut self, ws: &WindowSession) -> App {
        let cur = ws.cur.min(ws.tabs.len().saturating_sub(1));
        let routes = ws.tabs.get(cur).map(|l| vec![Route { folder: l.clone(), select: None }]).unwrap_or_default();
        let mut app = self.new_app(routes, self.saved.persisted.clone());
        app.restore_tabs(&ws.tabs, cur);
        app.restore_trails(&ws.trails);
        if let Some(p) = &ws.panels {
            app.restore_panels(p);
        }
        let paths: Vec<_> = ws
            .tabs
            .iter()
            .filter_map(|loc| match loc {
                Location::Local(path) if path.kind() == PathKind::Drive && !path.is_root() => Some(path.clone()),
                _ => None,
            })
            .collect();
        if !paths.is_empty() {
            self.workers.shell(ShellJob::FolderLabels(paths));
        }
        app
    }

    pub(super) fn startup_app(&mut self, open: Open, restore: StartupRestore) -> (App, Option<Placement>) {
        let startup = &self.saved.persisted.startup;
        let unix = P::caps().unix_paths;
        let continue_with_open = unix && matches!(startup, Startup::Continue);
        let allowed = restore.allowed && (open.is_empty() || continue_with_open);
        let mut windows = session::startup_windows(startup, restore.previous.as_ref(), allowed, update::restarted());
        let (routes, errors) = if open.is_empty() { Default::default() } else { open::routes_for(&open, &P::known_folder, unix) };
        if windows.len() > 1 && open.target == OpenTarget::Default {
            session::open_requested_window_last(&mut windows, &routes);
        }
        let (mut app, placement) = match windows.pop_front().filter(|(w, _)| !w.tabs.is_empty()) {
            Some((ws, placement)) => {
                if !open.is_empty() {
                    self.startup_open = Some(open);
                }
                (self.restored_app(&ws), placement)
            }
            None => {
                let mut app = self.new_app(routes, self.saved.persisted.clone());
                app.show_open_errors(&errors);
                (app, if open.target == OpenTarget::NewWindow { None } else { self.saved.placement() })
            }
        };
        self.queued_windows = windows;
        match restore.dump {
            Some(d) => app.offer_crash_report(self.crashed.is_some(), d),
            None if self.crashed.is_some() => app.offer_restore(),
            None => {}
        }
        (app, placement)
    }

    pub(super) fn open_next(&mut self, window: &Win<P>) {
        let Some((ws, placement)) = self.queued_windows.pop_front() else { return };
        self.requested = Some(Instant::now());
        let app = self.restored_app(&ws);
        let server_decorations = app.system_title_wanted();
        self.pending.push_back(app);
        window.open_window(WindowOptions { title: "Flit".into(), placement, dark: window.is_dark_mode(), server_decorations });
    }
}

fn open_inbox<I: SingleInstance>(instance: Option<I>, wake: Wake) -> (OpenSink, Receiver<Open>) {
    let (tx, rx) = unbounded();
    let sink = Arc::new(Mutex::new(Some(tx)));
    if let Some(instance) = instance {
        instance.listen(sink.clone(), wake);
    }
    (sink, rx)
}

pub fn run<P: Platform>(open: Open, instance: Option<P::Instance>, metrics: Option<PathBuf>, activated: bool, background: bool, picker: Option<(flit_core::pick::Request, crate::picker::ResultSlot)>, started: Instant) -> Result<(), PlatformError> {
    flit_core::ui::set_unix_defaults(P::caps().unix_paths);
    let ws = Ws::<P>::new()?;
    let waker = ws.waker();
    let wake: Wake = Arc::new(move || waker.wake());
    let graphics = if background { Graphics::default() } else { graphics::start::<P>(wake.clone())? };
    let state::Loaded { mut saved, path: state_path, error: state_error } = state::load::<P>();
    let picking = picker.is_some();
    let settings_file = settings::file::<P>();
    let mut settings_error = None;
    let (settings_text, doc) = settings::load(settings_file.as_deref()).unwrap_or_else(|e| {
        tracing::warn!("cannot read settings: {e}");
        settings_error = Some(e.to_string());
        (None, flit_core::ui::settings::Doc { broken: true, problems: vec![e.to_string()], ..Default::default() })
    });
    apply_preferences(&mut saved, &doc);
    let state = state_path.map(|path| Arc::new(Mutex::new(state::Store::new(path, &saved))));
    let (events_tx, events) = unbounded();
    let (recovery_events, recovery_wake) = (events_tx.clone(), wake.clone());
    flit_platform::pending::set_recovery_reporter(move |error| {
        let _ = recovery_events.send(ProviderEvent::OpDone { tab: 0, id: 0, error: Some(error.into()), report: None });
        recovery_wake();
    });
    let local = LocalProvider::new::<_, P::Watcher, P::Shell>(P::fs(), FS_THREADS, events_tx.clone(), wake.clone())?;
    #[cfg(target_os = "linux")]
    let local = if picker.as_ref().is_some_and(|(request, _)| !request.directories() && request.filters.iter().any(|filter| !filter.mime_types.is_empty())) { local.with_picker_mime(flit_platform_linux_gui::file_chooser::picker_mime) } else { local };
    if P::recycle_bin() && !picking {
        local.watch_bin();
    }
    let local = Arc::new(local);
    let (sink, opens) = open_inbox(instance, wake.clone());
    let thumb_cache: Cache = P::cache_dir().filter(|_| !picking).map(|d| Arc::new(Mutex::new(ThumbCache::new(d.join("thumbs"), saved.persisted.prefs.thumb_cache_mb))));
    let kept = KeptIcons::load(P::cache_dir().filter(|_| !picking).map(|d| d.join(ICONS_FILE)));
    let refresh = kept.kept.iter().map(KeptIcon::request).collect();
    let workers = workers::start::<P>(wake.clone(), thumb_cache, refresh)?;
    let tags = TagWorker::start::<P>(local.tags().clone(), wake.clone())?;
    let fs_path = |p: PathBuf| FsPath::parse(&p.to_string_lossy());
    let pseudo = flit_core::i18n::lang() == flit_core::i18n::Lang::Pseudo;
    let headless = picking || metrics.is_some() || pseudo || flit_platform::isolated_gui_test();
    let capture = std::env::var_os("FLIT_HIDDEN_CAPTURE").is_some();
    let integrate = !headless && !capture;
    let about = About { file: settings_file.clone().and_then(fs_path), logs: P::state_dir().map(|d| d.join("logs")).and_then(fs_path), store_managed: update::store_managed(), system_integration_unavailable: !integrate, ..Default::default() };
    let settings = Settings::start::<P>(settings_file.filter(|_| settings_error.is_none() && !picking && metrics.is_none() && !pseudo), settings_text, workers.thumb_cache.clone(), integrate, wake.clone());
    let search = SearchClient::start::<P>(wake.clone(), P::utc_offset_minutes, local.tags().clone())?;
    let open = if activated { opens.recv_timeout(ACTIVATION_WAIT).unwrap_or(open) } else { open };
    let unix = P::caps().unix_paths;
    let (open, queued) = startup_opens(open, unix);
    let files = if integrate { Files::of::<P>() } else { None };
    let crashed = files.as_ref().is_some_and(Files::crashed);
    let dump = files.as_ref().filter(|_| crashed).and_then(Files::marked_at).zip(P::state_dir()).and_then(|(t, d)| crate::logs::crash_report(&d.join("logs"), t)).and_then(fs_path);
    let mut session_error = None;
    let (files, previous) = match files.as_ref().map(|f| session::load(&f.session)).transpose() {
        Ok(previous) => (files, previous.flatten()),
        Err(e) => {
            tracing::warn!("cannot load session: {e}");
            session_error = Some(e.to_string());
            (None, None)
        }
    };
    let settled = files.as_ref().is_some_and(Files::settled_before_exit);
    if let Some(f) = files.as_ref().filter(|_| !background) {
        f.mark();
    }
    let load_error = load_error(settings_error, state_error.or(session_error));
    let typed: Typed = Arc::new(Mutex::new(previous.as_ref().map(|s| s.typed.clone()).unwrap_or_default()));
    let restore_crash = session::restore_crash(&saved.persisted.startup, unix, settled);
    let crashed_session = previous.as_ref().filter(|_| crashed && !restore_crash).cloned();
    let restore = StartupRestore { previous, allowed: !picking && (!crashed || restore_crash), dump };
    let (pick_request, picker_result) = picker.map_or((None, None), |(request, result)| (Some(request), Some(result)));
    let tray = integrate.then(|| flit_platform::tray::Tray::new(wake.clone()));
    let mut h = Handler::<P> {
        windows: HashMap::new(),
        pending: VecDeque::new(),
        next_base: 0,
        active: None,
        local,
        wsl: HashMap::new(),
        admin: None,
        distros: None,
        events_tx,
        events,
        opens,
        sink,
        queued_opens: queued,
        workers,
        command_usage: Arc::new(Mutex::new(saved.tools.commands.clone().sanitized())),
        saved,
        state,
        metrics: metrics.map(|m| Metrics::new(m, started, P::refresh_period())),
        places: PlacesWorker::new::<P>(wake.clone(), P::cache_dir().map(|d| d.join(PLACES_FILE))),
        quick: crate::quick_sync::QuickSyncWorker::new::<P>(integrate, wake.clone()),
        kept,
        injection: None,
        wake: wake.clone(),
        graphics,
        device_gen: 0,
        search,
        writer: files.as_ref().filter(|_| crashed_session.is_none()).map(|f| Writer::start(f.session.clone())),
        files,
        crashed: crashed_session,
        typed,
        queued_windows: VecDeque::new(),
        startup_open: None,
        raise: None,
        ending: false,
        timing: std::env::var_os("FLIT_TIMING").is_some(),
        requested: Some(started),
        tags,
        git: crate::git::GitWorker::start(wake.clone())?,
        settings,
        dates: ("yyyy-MM-dd".into(), "HH:mm".into()),
        about,
        updates: UpdateWorker::start::<P>(wake, headless)?,
        update_window: None,
        restarting: false,
        restart_pending: false,
        load_error,
        awake: KeepAwake::default(),
        quitting: Default::default(),
        quit_session: None,
        closed_session: None,
        tray: tray.clone(),
        background_start: background,
        tray_seen: false,
        background_startup: None,
        picker_result,
        jumps: JumpList::start::<P>(integrate),
    };
    h.jumps.show(jumps::lists(&h.saved.nav, &h.saved.side));
    let (mut first, placement) = if background {
        h.background_startup = Some(restore);
        (App::new(h.saved.persisted.clone(), Vec::new(), 0, false, 1.0, (1100, 720), started), None)
    } else {
        h.startup_app(open, restore)
    };
    first.apply_doc(&doc);
    if let Some(request) = pick_request {
        first.start_picker(request);
    }
    let values = first.setting_values();
    h.settings.adopt(&doc, values);
    h.search.configure_indexing(&h.settings.values);
    h.follow_quick_sync();
    h.sync_tray();
    #[cfg(target_os = "linux")]
    h.check_tray();
    if !picking && first.checks_updates_on_start() && !update::restarted() {
        h.updates.submit(UpdateRequest::Check { manual: false });
    }
    let dark = first.is_dark();
    let server_decorations = first.system_title_wanted();
    let title = first.window_title();
    if !background {
        h.pending.push_back(first);
    }
    ws.run((!background).then_some(WindowOptions { title, placement, dark, server_decorations }), tray, h)
}

#[cfg(test)]
#[path = "../../test/background.rs"]
mod background_tests;
