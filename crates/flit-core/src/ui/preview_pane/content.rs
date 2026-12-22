use super::*;

impl App {
    pub(super) fn subject(&self) -> Option<Subject> {
        let t = self.tab();
        let v = t.view.as_ref().filter(|v| v.snap().gen == t.gen)?;
        let l = v.listing();
        let in_bin = t.view_loc.is_recycle_bin();
        let dir_key = t.view_loc.to_windows().map(|p| p.as_bytes().to_vec()).unwrap_or_default();
        let base = Subject { title: t.title(), path: None, kind: Kind::Folder, entry: None, ext: Vec::new(), dir_key, many: None, drive: None, listing_gen: Some(t.gen) };
        match v.selected_count() {
            0 => Some(Subject { path: t.view_loc.to_windows().filter(|p| p.kind() != PathKind::Computer), ..base }),
            1 => {
                let i = v.focus.filter(|&f| v.is_selected(f)).or_else(|| v.selected().next())?;
                let e = l.entries[i as usize];
                let name = l.name(i);
                let row_dir = if crate::library::is_library(t.view_loc.path()) {
                    FsPath::parse_exact(crate::library::folder(l, i))
                } else if e.attrs & attr::NESTED != 0 {
                    t.view_loc.to_windows().map(|d| d.join(l.folder(i)))
                } else {
                    None
                };
                let path = if in_bin { recycle::recycled(l, i) } else { row_dir.as_ref().map_or_else(|| t.entry_location(i)?.to_windows(), |d| Some(d.join(name))) };
                let kind = if e.is_dir() { Kind::Folder } else { preview::kind_of(name) };
                let drive = (e.attrs & attr::VOLUME != 0).then(|| self.nav.sidebar.places.drives.iter().find(|d| d.path.as_bytes().get(..2).is_some_and(|p| p.eq_ignore_ascii_case(name)) && d.total > 0).map(|d| (d.total, d.free))).flatten();
                let dir_key = if in_bin { recycle::origin(l, i).to_vec() } else { row_dir.map_or(base.dir_key, |d| d.as_bytes().to_vec()) };
                Some(Subject { title: name::display(name).into_owned(), path, kind, entry: Some(e), ext: l.ext(i).to_vec(), dir_key, drive, listing_gen: None, ..base })
            }
            n => Some(Subject { title: crate::trn!(P::PreviewSelected, n), many: Some((n, v.selected_size())), path: None, ..base }),
        }
    }

