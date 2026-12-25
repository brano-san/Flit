mod effects;
mod graphics;
mod preferences;
mod replies;
mod startup;
mod workers;

pub use graphics::shown;
pub use startup::run;
use graphics::{Graphics, Surface};

use workers::{locked, Visible, Workers};
use crate::jumps::{self, JumpList};
use crate::metrics::Metrics;
use crate::places::{KeptIcons, PlacesWorker};
use crate::search_client::SearchClient;
use crate::session::{self, Files, Session, Writer};
use crate::settings::{self, Job, Settings};
use crate::state::{self, Saved, Tools};
use crate::tags::{self, TagWorker};
use crate::update::{self, UpdateWorker};
use flit_core::update::UpdateRequest;
use crossbeam_channel::{unbounded, Receiver, Sender};
use flit_core::i18n::S;
use flit_core::input::Event;
use flit_core::open::{self, Open, OpenTarget, Route};
use flit_core::tags::TagRequest;
use flit_core::text::Gfx;
use flit_core::ui::{About, App, DragEvent, Effect, MovedTab, Startup, Typed, Value, WindowSession};
use flit_core::{FsPath, Location, ProviderEvent, ProviderId, ProviderRequest, TabId};
use flit_platform::*;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TAB_STRIDE: TabId = 1 << 32;
const ATLAS: u32 = 2048;
const SAVE_GRACE: Duration = Duration::from_secs(2);
const ADMIN_PASSWORD_WAIT: Duration = Duration::from_secs(300);
const ADMIN_IDLE: Duration = Duration::from_secs(10);

const TORN_GRAB: (f32, f32) = (60.0, 18.0);

mod agents {
    include!(concat!(env!("OUT_DIR"), "/wsl_agent.rs"));
}

type Ws<P> = <P as WindowPlatform>::WindowSystem;
type Win<P> = <Ws<P> as WindowSystem>::Window;
type Devices<P> = Graphics<<<P as WindowPlatform>::Renderer as Renderer>::Device, <<P as WindowPlatform>::Renderer as Renderer>::PreparedDevice>;

fn owns_tab(app: &App, tab: TabId) -> bool {
    app.tabs().first().is_some_and(|first| first.id / TAB_STRIDE == tab / TAB_STRIDE)
}

fn refreshes_placement(event: &Event) -> bool {
    matches!(event, Event::Resized { .. } | Event::Focus(_))
}

fn close_inbox(sink: &OpenSink, ending: bool, mut accepted: impl FnMut() -> bool) -> bool {
    let inbox = || sink.lock().unwrap_or_else(|e| e.into_inner());
    let sender = inbox().take();
    if ending || !accepted() {
        return true;
    }
    *inbox() = sender;
    false
}

fn take_idle_open(queued: &mut Vec<Open>) -> Open {
    if queued.first().is_some_and(crate::system_link::handles) {
        return Open::default();
    }
    queued.remove(0)
}

fn ask_again<'a>(apps: impl Iterator<Item = &'a mut App>) -> bool {
    let mut first = None;
    for app in apps {
        if app.offers_restore() {
            return false;
        }
        first.get_or_insert(app);
    }
    first.map(App::offer_restore).is_some()
}

fn tools(app: &App) -> Tools {
    let mut tools = Tools::new(app.search_history().to_vec());
    tools.commands = app.command_usage();
    tools
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) -> Result<(), PlatformError> {
    std::thread::Builder::new().name(name.into()).spawn(f).map(drop).map_err(|e| PlatformError::new(-1, format!("cannot start {name}: {e}")))
}

struct WinState<P: Platform> {
    app: App,
    gfx: Gfx<P::Text>,
    surface: Option<Surface<P::Renderer>>,
    software: bool,
    visible: Arc<Visible>,
    session_rev: u64,
    placement: Option<Placement>,
    born: Option<Instant>,
    dark: Option<bool>,
    selection_key: Option<(TabId, u64, u64, Option<u32>)>,
    progress: Option<(u32, bool)>,
}

impl<P: Platform> WinState<P> {
    fn snapshot(&self, window: &Win<P>) -> Saved {
        Saved::new(self.app.persisted(), Some(window.placement())).with_nav(self.app.nav_state()).with_pane(self.app.pane_state()).with_side(self.app.nav_prefs()).with_tools(tools(&self.app))
    }
}

