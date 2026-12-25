use super::*;
use super::workers::Done;
use flit_core::git::GitEvent;
use flit_core::listing::DirStats;
use flit_core::ui::{IconRequest, IconResult};
use crate::places::{worth_keeping, Reply};

type SizeBatch = (TabId, u64, Vec<(u32, DirStats)>);

fn recipient(event: &ProviderEvent, owner: impl Fn(TabId) -> Option<WindowId>, active: Option<WindowId>) -> Option<WindowId> {
    match event {
        ProviderEvent::OpDone { tab: 0, id: 0, .. } => active,
        ProviderEvent::OpDone { tab, id: 0, .. } => owner(*tab).or(active),
        ProviderEvent::Changes { tab, .. }
        | ProviderEvent::Rescan { tab, .. }
        | ProviderEvent::DirSize { tab, .. }
        | ProviderEvent::DirSizeBatch { tab, .. }
        | ProviderEvent::SizesSkipped { tab, .. }
        | ProviderEvent::OpDone { tab, .. }
        | ProviderEvent::OpProgress { tab, .. }
        | ProviderEvent::OpNotice { tab, .. }
        | ProviderEvent::OpConflict { tab, .. }
        | ProviderEvent::OpConflicts { tab, .. }
        | ProviderEvent::OpFailure { tab, .. }
        | ProviderEvent::Untrashable { tab, .. }
        | ProviderEvent::Navigate { tab, .. }
        | ProviderEvent::NetworkConnected { tab, .. }
        | ProviderEvent::SavedServerConnected { tab, .. }
        | ProviderEvent::NetworkDiscovery { tab, .. }
        | ProviderEvent::Reveal { tab, .. }
        | ProviderEvent::Hashed { tab, .. }
        | ProviderEvent::Measured { tab, .. }
        | ProviderEvent::Status { tab, .. }
        | ProviderEvent::Unwatched { tab, .. }
        | ProviderEvent::Access { tab, .. }
        | ProviderEvent::NotExecutable { tab, .. }
        | ProviderEvent::WrongPassphrase { tab, .. }
        | ProviderEvent::OpenAsk { tab, .. }
        | ProviderEvent::MountAsk { tab, .. }
        | ProviderEvent::MountAskDone { tab, .. }
        | ProviderEvent::Denied { tab, .. } => owner(*tab),
    }
}

fn keep_recovery_error(kept: &mut Option<String>, event: &ProviderEvent) {
    let ProviderEvent::OpDone { tab: 0, id: 0, error: Some(error), .. } = event else { return };
    let error = flit_core::i18n::localize(&error.to_string()).into_owned();
    *kept = Some(match kept.take() {
        Some(earlier) => format!("{earlier}\n{error}"),
        None => error,
    });
}

fn deliver_git<'a>(mut apps: impl Iterator<Item = &'a mut App>, event: GitEvent) {
    if let Some(app) = apps.find(|app| owns_tab(app, event.tab())) {
        app.on_git(event);
    }
}

impl<P: Platform> Handler<P> {
    fn kept_icon(&mut self, req: &IconRequest, image: flit_core::ui::Bitmap) {
        self.kept.keep(req, &image);
        for st in self.windows.values_mut() {
            st.app.on_icon(&mut st.gfx, req.key, IconResult::Ready(image.clone()));
        }
    }

    pub(super) fn drain(&mut self) {
        let now = Instant::now();
        let mut sizes: Option<SizeBatch> = None;
        let mut bin_changed = false;
        loop {
            let ev = self.events.try_recv().ok();
            if let (Some(ProviderEvent::DirSize { tab, gen, idx, stats }), Some((batch_tab, batch_gen, items))) = (&ev, &mut sizes) {
                if tab == batch_tab && gen == batch_gen {
                    items.push((*idx, *stats));
                    continue;
                }
            }
            if let Some((tab, gen, items)) = sizes.take() {
                self.dispatch(ProviderEvent::DirSizeBatch { tab, gen, items }, now);
            }
            match ev {
                Some(ProviderEvent::DirSize { tab, gen, idx, stats }) => sizes = Some((tab, gen, vec![(idx, stats)])),
                Some(ProviderEvent::Rescan { tab: LocalProvider::BIN_WATCH, gen: 0 }) => {
                    for app in self.apps_mut() {
                        app.bin_changed();
                    }
                }
                Some(ProviderEvent::Rescan { tab: LocalProvider::BIN_WATCH, .. }) => bin_changed = true,
                Some(ev) => self.dispatch(ev, now),
                None => break,
            }
        }
        if bin_changed {
            self.local.bin_changed();
        }
        self.drain_done(now);
    }

