use super::*;

fn picker_allows(effect: &Effect) -> bool {
    match effect {
        Effect::NewWindow(_) | Effect::NewNetworkWindow(_) | Effect::Settings(_) | Effect::Update(_) | Effect::ShellMenu(_) | Effect::RestoreSession | Effect::StartDrag(_) => false,
        Effect::Provider { req, .. } => matches!(req, ProviderRequest::List { .. } | ProviderRequest::Watch { .. } | ProviderRequest::DirSizes { .. }),
        _ => true,
    }
}

fn apply_bookmark_effect<'a>(effect: Effect, nav: &mut NavState, windows: impl Iterator<Item = &'a mut App>, pending: &'a mut VecDeque<App>, quick_pinned: impl FnOnce(&[Location], &[Location]), bookmarks_changed: impl FnOnce(&[Location], &[Location])) {
    let apps = windows.chain(pending.iter_mut());
    let pinned = match effect {
        Effect::Pinned(pinned) => {
            quick_pinned(&nav.pinned, &pinned);
            let diff = flit_core::quick_sync::pins_diff(&nav.pinned, &pinned);
            if !diff.is_empty() {
                bookmarks_changed(&diff.added, &diff.removed);
            }
            pinned
        }
        Effect::PinnedCleared => Vec::new(),
        Effect::PinnedFiles(files) => {
            for app in apps {
                app.set_pinned_files(files.clone());
            }
            nav.files = files;
            return;
        }
        _ => return,
    };
    for app in apps {
        app.set_pinned(pinned.clone());
    }
    nav.pinned = pinned;
}

impl<P: Platform> Handler<P> {
    fn layout_cmd(&mut self, id: WindowId, cmd: flit_core::ui::LayoutCmd) {
        use flit_core::ui::LayoutCmd;
        let Some(dir) = crate::layouts::dir(P::state_dir()) else { return };
        let written = match &cmd {
            LayoutCmd::Save(name, layout) => crate::layouts::save(&dir, name, layout),
            LayoutCmd::Delete(name) => crate::layouts::delete(&dir, name),
            LayoutCmd::Load(name) => {
                let layout = crate::layouts::load(&dir, name);
                if let Some(st) = self.windows.get_mut(&id) {
                    match layout {
                        Some(l) => st.app.apply_layout(&l, Instant::now()),
                        None => st.app.status_error(flit_core::tr!(S::MenusLayoutMissing, name = name)),
                    }
                }
                return;
            }
        };
        if let Err(e) = written {
            tracing::warn!("layout file: {e}");
        }
        let names = crate::layouts::list(&dir);
        for st in self.windows.values_mut() {
            st.app.set_layouts(names.clone());
        }
    }

    pub(super) fn flush(&mut self, window: &Win<P>) {
        let id = window.id();
        loop {
            let Some(st) = self.windows.get_mut(&id) else { return };
            let effects: Vec<_> = st.app.drain_effects().collect();
            let mut folders = Vec::new();
            for effect in effects {
                if self.picker_result.is_some() && !picker_allows(&effect) {
                    continue;
                }
                match effect {
                    Effect::Icon(req) if batched::<P::Shell>(&req) => folders.push(req),
                    other => self.apply_effect(window, other),
                }
            }
            if let Some(st) = self.windows.get(&id).filter(|_| !folders.is_empty()) {
                for reqs in folder_batches(folders) {
                    self.workers.shell(ShellJob::Icons { window: id, reqs, visible: st.visible.clone() });
                }
            }
            self.sync_settings(id);
            if !self.windows.get(&id).is_some_and(|st| st.app.has_effects()) {
                break;
            }
        }
        if let Some(st) = self.windows.get_mut(&id) {
            if let Some(area) = st.app.ime_area() {
                window.set_ime_area(area);
            }
            let key = st.app.selection_key();
            if st.selection_key != Some(key) && window.set_selection(&|| st.app.selection_source()) {
                st.selection_key = Some(key);
            }
            if st.app.needs_redraw() {
                window.request_redraw();
            }
        }
        self.note_session(window);
        self.stay_awake();
        self.taskbar_progress(window);
    }

    fn open_window(&mut self, window: &Win<P>, routes: Vec<Route>, connect: bool) {
        let id = window.id();
        self.requested = Some(Instant::now());
        if let Some(st) = self.windows.get(&id) {
            self.saved.side = st.app.nav_prefs();
            self.saved.tools = tools(&st.app);
        }
        let persisted = self.saved.persisted.clone();
        let mut app = self.new_app(routes, persisted);
        if connect {
            app.activate_network_tabs();
        }
        let server_decorations = app.system_title_wanted();
        self.pending.push_back(app);
        window.open_window(WindowOptions { title: "Flit".into(), placement: None, dark: window.is_dark_mode(), server_decorations });
    }