    fn selection_types(&self) -> (Vec<SelectionType>, usize, usize) {
        let t = self.tab();
        let Some(v) = t.view.as_ref() else { return (Vec::new(), 0, 0) };
        let l = v.listing();
        let mut counts: FxHashMap<name::FoldedExt, usize> = FxHashMap::default();
        let (mut dirs, mut files) = (0, 0);
        for i in v.selected() {
            let dir = l.entries[i as usize].is_dir();
            if dir {
                dirs += 1;
            } else {
                files += 1;
                *counts.entry(name::fold_ext(l.ext(i))).or_default() += 1;
            }
        }
        let mut out: Vec<SelectionType> = counts.into_iter().map(|(ext, count)| SelectionType { label: self.ext_type_label(&ext, false), count, dir: false }).collect();
        if dirs > 0 {
            out.push(SelectionType { label: self.ext_type_label(&[], true), count: dirs, dir: true });
        }
        out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.label.cmp(&b.label)));
        (out, dirs, files)
    }

    pub(super) fn ext_type_label(&self, ext: &[u8], dir: bool) -> String {
        if dir {
            return S::DetailsTypeFolder.t().into();
        }
        match self.type_names.get(ext) {
            Some(Some(n)) if !n.is_empty() => n.clone(),
            _ if ext.is_empty() => S::DetailsTypeFile.t().into(),
            _ => crate::tr!(S::DetailsTypeExtFile, ext = name::display(ext).to_uppercase()),
        }
    }

    pub(in crate::ui) fn expire_previous_preview(&mut self, now: Instant) {
        if let Some(previous) = &self.preview.previous {
            if previous.until <= now {
                self.preview.previous = None;
            } else {
                self.arm_timer(now, previous.until);
            }
        }
    }

    pub(super) fn pretty_available(&self) -> bool {
        matches!(&self.preview.content, Content::Doc(d) if d.json_error.is_none()) && self.preview.subject.as_ref().is_some_and(|s| (!preview::is_json(s.kind) || self.preview.source) && preview::PrettyFormat::for_ext(&s.ext).is_some())
    }

    pub(super) fn toggle_pretty(&mut self) {
        let p = &mut self.preview;
        if matches!(p.pretty, Pretty::Loading) {
            return;
        }
        if let Pretty::On(raw) = std::mem::take(&mut p.pretty) {
            p.replace_text(raw);
            return;
        }
        let Some(s) = p.subject.as_ref().filter(|s| preview::PrettyFormat::for_ext(&s.ext).is_some()) else { return };
        let (Some(path), Some(entry)) = (s.path.clone(), s.entry) else { return };
        if !matches!(p.content, Content::Doc(_)) {
            return;
        }
        if entry.size > preview::PRETTY_FILE_LIMIT {
            self.status(S::PreviewPrettyTooLarge.t());
            return;
        }
        p.pretty = Pretty::Loading;
        self.effects.push(Effect::PrettyPreview(PreviewRequest { gen: p.gen, cancel: p.cancel.clone(), path, kind: s.kind, size: entry.size, details: false, px: 0, style: self.style.clone() }));
    }

    pub fn on_pretty(&mut self, gen: u64, result: Result<Doc, preview::PrettyError>) {
        let p = &mut self.preview;
        if p.gen != gen || !matches!(p.pretty, Pretty::Loading) {
            return;
        }
        p.pretty = Pretty::Off;
        self.dirty = true;
        match result {
            Ok(doc) => {
                if let Content::Doc(raw) = std::mem::replace(&mut p.content, Content::Empty) {
                    p.pretty = Pretty::On(raw);
                    p.replace_text(doc);
                }
            }
            Err(preview::PrettyError::Invalid) => self.status_error(S::PreviewPrettyInvalid.t()),
            Err(preview::PrettyError::TooLarge) => self.status(S::PreviewPrettyTooLarge.t()),
            Err(preview::PrettyError::Unavailable) => self.status_error(S::PreviewPrettyUnavailable.t()),
        }
    }

    pub(in crate::ui) fn sync_preview(&mut self, now: Instant, max_texture_size: u32) {
        let shown = self.preview.state.visible && !self.search.active && !self.on_home();
        let subject = if shown { self.subject() } else { None };
        let key = subject.as_ref().map_or(0, |subject| {
            if subject.many.is_none() {
                return subject.key();
            }
            let tab = self.tab();
            hash::hash(&(subject.key(), tab.id, tab.view.as_ref().map(|view| view.selection_rev())))
        });
        let wants_props = shown && self.preview.look.card && self.preview.state.details;
        let props_key = if wants_props { key } else { 0 };
        if props_key != self.preview.props_key {
            self.preview.props_key = props_key;
            self.preview.props.clear();
            self.preview.props_loading = false;
            let path = subject.as_ref().filter(|s| s.many.is_none() && s.entry.is_some()).and_then(|s| s.path.clone());
            if let (true, Some(path), Some(s)) = (wants_props, path, subject.as_ref()) {
                let gen = self.gen();
                let p = &mut self.preview;
                p.props_gen = gen;
                p.props_loading = true;
                let cancel = GenToken::default();
                cancel.set(gen);
                let req = PreviewRequest { gen, cancel, path, kind: s.kind, size: 0, details: true, px: 0, style: self.style.clone() };
                self.effects.push(Effect::Preview(req));
            }
        }
        if key != self.preview.key {
            self.preview.source_override = None;
        }
        let source = self.preview.source_override.unwrap_or(self.settings.opts.inspector_source) && subject.as_ref().is_some_and(|s| preview::has_source(s.kind, &s.ext));
        if key == self.preview.key && source == self.preview.source {
            return;
        }
        let gen = self.gen();
        let archived = self.archive_view().is_some();
        let (types, dirs, files) = if subject.as_ref().is_some_and(|s| s.many.is_some()) { self.selection_types() } else { (Vec::new(), 0, 0) };
        let p = &mut self.preview;
        p.restore_cover();
        p.fields = Default::default();
        let mut previous = p.previous.take().filter(|v| v.until > now);
        let cached = if previous.as_ref().is_some_and(|v| v.reusable && v.key == key && v.source == source) { previous.take() } else { None };
        let had_image = p.image.is_some();
        let reusable = p.previous_size().is_some_and(|n| n <= PREVIOUS_PREVIEW_BYTES);
        let presented = p.presented && !p.host.handler && !matches!(p.content, Content::Empty | Content::Loading | Content::Handler);
        if p.key != 0 && (presented || reusable && !p.holding) {
            if let Content::Pdf(pdf) = &mut p.content {
                pdf.cancel();
            }
            previous = Some(PreviousPreview {
                reusable,
                presented,
                key: p.key,
                subject: p.subject.take(),
                hscroll: p.hscroll,
                media: std::mem::take(&mut p.media),
                media_rows: std::mem::take(&mut p.media_rows),
                doc: p.doc.take(),
                facts: std::mem::take(&mut p.facts),
                image_rev: p.image_rev,
                scroll: p.scroll,
                source: p.source,
                until: now + if reusable { KEEP_PREVIEW_FOR } else { HOLD_PREVIEW_FOR },
                content: std::mem::take(&mut p.content),
                image: p.image.take(),
                px: p.image_px,
                pretty: match std::mem::take(&mut p.pretty) {
                    ready @ Pretty::On(_) => ready,
                    _ => Pretty::Off,
                },
            });
        }
        p.previous = previous;
        p.presented = false;
        p.pretty = Pretty::Off;
        p.source = source;
        p.key = key;
        p.gen = gen;
        p.cancel.set(gen);
        p.json_cancel.set(0);
        (p.scroll, p.hscroll) = (0.0, 0.0);
        p.doc = None;
        p.pick = Pick::default();
        p.media = Media::default();
        p.media_rows.clear();
        p.types = types;
        if dirs + files > 0 {
            if let Some(s) = p.subject.as_mut() {
                s.title = String::new();
            }
        }
        p.image = None;
        p.facts.clear();
        p.facts_ready = false;
        p.holding = false;
        if had_image {
            p.image_rev += 1;
        }
        if std::mem::take(&mut p.host).gen != 0 {
            self.effects.push(Effect::Host(HostCmd::Close));
        }
        self.expire_previous_preview(now);
        let p = &mut self.preview;
        p.content = Content::Empty;
        p.requested = None;
        p.subject = subject.clone().map(|mut s| {
            if s.many.is_some() {
                s.title = format!("{}, {}", crate::trn!(P::PreviewFolders, dirs), crate::trn!(P::PreviewFiles, files));
            }
            s
        });
        let Some(s) = subject.filter(|s| s.many.is_none() && s.drive.is_none()) else { return };
        let Some(path) = s.path else { return };
        if archived {
            p.content = Content::Basic(Some(Note::Archived));
            return;
        }
        if s.entry.is_some_and(|e| preview::waits_for_download(e.attrs)) && p.download != key {
            p.content = Content::Basic(Some(Note::OnlineOnly));
            return;
        }
        let side = p.r.body.w.max(p.r.body.h) * 2.0;
        let px = if s.kind == Kind::Image && !preview::is_svg(&s.ext) && !preview::is_raw(&s.ext) { preview::RASTER_PX.min(max_texture_size) } else { (side as u32).clamp(256, IMAGE_PX) };
        if let Some(cached) = cached.filter(|cached| cached.px >= px) {
            if matches!(cached.content, Content::Basic(_)) {
                p.facts = cached.facts;
                p.facts_ready = true;
                p.facts_gen = gen;
            }
            p.content = cached.content;
            p.image = cached.image;
            p.image_px = cached.px;
            p.pretty = cached.pretty;
            if p.image.is_some() {
                p.image_rev += 1;
            }
            self.request_facts();
            self.filter_json();
            return;
        }
        p.image_px = px;
        p.content = Content::Loading;
        p.requested = Some(now);
        let kind = if source { Kind::Source } else { s.kind };
        let req = PreviewRequest { gen, cancel: p.cancel.clone(), path, kind, size: s.entry.map_or(0, |e| e.size), details: false, px, style: self.style.clone() };
        self.effects.push(Effect::Preview(req));
    }

    pub fn on_preview(&mut self, gen: u64, data: PreviewData) {
        if gen != 0 && gen == self.preview.copy_gen {
            self.preview.copy_gen = 0;
            let full = match data {
                PreviewData::Image(b) => Some(b),
                _ => self.preview.image.clone(),
            };
            self.effects.extend(full.map(Effect::SetClipboardImage));
            return;
        }
        if let PreviewData::Props(groups) = &data {
            if self.quick_props(gen, groups) || self.properties_props(gen, groups) {
                return;
            }
            if gen == self.preview.props_gen && gen != 0 {
                self.preview.props.clone_from(groups);
                self.preview.props_loading = false;
                self.dirty = true;
                return;
            }
        }
        let p = &mut self.preview;
        if gen != p.gen {
            return;
        }
        self.dirty = true;
        p.visual_key = 0;
        if let PreviewData::Facts { poster, groups } = data {
            p.facts = groups;
            p.facts_ready = true;
            if let (Some(b), None, Content::Basic(_) | Content::Handler) = (poster, &p.image, &p.content) {
                p.image = Some(b);
                p.image_rev += 1;
            }
            return;
        }
        p.restore_cover();
        p.fields = Default::default();
        let (content, bitmap, hosted) = match data {
            PreviewData::Json(tree) => (Content::Json(Box::new(json_tree::View::new(tree))), None, None),
            PreviewData::Doc(d) => (Content::Doc(d), None, None),
            PreviewData::Image(b) => (Content::Image, Some(b), None),
            PreviewData::Folder(f) => (Content::Folder(std::sync::Arc::new(f)), None, None),
            PreviewData::Media { video, poster } => (Content::Media { video }, poster, Some(Hosted::Media { video })),
            PreviewData::Handler(clsid) => (Content::Handler, None, Some(Hosted::Handler(clsid))),
            PreviewData::Basic { poster, note } => (Content::Basic(note), poster, None),
            PreviewData::Props(_) => (Content::Basic(None), None, None),
            PreviewData::Pdf(sizes) => (Content::Pdf(pdf_view::PdfView::new(sizes)), None, None),
            PreviewData::Facts { .. } => return,
        };
        p.content = content;
        p.doc = None;
        p.pick = Pick::default();
        if let Some(b) = bitmap {
            p.image = Some(b);
            p.image_rev += 1;
        }
        self.request_facts();
        self.filter_json();
        let p = &mut self.preview;
        let (Some(what), Some(path)) = (hosted, p.subject.as_ref().and_then(|s| s.path.clone())) else { return };
        p.host = Host { gen, handler: matches!(what, Hosted::Handler(_)), video: what == Hosted::Media { video: true }, ..Host::default() };
        let rect = p.host.handler.then_some(p.r.body);
        let (volume, bg) = (p.state.volume, self.theme().bg.0);
        self.effects.push(Effect::Host(HostCmd::Show { gen, what, path, rect, volume, bg }));
    }

    fn request_facts(&mut self) {
        let p = &mut self.preview;
        let wanted = matches!(p.content, Content::Basic(None | Some(Note::Message(_) | Note::CannotPlay(_) | Note::TooLarge | Note::FromWeb)) | Content::Handler | Content::Image | Content::Media { .. })
            || matches!(&p.content,Content::Pdf(pdf) if pdf.title.is_empty() && pdf.author.is_empty());
        if !wanted || p.facts_gen == p.gen || p.gen == 0 {
            return;
        }
        let Some(s) = p.subject.as_ref().filter(|s| s.many.is_none() && s.drive.is_none()) else { return };
        let (Some(path), Some(entry)) = (s.path.clone(), s.entry.filter(|e| !e.is_dir())) else { return };
        p.facts_gen = p.gen;
        let req = PreviewRequest { gen: p.gen, cancel: p.cancel.clone(), path, kind: s.kind, size: entry.size, details: false, px: p.image_px.min(FACTS_PX), style: self.style.clone() };
        self.effects.push(Effect::PreviewFacts(req));
    }

    pub(in crate::ui) fn on_hosted(&mut self, ev: HostEvent) {
        let p = &mut self.preview;
        match ev {
            HostEvent::Ready { gen, ms } if gen == p.host.gen => {
                p.host.ready = true;
                let total = p.requested.take().map_or(0.0, |t| t.elapsed().as_secs_f64() * 1e3);
                tracing::debug!("hosted preview shown {total:.1} ms after selection, {ms} ms in the handler");
            }
            HostEvent::Failed { gen, message } if gen == p.host.gen => {
                p.restore_cover();
                let media = !p.host.handler;
                p.host = Host::default();
                p.content = if media { Content::Basic(Some(Note::CannotPlay(message))) } else { Content::Basic(Some(Note::Message(message))) };
            }
            HostEvent::FromWeb { gen } if gen == p.host.gen => {
                p.restore_cover();
                p.host = Host::default();
                p.content = Content::Basic(Some(Note::FromWeb));
            }
            HostEvent::Media { gen, position, duration, playing } if gen == p.host.gen => p.media = Media { position, duration, playing },
            HostEvent::Metadata { gen, rows } if gen == p.host.gen && gen != 0 => {
                p.media_rows = rows;
                p.visual_key = 0;
            }
            HostEvent::Frame(frames) => match frames.take() {
                Some((gen, frame)) if gen == p.host.gen && p.host.video => {
                    p.image = Some(frame);
                    p.image_rev += 1;
                }
                _ => return,
            },
            HostEvent::Released { gen } if gen == p.host.gen => {
                p.restore_cover();
                p.host = Host::default();
                p.content = Content::Basic(None);
                p.released = true;
                self.effects.push(Effect::Host(HostCmd::Close));
            }
            HostEvent::Hung { gen, handler } if gen == p.host.gen => {
                p.host = Host::default();
                p.content = Content::Basic(None);
                p.key = 0;
                self.effects.push(Effect::Host(HostCmd::Close));
                self.status_error(crate::tr!(crate::i18n::S::PreviewHandlerHung, handler = handler));
            }
            _ => return,
        }
        self.dirty = true;
    }

    pub(in crate::ui) fn reload_released_preview(&mut self) {
        if std::mem::take(&mut self.preview.released) {
            self.reload_preview();
        }
    }

    pub(in crate::ui) fn reload_preview(&mut self) {
        self.preview.key = 0;
        self.dirty = true;
    }

    pub(super) fn place_host(&mut self) {
        let p = &self.preview;
        if p.host.gen == 0 {
            return;
        }
        let covered = self.nav.palette.is_some() || self.ops.jobs.open || self.dialogs.modal() || self.search.active;
        let want = match () {
            _ if covered || p.r.pane.w <= 0.0 => None,
            _ if p.host.handler && p.host.ready && p.canvas().h > 0.0 => Some(p.canvas()),
            _ if p.host.video && p.host.started && p.r.media.h > 0.0 => Some(p.r.media),
            _ => None,
        };
        let margin = self.s(CARD_SHADOW);
        let hole = want.filter(|_| p.look.card && p.r.card.w > 0.0 && p.r.card.h > 0.0).map(|_| card_hole(p.r.card, margin));
        if want != p.host.placed {
            self.preview.host.placed = want;
            self.effects.push(Effect::Host(HostCmd::Place(want)));
        }
        if hole != self.preview.host.hole {
            self.preview.host.hole = hole;
            self.effects.push(Effect::Host(HostCmd::Hole(hole)));
        }
    }
}

const CARD_SHADOW: f32 = 14.0;

fn card_hole(card: Rect, margin: f32) -> Rect {
    Rect::new(card.x - margin, card.y - margin, card.w + 2.0 * margin, card.h + 2.0 * margin)
}

impl App {
    pub(in crate::ui) fn dismiss_card(&mut self, x: f32, y: f32) -> bool {
        let p = &self.preview;
        if !p.look.card || p.r.card.contains(x, y) || p.r.title.contains(x, y) {
            return false;
        }
        let inside = p.r.pane.contains(x, y);
        self.preview.look.card = false;
        self.layout();
        self.dirty = true;
        inside
    }
}