    fn dispatch(&mut self, ev: ProviderEvent, now: Instant) {
        match &ev {
            ProviderEvent::OpDone { error: Some(e), .. } => tracing::warn!("operation failed: {}", flit_core::redact::passwords(&e.to_string())),
            ProviderEvent::Hashed { result: Err(e), .. } => tracing::warn!("hashing failed: {}", flit_core::redact::passwords(e)),
            ProviderEvent::Denied { error, .. } => tracing::warn!("{}", flit_core::redact::passwords(error)),
            _ => {}
        }
        let target = recipient(&ev, |tab| self.window_of_tab(tab), self.active);
        if target.is_none() {
            keep_recovery_error(&mut self.load_error, &ev);
        }
        if let Some(st) = target.and_then(|id| self.windows.get_mut(&id)) {
            st.app.on_provider_event(ev, now);
        }
    }

    fn worker_replies(&mut self) {
        while let Ok(done) = self.workers.done.try_recv() {
            match done {
                Done::FolderLabels => {
                    for app in self.apps_mut() {
                        app.refresh_folder_labels();
                    }
                }
                Done::Icon { req, result: IconResult::Ready(image), .. } if worth_keeping(&req) => self.kept_icon(&req, image),
                Done::Refreshed { req, image } => self.kept_icon(&req, image),
                Done::Icon { window, req, result } => self.with_window(window, |st| st.app.on_icon(&mut st.gfx, req.key, result)),
                Done::Thumb { window, key, result } => self.with_window(window, |st| st.app.on_thumb(&mut st.gfx, key, result)),
                Done::Overlays { window, reply } => self.with_window(window, |st| st.app.on_overlays(&mut st.gfx, reply)),
                Done::TypeName(ext, name) => {
                    for app in self.apps_mut() {
                        app.on_type_name(ext.clone(), name.clone());
                    }
                }
                Done::LinkChoices { window, generation, choices } => self.with_window(window, |st| st.app.on_event(&Event::LinkChoices { generation, choices }, Instant::now())),
                Done::Preview { window, gen, data } => self.with_window(window, |st| st.app.on_preview(gen, data)),
                Done::JsonRows { window, gen, rows } => self.with_window(window, |st| st.app.on_json_rows(gen, rows)),
                Done::Pretty { window, gen, result } => self.with_window(window, |st| st.app.on_pretty(gen, result)),
                Done::PdfPage { window, gen, page, image } => self.with_window(window, |st| st.app.on_pdf_page(&mut st.gfx, gen, page, image)),
                Done::ColumnProps { window, tab, gen, ask, rows } => self.with_window(window, |st| st.app.on_shell_props(tab, gen, ask, rows)),
                Done::QuickView { window, shown } => self.with_window(window, |st| st.app.on_quick_view(shown)),
                Done::Backdrop { window, gen, image } => self.with_window(window, |st| st.app.on_backdrop(gen, image)),
                Done::Browsed { window, path } => self.with_window(window, |st| st.app.on_browsed(path)),
                Done::ActionIconBrowsed { window, request, path } => self.with_window(window, |st| st.app.on_action_icon_browsed(request, path)),
                Done::ActionIconChecked { window, request, valid } => self.with_window(window, |st| st.app.on_action_icon_checked(request, valid)),
                Done::Sorted { window, tab, gen, view, base_len, order, ms } => {
                    self.with_window(window, |st| st.app.on_resorted(tab, gen, view, base_len, order));
                    if let Some(m) = &mut self.metrics {
                        m.on_sorted(ms);
                    }
                }
                Done::PictureShare { window, tab, ask, share } => self.with_window(window, |st| st.app.on_picture_share(tab, ask, share)),
            }
        }
    }

    fn drain_done(&mut self, now: Instant) {
        self.worker_replies();
        self.take_opens();
        while let Ok((window, ev)) = self.tags.events.try_recv() {
            if let Some(id) = window {
                self.with_window(id, |st| st.app.on_tags(ev, now));
            } else {
                for app in self.apps_mut() {
                    app.on_tags(ev.clone(), now);
                }
            }
        }
        while let Ok(ev) = self.git.events.try_recv() {
            deliver_git(self.apps_mut(), ev);
        }
        while let Ok((window, ev)) = self.search.events.try_recv() {
            self.with_window(window, |st| st.app.on_search_event(ev, now));
        }
        for change in self.quick.poll() {
            let Some(list) = flit_core::quick_sync::apply_incoming(&self.saved.nav.pinned, &change) else { continue };
            for app in self.apps_mut() {
                app.set_pinned(list.clone());
            }
            self.saved.nav.pinned = list;
            self.sync_tray();
            self.save_state();
        }
        for reply in self.places.poll() {
            match reply {
                Reply::Places(places) => {
                    self.distros = Some(places.wsl.clone());
                    for app in self.apps_mut() {
                        app.set_places(places.clone());
                    }
                }
                Reply::Failed(window, message) => {
                    tracing::warn!("library: {message}");
                    if let Some(st) = self.windows.get_mut(&window) {
                        st.app.library_failed(&message);
                    }
                }
                Reply::Missing(gone) => {
                    for app in self.apps_mut() {
                        app.forget_missing(&gone);
                    }
                }
                Reply::Pin(window, folders, files) => {
                    if let Some(st) = self.windows.get_mut(&window) {
                        st.app.pin_entries(folders, files);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "../../test/replies.rs"]
mod tests;