struct Handler<P: Platform> {
    windows: HashMap<WindowId, WinState<P>>,
    pending: VecDeque<App>,
    next_base: TabId,
    active: Option<WindowId>,
    local: Arc<LocalProvider>,
    wsl: HashMap<String, WslProvider>,
    admin: Option<WslProvider>,
    distros: Option<Vec<String>>,
    events_tx: Sender<ProviderEvent>,
    events: Receiver<ProviderEvent>,
    opens: Receiver<Open>,
    sink: OpenSink,
    queued_opens: Vec<Open>,
    workers: Workers,
    saved: Saved,
    state: Option<Arc<Mutex<state::Store>>>,
    command_usage: Arc<Mutex<flit_core::ui::CommandUsage>>,
    metrics: Option<Metrics>,
    graphics: Devices<P>,
    injection: Option<(Instant, Event)>,
    wake: Wake,
    device_gen: u64,
    search: SearchClient,
    places: PlacesWorker,
    kept: KeptIcons,
    files: Option<Files>,
    writer: Option<Writer>,
    crashed: Option<Session>,
    typed: Typed,
    queued_windows: VecDeque<(WindowSession, Option<Placement>)>,
    startup_open: Option<Open>,
    raise: Option<WindowId>,
    ending: bool,
    timing: bool,
    requested: Option<Instant>,
    tags: TagWorker,
    git: crate::git::GitWorker,
    settings: Settings,
    dates: (String, String),
    about: About,
    updates: update::UpdateWorker,
    update_window: Option<WindowId>,
    restarting: bool,
    restart_pending: bool,
    load_error: Option<String>,
    awake: KeepAwake,
    quitting: std::collections::HashSet<WindowId>,
    quit_session: Option<Session>,
    closed_session: Option<Session>,
    tray: Option<flit_platform::tray::Tray>,
    background_start: bool,
    tray_seen: bool,
    background_startup: Option<StartupRestore>,
    picker_result: Option<crate::picker::ResultSlot>,
    jumps: JumpList,
    quick: crate::quick_sync::QuickSyncWorker,
}

struct StartupRestore {
    previous: Option<Session>,
    allowed: bool,
    dump: Option<FsPath>,
}

fn tray_controls_available(tray: Option<&flit_platform::tray::Tray>) -> bool {
    tray.is_some_and(|t| t.available() == Some(true))
}

impl<P: Platform> Handler<P> {
    fn background_requested(&self) -> bool {
        self.background_start || settings::flag(&self.settings.values, flit_core::ui::settings::BACKGROUND) == Some(true)
    }

    fn sync_tray(&self) {
        let Some(tray) = &self.tray else { return };
        let requested = self.background_requested();
        #[cfg(target_os = "linux")]
        let disabled = !requested && tray.menu().is_some();
        tray.set_menu(requested.then(|| {
            flit_platform::tray::Menu {
                new_window: S::MenuNewWindow.t().into(),
                bookmarks: S::SidebarSectionBookmarks.t().into(),
                pinned: self
                    .saved
                    .nav
                    .pinned
                    .iter()
                    .map(|loc| {
                        let label = flit_core::name::display(loc.file_name());
                        (loc.clone(), if label.is_empty() { loc.display().into_owned() } else { label.into_owned() })
                    })
                    .collect(),
                quit: S::ActionsAppQuit.t().into(),
            }
        }));
        #[cfg(target_os = "linux")]
        if disabled {
            self.check_tray();
        }
    }

    #[cfg(target_os = "linux")]
    fn check_tray(&self) {
        if self.tray.as_ref().is_some_and(|tray| tray.menu().is_none()) {
            self.settings.send(Job::CheckTray);
        }
    }

    fn tray_actions(&mut self, window: Option<&Win<P>>) {
        use flit_platform::tray::Action;
        let Some(tray) = &self.tray else { return };
        for action in tray.take_actions() {
            match action {
                Action::Activate => match window {
                    Some(window) => window.activate(),
                    None => self.queued_opens.push(Open::default()),
                },
                Action::NewWindow => self.queued_opens.push(Open { target: OpenTarget::NewWindow, ..Default::default() }),
                Action::Bookmark(loc) => self.queued_opens.push(Open::location(&loc, OpenTarget::NewWindow)),
                Action::Quit => {
                    self.quit();
                    break;
                }
            }
        }
    }

