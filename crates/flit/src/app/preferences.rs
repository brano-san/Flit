use super::*;
use super::workers::PreviewJob;
use flit_core::ui::SettingsCmd;
use flit_core::update::UpdateEvent;

pub(super) fn restart_ready(mut running_jobs: impl Iterator<Item = usize>) -> bool {
    running_jobs.all(|jobs| jobs == 0)
}

impl<P: Platform> Handler<P> {
    pub(super) fn settings_cmd(&mut self, id: WindowId, cmd: SettingsCmd) {
        match cmd {
            SettingsCmd::Export { path, text, replace } => self.settings.send(Job::Export(id, crate::preview::std_path(&path), text, replace)),
            SettingsCmd::Import(path) => self.settings.send(Job::Import(id, crate::preview::std_path(&path))),
            SettingsCmd::ConfirmImport(plan) => {
                if self.settings.read_only {
                    self.status_error(id, S::SettingsPageImportNewer.t().to_owned());
                } else {
                    let text = plan.backup(&self.settings.unknown);
                    self.settings.send(Job::BackupImport(id, plan, text));
                }
            }
            SettingsCmd::CacheSize => self.settings.send(Job::CacheSize),
            SettingsCmd::RaiseWatchLimit => self.settings.send(Job::RaiseWatchLimit(P::raise_watch_limit)),
            SettingsCmd::RefreshSystemChanges => self.settings.send(Job::SystemChanges(crate::system_changes::Action::Refresh)),
            SettingsCmd::UndoSystemChanges => self.settings.send(Job::SystemChanges(crate::system_changes::Action::Undo)),
            SettingsCmd::RegisterArchive => self.settings.send(Job::SystemChanges(crate::system_changes::Action::RegisterArchive { startup: false })),
            SettingsCmd::ArchiveOfferShown => self.settings.send(Job::SystemChanges(crate::system_changes::Action::ArchiveOfferShown)),
            SettingsCmd::Fonts => {
                if let Some(st) = self.windows.get_mut(&id) {
                    let t = Instant::now();
                    let fonts = st.gfx.text.families();
                    tracing::debug!("{} font families in {:.2} ms", fonts.len(), t.elapsed().as_secs_f64() * 1e3);
                    st.app.set_fonts(fonts);
                }
            }
            SettingsCmd::Browse { exts, folder, start } => self.workers.preview(PreviewJob::Browse { window: id, exts, folder, start }),
            SettingsCmd::BrowseActionIcon { request, exts, start } => self.workers.preview(PreviewJob::BrowseActionIcon { window: id, request, exts, start }),
            SettingsCmd::CheckActionIcon { request, path } => self.workers.preview(PreviewJob::CheckActionIcon { window: id, request, path }),
        }
    }
    pub(super) fn update_request(&mut self, id: WindowId, req: UpdateRequest) {
        let busy_elsewhere = matches!(req, UpdateRequest::Install(_)) && self.windows.iter().any(|(w, st)| *w != id && st.app.file_jobs_running() > 0);
        if busy_elsewhere {
            if let Some(st) = self.windows.get_mut(&id) {
                st.app.on_update(UpdateEvent::Failed(S::UpdateErrorOtherWindow.t().to_owned()));
            }
            return;
        }
        self.update_window = Some(id);
        self.updates.submit(req);
    }

    pub(super) fn update_replies(&mut self) {
        while let Ok(reply) = self.updates.events.try_recv() {
            let ev = match reply {
                update::Reply::Ui(ev) => ev,
                update::Reply::Restart => {
                    self.restart_pending = true;
                    if !restart_ready(self.windows.values().map(|st| st.app.file_jobs_running())) {
                        for st in self.windows.values_mut() {
                            st.app.status(S::UpdateErrorOtherWindow.t());
                        }
                    }
                    continue;
                }
            };
            let target = self.update_window.filter(|w| self.windows.contains_key(w)).or(self.active).or_else(|| self.windows.keys().next().copied());
            match target.and_then(|w| self.windows.get_mut(&w)) {
                Some(st) => st.app.on_update(ev),
                None => {
                    if let Some(app) = self.pending.front_mut() {
                        app.on_update(ev);
                    }
                }
            }
        }
        if self.restart_pending && restart_ready(self.windows.values().map(|st| st.app.file_jobs_running())) {
            self.restart_pending = false;
            if !self.windows.is_empty() {
                let s = self.session();
                self.final_session(Some(s));
            }
            self.ending = true;
            self.restarting = true;
        }
    }