    fn apply_effect(&mut self, window: &Win<P>, e: Effect) {
        let id = window.id();
        match e {
            Effect::Provider { provider, req } => self.submit(provider, req),
            Effect::Picked { paths, filter, choices } => {
                if let Some(result) = &self.picker_result {
                    *result.lock().unwrap_or_else(|e| e.into_inner()) = Some((paths, filter, choices));
                    window.close();
                }
            }
            Effect::Resort { tab, gen, snap, view } => self.workers.sort(SortJob::Rows { window: id, tab, gen, snap, view }),
            Effect::ViewPictures { tab, ask, snap, cancel } => self.workers.sort(SortJob::Pictures { window: id, tab, ask, snap, cancel }),
            Effect::Icon(req) => {
                let visible = self.windows[&id].visible.clone();
                self.workers.shell(ShellJob::Icon { window: id, req, visible });
            }
            Effect::Thumbnail(req) => {
                let visible = self.windows[&id].visible.clone();
                let _ = self.workers.thumbs.send(ThumbJob { window: id, req, visible });
            }
            Effect::Overlays(batch) => {
                let shown = self.windows[&id].visible.overlays.clone();
                self.workers.overlays.send(crate::overlays::Job { window: id, batch, shown });
            }
            Effect::ClearThumbnails => {
                if let Some(c) = &self.workers.thumb_cache {
                    locked(c).clear();
                }
            }
            Effect::TypeName(ext) => self.workers.shell(ShellJob::TypeName(ext)),
            Effect::LinkChoices { generation, items, dest } => self.workers.shell(ShellJob::LinkChoices { window: id, generation, items, dest }),
            Effect::SetClipboard(text) if !text.is_empty() => window.set_clipboard_text(&text),
            Effect::SetClipboard(_) => {}
            Effect::SetClipboardImage(image) => window.set_clipboard_image(&image),
            Effect::Paste => {
                if let (Some(text), Some(st)) = (window.clipboard_text(), self.windows.get_mut(&id)) {
                    st.app.on_paste(&text);
                }
            }
            Effect::SetPrimary(text) => window.set_primary_text(&text),
            Effect::PastePrimary(paste) => {
                if let (Some(text), Some(st)) = (window.primary_text(paste), self.windows.get_mut(&id)) {
                    st.app.on_primary_paste(paste, &text);
                }
            }
            Effect::Window(cmd) => self.window_cmd(window, cmd),
            Effect::Notify(text) => window.notify(&flit_core::redact::passwords(&text)),
            Effect::MoveTab { tab, at, last } => self.move_tab(window, tab, at, last),
            Effect::TabOver(at) => self.tab_over(window, at),
            Effect::RestoreSession => {
                if let Some(s) = self.crashed.take() {
                    self.queued_windows.extend(s.windows());
                    self.open_next(window);
                }
            }
            Effect::Cursor(c) => window.set_cursor(c),
            Effect::Title(t) => {
                window.set_title(&t);
                if let Some(st) = self.windows.get(&id) {
                    window.set_folder(st.app.current_location().to_windows().as_ref());
                    let lists = jumps::lists(&st.app.nav_state(), &st.app.nav_prefs());
                    self.jumps.show(lists);
                }
            }
            Effect::Open(cmd) => self.with_window(id, |st| st.app.open(&cmd, &P::known_folder, Instant::now())),
            Effect::Search(req) => {
                if let Some(st) = self.windows.get(&id) {
                    self.search.enable_metadata(st.app.metadata_enabled(), st.app.tags_enabled());
                }
                self.search.submit(id, req);
            }
            Effect::Preview(req) => self.workers.preview(PreviewJob::Load { window: id, req }),
            Effect::PreviewFacts(req) => self.workers.preview(PreviewJob::Facts { window: id, req }),
            Effect::FilterJson(filter) => self.workers.preview(PreviewJob::FilterJson { window: id, filter }),
            Effect::PrettyPreview(req) => self.workers.preview(PreviewJob::Pretty { window: id, req }),
            Effect::PreviewPdfPage { req, page, tile } => self.workers.preview(PreviewJob::PdfPage { window: id, req, page, tile }),
            Effect::QuickView(path) => self.workers.preview(PreviewJob::QuickView { window: id, path }),
            Effect::Backdrop { gen, path } => self.workers.preview(PreviewJob::Backdrop { window: id, gen, path }),
            Effect::Host(cmd) => window.host(cmd),
            Effect::NewWindow(routes) => self.open_window(window, routes, false),
            Effect::NewNetworkWindow(routes) => self.open_window(window, routes, true),
            Effect::SetClipboardFiles { paths, cut } => window.set_clipboard_files(&paths, cut),
            Effect::ShellMenu(menu) if !menu.shell && menu.items.is_empty() => {
                if let Some(st) = self.windows.get_mut(&id) {
                    st.app.on_event(&Event::ShowMenu { items: menu.menu, x: menu.x, y: menu.y, launches: Vec::new(), kind: menu.kind, shell: Vec::new(), pending: false }, Instant::now());
                }
                window.request_redraw();
            }
            Effect::ShellMenu(menu) => window.shell_menu(menu),
            Effect::ShellPick(cmd) => window.shell_pick(cmd),
            Effect::PaletteShell { ticket, menu } => {
                if !flit_platform::isolated_gui_test() {
                    window.palette_shell(ticket, menu);
                }
            }
            Effect::PaletteShellPick { ticket, command } => window.palette_shell_pick(ticket, command),
            Effect::ShellPrefetch(menu) => {
                if !flit_platform::isolated_gui_test() {
                    window.shell_prefetch(menu);
                }
            }
            Effect::ShellWarm(menus) => {
                if !flit_platform::isolated_gui_test() {
                    window.shell_warm(menus);
                }
            }
            Effect::Layout(cmd) => self.layout_cmd(id, cmd),
            Effect::Properties(paths) => window.properties(paths),
            Effect::Share(paths) => window.share(paths),
            Effect::SetVolumeLabel { drive, label } => window.set_volume_label(drive, label),
            Effect::StartDrag(paths) => window.start_drag(paths),
            Effect::ShellProps { tab, gen, ask, dir, names, shell, portable } => self.workers.preview(PreviewJob::ColumnProps { window: id, tab, gen, ask, dir, names, system: shell, portable }),
            Effect::PortableMetadata { id: request, req } => self.settings.send(Job::Portable(id, request, req)),
            Effect::SpaceMap { id: request, path, ctl } => self.settings.send(Job::SpaceMap(id, request, path, ctl)),
            Effect::DiskChanges { id: request, request: req } => self.settings.send(Job::DiskChanges(id, request, req)),
            effect @ (Effect::Pinned(_) | Effect::PinnedCleared | Effect::PinnedFiles(_)) => {
                let wake = !matches!(&effect, Effect::PinnedFiles(_));
                let windows = self.windows.iter_mut().filter(|(w, _)| **w != id).map(|(_, st)| &mut st.app);
                apply_bookmark_effect(effect, &mut self.saved.nav, windows, &mut self.pending, |old, new| self.quick.pinned(old, new), P::bookmarks_changed);
                self.sync_tray();
                if wake {
                    (self.wake)();
                }
            }
            Effect::RefreshPlaces => self.places.refresh(),
            Effect::NetworkDiscovery { tab, gen } => {
                let (events, wake) = (self.events_tx.clone(), self.wake.clone());
                if let Err(error) = spawn("flit-network-discovery", move || {
                    let _ = events.send(ProviderEvent::NetworkDiscovery { tab, gen, warning: P::network_warning() });
                    wake();
                }) {
                    tracing::warn!("cannot check network discovery: {error}");
                }
            }
            Effect::SavedServer(change) => {
                change.apply(&mut self.saved.side.saved_servers);
                for app in self.windows.iter_mut().filter(|(w, _)| **w != id).map(|(_, st)| &mut st.app).chain(self.pending.iter_mut()) {
                    app.apply_server_change(&change);
                }
                (self.wake)();
            }
            Effect::PinFolders(paths) => self.places.pin(paths),
            Effect::CheckPlaces(paths) => self.places.check(paths),
            Effect::Library(op) => self.places.library(op),
            Effect::Timer(d) => window.set_timer(d.as_millis().clamp(1, u32::MAX as u128) as u32),
            Effect::Tags(req) => self.tags.submit(Some(id), req),
            Effect::Git(req) => self.git.submit(req),
            Effect::Settings(cmd) => self.settings_cmd(id, cmd),
            Effect::Update(req) => self.update_request(id, req),
        }
    }
    fn close_window(&mut self, window: &Win<P>) {
        if let Some(st) = self.windows.get(&window.id()) {
            self.saved = Saved::new(st.app.persisted(), Some(window.placement())).with_nav(st.app.nav_state()).with_pane(st.app.pane_state()).with_side(st.app.nav_prefs()).with_tools(tools(&st.app));
        }
        window.close();
    }