    fn finish_idle(&mut self) -> bool {
        let sink = self.sink.clone();
        if sink.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
            return true;
        }
        let closed = close_inbox(&sink, self.ending, || {
            self.take_opens();
            !self.queued_opens.is_empty()
        });
        if !closed {
            if let Some(previous) = self.quit_session.take() {
                self.background_startup = Some(StartupRestore { previous: Some(previous), allowed: self.crashed.is_none(), dump: None });
            }
            return false;
        }
        self.save_state();
        self.settings.finish();
        let snapshot = self.quit_session.take().or(self.closed_session.take());
        self.final_session(snapshot);
        let end = Instant::now() + OPS_GRACE;
        let agents = || self.wsl.values().chain(&self.admin);
        agents().for_each(WslProvider::quit);
        self.tags.wait_saved(SAVE_GRACE);
        self.local.wait_idle(OPS_GRACE);
        agents().for_each(|agent| agent.wait_idle(end));
        true
    }

    fn save_state(&self) {
        let kept = self.picker_result.is_none() && self.background_startup.is_none() && flit_core::i18n::lang() != flit_core::i18n::Lang::Pseudo;
        if let Some(state) = self.state.as_ref().filter(|_| kept) {
            self.settings.send(Job::SaveState(state.clone(), Box::new(self.saved.clone())));
        }
    }

    fn tab_over(&mut self, window: &Win<P>, at: Option<(f32, f32)>) {
        let id = window.id();
        let target = at.and_then(|(x, y)| window.window_at(x, y)).filter(|(t, ..)| *t != id);
        let mut changed = false;
        for (w, st) in self.windows.iter_mut().filter(|(w, _)| **w != id) {
            changed |= st.app.tab_incoming(target.filter(|(t, ..)| t == w).map(|(_, x, y)| (x, y)));
        }
        if changed {
            (self.wake)();
        }
    }

    fn move_tab(&mut self, window: &Win<P>, tab: MovedTab, at: Option<(f32, f32)>, last: bool) {
        self.tab_over(window, None);
        let (id, now) = (window.id(), Instant::now());
        let target = at.and_then(|(x, y)| window.window_at(x, y)).filter(|(t, ..)| *t != id && self.windows.contains_key(t));
        if let Some((t, x, y)) = target {
            if let Some(st) = self.windows.get_mut(&t) {
                st.app.insert_tab(tab, Some((x, y)), now);
            }
            self.raise = Some(t);
            if last && !self.windows.get(&id).is_some_and(|s| s.app.ops_pending()) {
                window.close();
            }
            return (self.wake)();
        }
        if last {
            if let Some(st) = self.windows.get_mut(&id) {
                st.app.adopt_tab(tab, now);
            }
            return;
        }
        let placement = at.map(|(x, y)| {
            let ((sx, sy), p, s) = (window.to_screen(x, y), window.placement(), window.scale());
            Placement { x: sx - (TORN_GRAB.0 * s) as i32, y: sy - (TORN_GRAB.1 * s) as i32, width: p.width, height: p.height, maximized: false }
        });
        self.requested = Some(now);
        if let Some(st) = self.windows.get(&id) {
            self.saved.side = st.app.nav_prefs();
            self.saved.tools = tools(&st.app);
        }
        let mut app = self.new_app(vec![Route { folder: tab.location().clone(), select: None }], self.saved.persisted.clone());
        app.adopt_tab(tab, now);
        let server_decorations = app.system_title_wanted();
        self.pending.push_back(app);
        window.open_window(WindowOptions { title: "Flit".into(), placement, dark: window.is_dark_mode(), server_decorations });
    }

    fn session(&self) -> Session {
        let mut ids: Vec<WindowId> = self.windows.keys().copied().collect();
        ids.sort_unstable();
        let windows = ids.iter().map(|id| (self.windows[id].app.session(), self.windows[id].placement)).collect();
        Session::new(windows, self.typed.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn start_writer(&mut self) {
        if self.writer.is_none() {
            self.writer = self.files.as_ref().and_then(|f| f.writer(self.crashed.is_some()));
        }
    }

    fn keep_restore_question(&mut self) {
        if self.crashed.is_none() || self.ending || self.quit_session.is_some() {
            return;
        }
        let active = self.active;
        let (front, rest): (Vec<_>, Vec<_>) = self.windows.iter_mut().partition(|(id, _)| Some(**id) == active);
        if ask_again(front.into_iter().chain(rest).map(|(_, st)| &mut st.app).chain(&mut self.pending)) {
            (self.wake)();
        }
    }

    fn note_session(&mut self, window: &Win<P>) {
        if !self.queued_windows.is_empty() || !self.pending.is_empty() {
            return;
        }
        let Some(st) = self.windows.get_mut(&window.id()).filter(|_| self.writer.is_some() && !self.ending && self.quit_session.is_none()) else { return };
        let rev = st.app.session_rev();
        if rev == st.session_rev {
            return;
        }
        st.session_rev = rev;
        st.placement = Some(window.placement());
        let s = self.session();
        if let Some(w) = &self.writer {
            w.send(s);
        }
    }

    fn final_session(&mut self, s: Option<Session>) {
        if let Some(w) = &mut self.writer {
            w.finish();
        }
        self.writer = None;
        self.kept.finish();
        if let Some(f) = self.files.take() {
            f.finish(s.as_ref(), self.background_startup.is_some(), self.crashed.is_some());
        }
    }

    fn submit_admin(&mut self, req: ProviderRequest) {
        if self.admin.is_none() {
            let timing = Timing { hello: ADMIN_PASSWORD_WAIT, idle: ADMIN_IDLE, max_crashes: usize::MAX, ..Timing::default() };
            match WslProvider::admin(P::admin_launcher(), self.local.clone(), self.events_tx.clone(), self.wake.clone(), timing, Clipboard::of::<P::Shell>()) {
                Ok(p) => self.admin = Some(p),
                Err(e) => tracing::warn!("{e}"),
            }
        }
        match &self.admin {
            Some(p) => p.submit(req),
            None => tracing::warn!("the administrator provider is not running"),
        }
    }

    fn submit(&mut self, provider: ProviderId, req: ProviderRequest) {
        let distro = match provider {
            ProviderId::Wsl(distro) => distro,
            ProviderId::Admin => return self.submit_admin(req),
            ProviderId::Local => return self.local.submit(req),
        };
        let known = self.distros.get_or_insert_with(P::wsl_distros);
        let distro = known.iter().find(|d| d.eq_ignore_ascii_case(&distro)).cloned().unwrap_or(distro);
        if !self.wsl.contains_key(&distro) {
            let launcher = P::wsl_launcher(&distro, &agents::AGENTS);
            match WslProvider::new(distro.clone(), launcher, self.local.clone(), self.events_tx.clone(), self.wake.clone(), Timing::default(), Clipboard::of::<P::Shell>()) {
                Ok(p) => {
                    self.wsl.insert(distro.clone(), p);
                }
                Err(e) => tracing::warn!("{e}"),
            }
        }
        match self.wsl.get(&distro) {
            Some(p) => p.submit(req),
            None => match via_unc(&distro, req) {
                Some(req) => self.local.submit(req),
                None => tracing::warn!("path is not reachable through \\\\wsl.localhost\\{distro}"),
            },
        }
    }

    fn apps_mut(&mut self) -> impl Iterator<Item = &mut App> {
        self.windows.values_mut().map(|st| &mut st.app).chain(self.pending.iter_mut())
    }

    fn with_window(&mut self, id: WindowId, apply: impl FnOnce(&mut WinState<P>)) {
        if let Some(st) = self.windows.get_mut(&id) {
            apply(st);
        }
    }

    fn window_of_tab(&self, tab: TabId) -> Option<WindowId> {
        self.windows.iter().find(|(_, w)| owns_tab(&w.app, tab)).map(|(&id, _)| id)
    }

    fn stay_awake(&mut self) {
        let busy = self.windows.values().any(|st| st.app.keeps_awake());
        self.awake.track(busy, || P::keep_awake(S::UiAwakeReason.t()));
    }

    fn taskbar_progress(&mut self, window: &Win<P>) {
        let Some(st) = self.windows.get_mut(&window.id()) else { return };
        let now = st.app.overall_progress().map(|(f, waiting)| (((f * 100.0).round() as u32).min(100), waiting));
        if st.progress != now {
            st.progress = now;
            window.set_taskbar_progress(now);
        }
    }

    fn take_opens(&mut self) {
        for o in self.opens.try_iter() {
            if crate::system_link::handles(&o) {
                self.queued_opens.push(o);
                continue;
            }
            match &o.tag {
                Some(_) if settings::flag(&self.settings.values, flit_core::ui::settings::TAGS_ENABLED) == Some(false) => {
                    if let Some(st) = self.active.and_then(|id| self.windows.get_mut(&id)) {
                        st.app.status_error(S::ErrorsTagsDisabled.t());
                    } else {
                        tracing::warn!("tag command ignored because tags are disabled");
                    }
                }
                Some(name) => self.tags.submit(self.active, TagRequest::Command { name: name.clone(), items: tags::command_items::<P>(&o) }),
                None => self.queued_opens.push(o),
            }
        }
    }

    fn inject_due(&mut self, window: &Win<P>) {
        let due = self.injection.as_ref().is_some_and(|(at, _)| Instant::now() >= *at);
        let (Some(st), true) = (self.windows.get_mut(&window.id()), due) else { return };
        let Some((_, ev)) = self.injection.take() else { return };
        let now = Instant::now();
        st.app.on_event(&ev, now);
        if let Some(m) = &mut self.metrics {
            m.on_injected(now);
        }
        window.request_redraw();
    }

    fn apply_opens(&mut self, window: &Win<P>) {
        if self.queued_opens.is_empty() || self.quit_session.is_some() || !self.windows.contains_key(&window.id()) {
            return;
        }
        let ids: Vec<WindowId> = self.windows.keys().copied().collect();
        let mine = open::take_for_window(&mut self.queued_opens, window.id(), self.active, &ids);
        let Some(st) = self.windows.get_mut(&window.id()).filter(|_| !mine.is_empty()) else { return };
        let now = Instant::now();
        for mut o in mine {
            if crate::system_link::handles(&o) {
                if st.app.protocol_links {
                    self.settings.send(Job::ResolveLink(window.id(), o));
                } else {
                    st.app.status(S::SettingsPageSystemLinkDisabled.t());
                }
                continue;
            }
            if o.is_empty() {
                if P::caps().unix_paths && o.target == OpenTarget::Default {
                    continue;
                }
                o.paths.push(Location::from_local(P::home()).to_bytes());
            }
            st.app.open(&o, &P::known_folder, now);
        }
        window.activate();
        self.flush(window);
    }

    fn apply_startup_open(&mut self, window: &Win<P>) {
        if !self.queued_windows.is_empty() {
            return;
        }
        let Some(open) = self.startup_open.take() else { return };
        if open.target != OpenTarget::Default {
            self.queued_opens.push(open);
            return;
        }
        let (routes, errors) = open::routes_for(&open, &P::known_folder, true);
        let total = routes.len();
        let mut target = window.id();
        let mut ids: Vec<_> = self.windows.keys().copied().collect();
        ids.sort_unstable();
        let now = Instant::now();
        for route in routes.into_iter().take(flit_core::ui::MAX_ROUTES) {
            let found = std::iter::once(target).chain(ids.iter().copied().filter(|&id| id != target)).find(|id| self.windows.get_mut(id).is_some_and(|w| w.app.focus_folder(&route.folder)));
            if let Some(id) = found {
                target = id;
                if route.select.is_none() {
                    continue;
                }
            }
            let mode = if found.is_some() { OpenTarget::CurrentTab } else { OpenTarget::NewTab };
            let Some(st) = self.windows.get_mut(&target) else { return };
            st.app.dispatch_open(vec![route], mode, open.properties, now);
        }
        let Some(st) = self.windows.get_mut(&target) else { return };
        st.app.report_dropped(total);
        st.app.show_open_errors(&errors);
        self.raise = Some(target);
        (self.wake)();
    }
}

impl<P: Platform> WindowHandler<Ws<P>> for Handler<P> {
    fn created(&mut self, window: &Win<P>) {
        self.quit_session = None;
        self.closed_session = None;
        if std::mem::take(&mut self.background_start) {
            self.sync_tray();
        }
        self.start_gpu();
        let mut app = match self.pending.pop_front() {
            Some(app) => app,
            None => {
                let persisted = self.saved.persisted.clone();
                self.new_app(Vec::new(), persisted)
            }
        };
        let text = match P::text() {
            Ok(t) => t,
            Err(e) => {
                tracing::error!("text: {e}");
                self.queued_opens.clear();
                window.close();
                return;
            }
        };
        let now = Instant::now();
        let (width, height) = window.size();
        app.on_event(&Event::ScaleChanged(window.scale()), now);
        app.on_event(&Event::Resized { width, height }, now);
        app.on_event(&Event::ThemeChanged { dark: window.is_dark_mode() }, now);
        app.set_maximized(window.is_maximized());
        if let Some(error) = self.load_error.take() {
            app.status_error(error);
        }
        window.set_title(&app.window_title());
        window.set_folder(app.current_location().to_windows().as_ref());
        let id = window.id();
        let born = self.requested.take();
        let mut gfx = Gfx::new(text, ATLAS);
        for k in &self.kept.kept {
            gfx.add_image(k.key, k.image.width, k.image.height, k.image.rgba.clone());
        }
        let st = WinState { app, gfx, surface: None, software: false, visible: Arc::default(), session_rev: 0, placement: Some(window.placement()), born, dark: None, selection_key: None, progress: None };
        self.windows.insert(id, st);
        self.active = Some(id);
        self.apply_startup_open(window);
        self.flush(window);
        self.apply_opens(window);
        self.open_next(window);
        self.keep_restore_question();
        window.request_redraw();
    }

    fn event(&mut self, window: &Win<P>, event: Event) {
        if matches!(event, Event::DevicesChanged) && P::recycle_bin() && self.picker_result.is_none() {
            self.local.bin_changed();
        }
        let id = window.id();
        if event == Event::Focus(true) {
            self.active = Some(id);
            self.settings.send(Job::Check);
            #[cfg(target_os = "linux")]
            self.check_tray();
        }
        if event == Event::SessionEnding && !self.ending {
            if let Some(st) = self.windows.get_mut(&id) {
                st.placement = Some(window.placement());
                self.saved = st.snapshot(window);
            }
            self.save_state();
            let s = self.quit_session.take().unwrap_or_else(|| self.session());
            self.final_session(Some(s));
            self.settings.flush(SAVE_GRACE);
            self.tags.wait_saved(SAVE_GRACE);
            self.ending = true;
        }
        let Some(st) = self.windows.get_mut(&id) else { return };
        if refreshes_placement(&event) {
            st.placement = Some(window.placement());
        }
        if let Event::Resized { width, height } = event {
            if let Some(surface) = &mut st.surface {
                surface.renderer.resize(width, height);
            }
            st.app.set_maximized(window.is_maximized());
        }
        st.app.on_event(&event, Instant::now());
        self.flush(window);
    }

    fn hit_test(&mut self, window: &Win<P>, x: f32, y: f32) -> HitArea {
        self.windows.get(&window.id()).map_or(HitArea::Client, |st| st.app.hit_test(x, y))
    }

    fn redraw(&mut self, window: &Win<P>) {
        self.render(window);
    }

    fn woken(&mut self, window: &Win<P>) {
        if self.active == Some(window.id()) {
            self.tray_actions(Some(window));
        }
        if let Some(st) = self.windows.get_mut(&window.id()) {
            st.app.set_tray_available(tray_controls_available(self.tray.as_ref()));
        }
        if self.raise == Some(window.id()) {
            self.raise = None;
            window.activate();
        }
        let waiting = self.queued_opens.len();
        self.drain();
        if self.quit_session.is_some() && self.queued_opens.len() > waiting {
            window.activate();
        }
        self.update_replies();
        if self.restarting {
            return window.close();
        }
        self.settings_replies(window);
        self.inject_due(window);
        let received_device = self.poll_gpu(false);
        if self.needs_device_redraw(window.id(), received_device) {
            window.request_redraw();
        }
        self.apply_opens(window);
        if let Some(st) = self.windows.get_mut(&window.id()) {
            st.app.poll();
            if self.quitting.remove(&window.id()) {
                st.app.close_window(Instant::now());
                window.request_redraw();
            }
        }
        self.flush(window);
    }

    fn drag(&mut self, window: &Win<P>, event: DragEvent) -> DropReply {
        if self.picker_result.is_some() {
            return DropReply::default();
        }
        let Some(st) = self.windows.get_mut(&window.id()) else { return DropReply::default() };
        let reply = DropReply { effect: st.app.drag(&event, Instant::now()), caption: st.app.drop_caption(), folder: st.app.drop_folder(), onto: st.app.drop_onto() };
        self.flush(window);
        reply
    }

    fn accessibility(&mut self, window: &Win<P>) -> Option<flit_core::a11y::Tree> {
        self.windows.get_mut(&window.id()).map(|st| st.app.accessibility())
    }

    fn destroyed(&mut self, window: &Win<P>) {
        let id = window.id();
        let mut last = None;
        if let Some(mut st) = self.windows.remove(&id) {
            if self.windows.is_empty() {
                self.saved = st.snapshot(window);
                last = Some(Session::new(vec![(st.app.session(), Some(window.placement()))], self.typed.lock().unwrap_or_else(|e| e.into_inner()).clone()));
            }
            st.visible.closed.store(true, Ordering::Relaxed);
            st.app.shutdown();
            for e in st.app.drain_effects().collect::<Vec<_>>() {
                match e {
                    Effect::Provider { provider, req } => self.submit(provider, req),
                    Effect::Tags(req) => self.tags.submit(Some(id), req),
                    _ => {}
                }
            }
        }
        self.search.forget(id);
        self.stay_awake();
        if self.active == Some(id) {
            self.active = self.windows.keys().next().copied();
        }
        if self.windows.is_empty() {
            self.graphics.release();
            self.closed_session = last.filter(|_| !self.ending);
            if self.background_requested() && self.quit_session.is_none() && !self.ending {
                if let Some((writer, snapshot)) = self.writer.as_ref().zip(self.closed_session.as_ref()) {
                    writer.send(snapshot.clone());
                }
                self.save_state();
                if let Some(cache) = self.workers.thumb_cache.clone() {
                    let _ = spawn("flit-release-thumbs", move || locked(&cache).release());
                }
            }
        } else {
            self.keep_restore_question();
            if let Some(w) = self.writer.as_ref().filter(|_| !self.ending && self.quit_session.is_none()) {
                w.send(self.session());
            }
        }
    }

    fn idle(&mut self) -> flit_platform::Idle {
        use flit_core::ui::background::{self, Idle};
        self.drain();
        self.update_replies();
        self.tray_actions(None);
        self.take_opens();
        let available = self.tray.as_ref().and_then(|t| t.available());
        self.tray_seen |= available == Some(true);
        let tray = if self.background_start && !self.tray_seen { Some(true) } else { self.tray.as_ref().map_or(Some(false), |t| t.available()) };
        match background::idle(self.background_requested(), tray, self.ending || self.quit_session.is_some(), !self.queued_opens.is_empty()) {
            Idle::Exit if self.finish_idle() => flit_platform::Idle::Exit,
            Idle::Wait => flit_platform::Idle::Wait,
            Idle::Open | Idle::Exit => {
                let mut open = take_idle_open(&mut self.queued_opens);
                let last_window = self.closed_session.as_ref().filter(|_| open.target == OpenTarget::Default && open.is_empty() && matches!(self.saved.persisted.startup, Startup::Continue)).and_then(|s| s.windows().next());
                let (app, placement) = if let Some(restore) = self.background_startup.take() {
                    if let Some(files) = &self.files {
                        files.mark();
                    }
                    self.startup_app(open, restore)
                } else if let Some((window, placement)) = last_window {
                    (self.restored_app(&window), placement)
                } else {
                    let mut app = self.new_app(Vec::new(), self.saved.persisted.clone());
                    if !open.is_empty() {
                        open.target = OpenTarget::CurrentTab;
                        app.open(&open, &P::known_folder, Instant::now());
                    }
                    (app, self.saved.placement())
                };
                let opts = WindowOptions { title: app.window_title(), placement, dark: app.is_dark(), server_decorations: app.system_title_wanted() };
                self.requested = Some(Instant::now());
                self.pending.push_back(app);
                flit_platform::Idle::Open(opts)
            }
        }
    }

    fn session_ending_without_windows(&mut self) {
        self.ending = true;
        self.finish_idle();
    }

    fn quit(&mut self) {
        if let Some(st) = self.active.and_then(|id| self.windows.get_mut(&id)) {
            st.app.quit_app(Instant::now());
        } else {
            self.ending = true;
        }
    }
}

use flit_core::input::HitArea;