    pub(super) fn sync_settings(&mut self, id: WindowId) {
        let Some(st) = self.windows.get(&id) else { return };
        if self.settings.values.is_empty() {
            return;
        }
        set_remember_recent(st.app.keeps_recents());
        let values = st.app.setting_values();
        if values == self.settings.values {
            return;
        }
        let changed: Vec<(usize, Value)> = values.iter().enumerate().filter(|(i, v)| self.settings.values.get(*i) != Some(*v)).map(|(i, v)| (i, v.clone())).collect();
        for (_, st) in self.windows.iter_mut().filter(|(w, _)| **w != id) {
            st.app.apply_settings(&changed);
        }
        for app in &mut self.pending {
            app.apply_settings(&changed);
        }
        self.settings.set_values(values);
        self.follow_quick_sync();
        self.sync_tray();
        self.settings.save();
        (self.wake)();
    }

    pub(super) fn settings_replies(&mut self, window: &Win<P>) {
        let id = window.id();
        while let Ok(reply) = self.settings.replies.try_recv() {
            match reply {
                #[cfg(target_os = "linux")]
                settings::Reply::TrayAvailable(available) => {
                    if let Some(tray) = self.tray.as_ref().filter(|tray| tray.menu().is_none()) {
                        tray.set_available(available);
                    }
                }
                settings::Reply::System { os, dates, missing } => {
                    self.about.os = os;
                    self.about.missing = missing;
                    self.share_about();
                    for app in self.windows.values_mut().map(|st| &mut st.app).chain(self.pending.iter_mut()) {
                        app.set_date_patterns(dates.0.clone(), dates.1.clone());
                    }
                    self.dates = dates;
                }
                settings::Reply::ResolvedLink(target, link) => self.with_window(target, |st| crate::system_link::open_in(&mut st.app, link)),
                settings::Reply::WatchLimit(outcome) => {
                    let now = Instant::now();
                    for app in self.apps_mut() {
                        app.watch_limit_raised(&outcome, now);
                    }
                }
                settings::Reply::CacheCleared(target, bytes, error) => {
                    self.about.cache_bytes = bytes;
                    self.share_about();
                    if let Some(error) = error {
                        self.status_error(target, flit_core::tr!(S::LayoutsThumbnailsClearFailed, error = error));
                    } else {
                        self.status(target, S::LayoutsThumbnailsCleared.t().to_owned());
                    }
                }
                settings::Reply::CacheUsed(bytes) => {
                    self.about.cache_bytes = Some(bytes);
                    self.share_about();
                }
                settings::Reply::Changed(text) => self.reload_settings(id, &text),
                settings::Reply::SystemChangesUnavailable { notify } => {
                    self.about.system_integration_unavailable = true;
                    self.share_about();
                    if notify {
                        self.status_error(id, S::SettingsPageSystemUnavailable.t().to_owned());
                    }
                }
                settings::Reply::SystemChanges(reply) => {
                    self.system_changes(id, reply);
                }
                #[cfg(target_os = "linux")]
                settings::Reply::Portal(on, result) => match result {
                    Ok(Some(true)) => self.status(id, S::PickPortalRestart.t().into()),
                    Ok(Some(false)) => {}
                    Ok(None) => self.clear_system_settings(&[flit_core::ui::settings::PORTAL_PICKER]),
                    Err(error) => {
                        tracing::warn!("file chooser portal configuration: {error}");
                        self.status_error(id, flit_core::tr!(S::PickPortalFailed, error = flit_core::i18n::localize(&error)));
                        if let Some(k) = flit_core::ui::settings::index(flit_core::ui::settings::PORTAL_PICKER) {
                            if self.settings.values.get(k) == Some(&Value::Bool(on)) {
                                let back = [(k, Value::Bool(!on))];
                                for app in self.windows.values_mut().map(|st| &mut st.app).chain(self.pending.iter_mut()) {
                                    app.apply_settings(&back);
                                }
                                self.settings.values[k] = Value::Bool(!on);
                                self.settings.save();
                            }
                        }
                    }
                },
                settings::Reply::Layout(target, name, result) => {
                    use crate::layouts::Applied;
                    match result {
                        Ok(Applied::Loaded(Some(layout))) => self.with_window(target, |st| st.app.apply_layout(&layout, Instant::now())),
                        Ok(Applied::Loaded(None)) => self.status_error(target, flit_core::tr!(S::MenusLayoutMissing, name = name)),
                        Ok(Applied::Changed { saved, names }) => {
                            for app in self.apps_mut() {
                                app.set_layouts(names.clone());
                            }
                            if saved {
                                self.status(target, flit_core::tr!(S::MenusLayoutSaved, name = name));
                            }
                        }
                        Err(e) => self.status_error(target, flit_core::tr!(S::MenusLayoutFailed, name = name, error = e)),
                    }
                }
                settings::Reply::SaveFailed(e) => {
                    tracing::warn!("cannot save the settings: {e}");
                    self.status_error(id, flit_core::tr!(S::ErrorsSettingsWriteFailed, error = flit_core::i18n::localize(&e)));
                }
                settings::Reply::IntegrationFailed(on, error) => {
                    self.status_error(id, flit_core::tr!(S::UiAppIntegrationFailed, error = flit_core::i18n::localize(&error)));
                    let Some(k) = flit_core::ui::settings::index(flit_core::ui::settings::DEFAULT_MANAGER) else { continue };
                    let back = [(k, Value::Bool(!on))];
                    for app in self.windows.values_mut().map(|st| &mut st.app).chain(self.pending.iter_mut()) {
                        app.apply_settings(&back);
                    }
                    if let Some(v) = self.settings.values.get_mut(k) {
                        *v = Value::Bool(!on);
                    }
                    self.settings.save();
                }
                settings::Reply::Imported(target, Ok(doc)) => self.with_window(target, |st| st.app.preview_settings_import(doc)),
                settings::Reply::Imported(target, Err(e)) | settings::Reply::ImportBackedUp(target, _, Err(e)) => {
                    tracing::warn!("cannot import settings: {e}");
                    self.status_error(target, flit_core::tr!(S::UiAppImportFailed, error = flit_core::i18n::localize(&e)));
                }
                settings::Reply::ImportBackedUp(target, plan, Ok(path)) => {
                    if self.settings.read_only {
                        self.status_error(target, S::SettingsPageImportNewer.t().to_owned());
                    } else if let Some(st) = self.windows.get_mut(&target) {
                        st.app.apply_confirmed_settings_import(*plan, path.to_string_lossy().into_owned());
                        self.sync_settings(target);
                    }
                }
                settings::Reply::Portable(target, request, result) => self.with_window(target, |st| st.app.on_portable_metadata(request, result)),
                settings::Reply::SpaceBatch(target, request, batch) => self.with_window(target, |st| st.app.on_space_batch(request, batch, Instant::now())),
                settings::Reply::SpaceMap(target, request, result) => self.with_window(target, |st| st.app.on_space_done(request, result)),
                settings::Reply::SpaceGone(target, request, gone) => self.with_window(target, |st| st.app.on_space_gone(request, &gone)),
                settings::Reply::DiskChanges(target, request, result) => self.with_window(target, |st| st.app.on_disk_changes(request, result)),
                settings::Reply::Exported(target, Ok(path)) => self.status(target, flit_core::tr!(S::UiAppExported, path = path.display())),
                settings::Reply::Exported(target, Err(e)) => {
                    tracing::warn!("cannot export settings: {e}");
                    self.status_error(target, flit_core::tr!(S::UiAppExportFailed, error = flit_core::i18n::localize(&e.to_string())));
                }
                settings::Reply::ExportExists { window, text, path, size, modified } => {
                    if let (Some(st), Some(path)) = (self.windows.get_mut(&window), FsPath::parse(&path.to_string_lossy())) {
                        st.app.ask_replace_export(path, text, size, modified);
                    }
                }
            }
        }
    }