    fn window_cmd(&mut self, window: &Win<P>, cmd: WindowCmd) {
        let id = window.id();
        match cmd {
            WindowCmd::Minimize => window.minimize(),
            WindowCmd::ToggleMaximize => window.toggle_maximize(),
            WindowCmd::Fullscreen => window.toggle_fullscreen(),
            WindowCmd::Compact(on) => window.set_compact(on),
            WindowCmd::Attention => window.request_attention(),
            WindowCmd::ServerDecorations(on) => window.set_server_decorations(on),
            WindowCmd::Quit => {
                let snapshot = self.session();
                if let Some(w) = self.writer.as_ref().filter(|_| cfg!(not(windows))) {
                    w.flush(snapshot.clone());
                }
                self.quit_session = Some(snapshot);
                self.quitting = self.windows.keys().filter(|&&w| w != id).copied().collect();
                (self.wake)();
                self.close_window(window);
            }
            WindowCmd::Close => {
                if let Some(w) = self.writer.as_ref().filter(|_| cfg!(not(windows)) && self.quit_session.is_none()) {
                    if self.windows.len() <= 1 {
                        w.flush(self.session())
                    } else {
                        w.send(self.session())
                    }
                }
                self.close_window(window);
            }
            WindowCmd::KeepOpen => {
                if self.quit_session.take().is_some() {
                    if let Some(w) = &self.writer {
                        w.send(self.session());
                    }
                }
            }
        }
    }
}
#[cfg(test)]
#[path = "../../test/bookmarks.rs"]
mod bookmark_tests;

#[cfg(test)]
#[path = "../../test/effects.rs"]
mod tests;