    fn clear_system_settings(&mut self, keys: &[&str]) {
        let changes: Vec<_> = keys
            .iter()
            .filter_map(|key| {
                let k = flit_core::ui::settings::index(key)?;
                (self.settings.values.get(k) == Some(&Value::Bool(true))).then_some((k, Value::Bool(false)))
            })
            .collect();
        if changes.is_empty() {
            return;
        }
        for (k, value) in &changes {
            self.settings.values[*k] = value.clone();
        }
        for app in self.windows.values_mut().map(|st| &mut st.app).chain(self.pending.iter_mut()) {
            app.apply_settings(&changes);
        }
        self.settings.save();
    }

    fn share_about(&mut self) {
        for st in self.windows.values_mut() {
            st.app.set_about(self.about.clone());
        }
        for app in &mut self.pending {
            app.set_about(self.about.clone());
        }
    }

    fn status_error(&mut self, id: WindowId, text: String) {
        if let Some(st) = self.windows.get_mut(&id) {
            st.app.status_error(text);
        }
    }

    fn status(&mut self, id: WindowId, text: String) {
        if let Some(st) = self.windows.get_mut(&id) {
            st.app.status(text);
        }
    }

    pub(super) fn follow_quick_sync(&mut self) {
        let wanted = settings::flag(&self.settings.values, flit_core::ui::settings::QUICK_ACCESS_SYNC) == Some(true);
        self.quick.follow(wanted, &self.saved.nav.pinned);
    }

    fn reload_settings(&mut self, id: WindowId, text: &str) {
        let doc = flit_core::ui::settings::parse(text);
        let Some(st) = self.windows.get_mut(&id) else { return };
        st.app.apply_doc(&doc);
        set_remember_recent(st.app.keeps_recents());
        let values = st.app.setting_values();
        let all: Vec<(usize, Value)> = values.iter().cloned().enumerate().collect();
        for app in self.windows.iter_mut().filter(|(w, _)| **w != id).map(|(_, st)| &mut st.app).chain(self.pending.iter_mut()) {
            app.apply_settings(&all);
        }
        self.settings.adopt(&doc, values);
        self.follow_quick_sync();
        self.sync_tray();
        (self.wake)();
    }

    fn system_changes(&mut self, id: WindowId, reply: crate::system_changes::Reply) {
        if reply.disabled_autostart {
            self.clear_system_settings(&[flit_core::ui::settings::AUTOSTART]);
        }
        if reply.disabled_protocol {
            self.clear_system_settings(&[flit_core::ui::settings::PROTOCOL_LINKS]);
        }
        if reply.disabled_portal {
            self.clear_system_settings(&[flit_core::ui::settings::PORTAL_PICKER]);
        }
        if reply.disabled_manager {
            self.clear_system_settings(&[flit_core::ui::settings::DEFAULT_MANAGER]);
        }
        self.about.system_changes = Some(reply.changes);
        self.share_about();
        if let Err(error) = reply.result {
            self.status_error(id, flit_core::tr!(S::SettingsPageSystemWriteFailed, error = error));
        } else if reply.undone {
            self.status(id, S::SettingsPageSystemUndone.t().to_owned());
        } else if reply.archive_registered {
            self.status(id, S::SettingsPageSystemRegistered.t().to_owned());
        } else if reply.offer_archives {
            if let Some(st) = self.windows.get_mut(&id) {
                st.app.offer_archive_registration();
            }
        }
    }
}
