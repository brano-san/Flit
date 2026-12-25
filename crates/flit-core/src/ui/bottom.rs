use super::layouts::{layout_of_zoom, step_zoom};
use super::{centered, App, Hit, BIN_BUTTONS, G_BRANCH};
use super::tab::LiveOff;
use crate::fmt as format;
use crate::i18n::{P, S};
use crate::render::Rect;
use crate::sort::Folders;
use crate::text::{Gfx, TextBackend};
use crate::theme::Theme;
use bumpalo::Bump;

pub(super) const ELAPSED_MIN_MS: u128 = 500;
const ARRIVE_ELAPSED: u8 = 0;
const ARRIVE_BUTTONS: u8 = 1;
const ARRIVE_BRANCH: u8 = 2;
const ARRIVE_MESSAGE: u8 = 3;
const ARRIVE_UNDO: u8 = 4;
const BUTTON_W: f32 = 26.0;
const MESSAGE_W: f32 = 240.0;
const MESSAGE_MIN_W: f32 = 100.0;
const ROLL_LIFT: f32 = 8.0;
const ROLL: std::time::Duration = std::time::Duration::from_millis(120);

#[derive(Default)]
pub(super) struct Roll {
    tab: Option<u64>,
    shown: String,
    old: Option<(String, std::time::Instant)>,
}

impl Roll {
    pub fn show(&mut self, tab: u64, label: &str, animate: bool, now: std::time::Instant) -> Option<(String, f32)> {
        if self.tab != Some(tab) {
            *self = Roll { tab: Some(tab), shown: label.to_owned(), old: None };
        } else if self.shown != label {
            let old = std::mem::replace(&mut self.shown, label.to_owned());
            self.old = animate.then_some((old, now));
        }
        if !animate || self.old.as_ref().is_some_and(|o| now.saturating_duration_since(o.1) >= ROLL) {
            self.old = None;
        }
        self.old.as_ref().map(|(o, at)| (o.clone(), super::widgets::eased(*at, now, ROLL)))
    }
}
const ZOOM_W: f32 = 46.0;
const G_CLOCK: &str = "\u{E81C}";
const G_FOLDER: &str = "\u{E8B7}";
const G_FILE: &str = "\u{E7C3}";
const G_ORDER: &str = "\u{E8CB}";
const G_SUBFOLDERS: &str = "\u{E8F4}";
const G_RETAIN: &str = "\u{E718}";
const G_HIDDEN: &str = "\u{E8BB}";
const G_WARNING: &str = "\u{E7BA}";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum BottomHit {
    Subfolders,
    Retain,
    Folders,
    Files,
    Order,
    Layout,
    Zoom,
    Elapsed,
    Undo,
    LiveOff,
}

impl App {
    pub(super) fn bottom_command(&self, b: BottomHit) -> &'static str {
        match b {
            BottomHit::Subfolders => "subfolders.toggle",
            BottomHit::Folders => "view.toggle_folders",
            BottomHit::Files => "view.toggle_files",
            BottomHit::Order => "view.sort.cycle_folders",
            BottomHit::Undo => "edit.undo",
            BottomHit::Retain => "filter.retain",
            BottomHit::LiveOff if self.tab().live_off == Some(LiveOff::Limit) => "folder.raise_watch_limit",
            BottomHit::LiveOff | BottomHit::Layout | BottomHit::Zoom | BottomHit::Elapsed => "",
        }
    }

    pub(super) fn bottom_live(&self, b: BottomHit) -> bool {
        let drawn = self.layout.status.h > 0.0 && !self.search.active && self.dialogs.picker.is_none();
        drawn
            && match b {
                BottomHit::Undo => self.tab().undo.is_some(),
                BottomHit::LiveOff => self.tab().live_off.is_some(),
                _ => true,
            }
    }

    pub(super) fn bottom_hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.layout.bar.iter().find(|(_, r)| r.contains(x, y)).map(|&(b, _)| Hit::Bottom(b)).or_else(|| self.layout.status_text.contains(x, y).then_some(Hit::StatusText))
    }

    pub(super) fn bottom_click(&mut self, b: BottomHit) {
        match b {
            BottomHit::Subfolders => self.toggle_subfolders(),
            BottomHit::Retain => self.toggle_retain_filter(),
            BottomHit::Folders => self.toggle_kind(true),
            BottomHit::Files => self.toggle_kind(false),
            BottomHit::Order => {
                self.run_action("view.sort.cycle_folders", std::time::Instant::now());
            }
            BottomHit::Undo => {
                self.tab_mut().undo = None;
                self.undo();
            }
            BottomHit::Elapsed => {}
            BottomHit::LiveOff => self.raise_watch_limit(),
            BottomHit::Layout | BottomHit::Zoom => {
                let r = self.layout.bar.iter().find(|x| x.0 == b).map_or(Rect::default(), |x| x.1);
                let menu = self.build_layout_menu();
                self.button_menu(Hit::Bottom(b), r.x, r.y, menu);
                if b == BottomHit::Zoom {
                    self.menu_right = Some(r.right());
                }
            }
        }
        self.dirty = true;
    }

    pub(super) fn toggle_retain_filter(&mut self) {
        self.prefs.retain_filter = !self.prefs.retain_filter;
        for t in self.tabs.all_mut() {
            t.retain_filter = self.prefs.retain_filter;
        }
    }

    pub(super) fn bottom_on(&self, b: BottomHit) -> Option<bool> {
        match b {
            BottomHit::Subfolders => Some(self.tab().deep()),
            BottomHit::Retain => Some(self.prefs.retain_filter),
            BottomHit::Folders => Some(!self.tab().view_spec.hide_dirs),
            BottomHit::Files => Some(!self.tab().view_spec.hide_files),
            _ => None,
        }
    }

    pub(super) fn bottom_wheel(&mut self, dx: f32, dy: f32, now: std::time::Instant) -> bool {
        if !matches!(self.hover, Hit::Bottom(BottomHit::Zoom | BottomHit::Layout)) {
            return false;
        }
        let n = if super::pointer::upright(dx, dy) { self.wheel_steps.add(super::pointer::Steps::Zoom, dy, now) } else { 0 };
        for _ in 0..n.unsigned_abs() {
            let z = if self.tab().mode.zoomed() { self.tab().zoom } else { super::layouts::ZOOM_DETAILS };
            self.set_zoom(step_zoom(z, n > 0));
        }
        true
    }

    pub(super) fn bottom_tip(&self, b: BottomHit) -> S {
        let spec = self.tab().view_spec;
        match b {
            BottomHit::Subfolders if self.tab().deep() => S::TooltipSubfoldersOn,
            BottomHit::Subfolders => S::TooltipSubfoldersOff,
            BottomHit::Retain if self.prefs.retain_filter => S::TooltipRetainFilter,
            BottomHit::Retain => S::TooltipResetFilter,
            BottomHit::Folders if spec.hide_dirs => S::TooltipFoldersHidden,
            BottomHit::Folders => S::TooltipFoldersShown,
            BottomHit::Files if spec.hide_files => S::TooltipFilesHidden,
            BottomHit::Files => S::TooltipFilesShown,
            BottomHit::Order => match spec.sort.folders {
                Folders::First => S::TooltipOrderFirst,
                Folders::Last => S::TooltipOrderLast,
                Folders::Mixed => S::TooltipOrderMixed,
                Folders::HiddenLast => S::TooltipOrderHiddenLast,
            },
            BottomHit::Layout => S::TooltipLayoutPicker,
            BottomHit::Zoom => S::TooltipZoom,
            BottomHit::Elapsed if self.tab().stats.op.is_some() => S::TooltipElapsedOp,
            BottomHit::Elapsed => S::TooltipElapsed,
            BottomHit::Undo => S::DescribeEditUndo,
            BottomHit::LiveOff if self.tab().live_off == Some(LiveOff::Limit) => S::TooltipLiveOffLimit,
            BottomHit::LiveOff => S::TooltipLiveOff,
        }
    }

    pub(super) fn filter_placeholder<'a>(&self, arena: &'a Bump) -> &'a str {
        let Some(v) = current_view(self) else { return S::FilterIdle.t() };
        let c = v.all_counts();
        let n = if self.tab().deep() { c.dirs + c.files } else { v.snap().order.len() };
        let mut label = bumpalo::collections::String::new_in(arena);
        crate::trn_into!(&mut label, P::FilterFiles, n);
        label.into_bump_str()
    }

    fn bar_button<B: TextBackend>(&mut self, g: &mut Gfx<B>, t: &Theme, r: Rect, b: BottomHit, glyph: &str, on: bool) {
        let s3 = self.s(3.0);
        let lit = self.lit(Hit::Bottom(b));
        if lit > 0.0 {
            g.dl.round_rect(r, super::widgets::faded(t.button_hover, lit), s3);
        }
        centered(g, r, if on { super::widgets::filled(glyph) } else { glyph }, self.icon_font(12.0), if on { t.text } else { t.text_dim });
        self.layout.bar.push((b, r));
    }

    fn counter<B: TextBackend>(&mut self, g: &mut Gfx<B>, t: &Theme, right: f32, b: BottomHit, label: &str, settled: bool) -> f32 {
        let r = self.status_face();
        let now = self.last_frame.unwrap_or_else(std::time::Instant::now);
        let (tab, animate) = (self.tab().id, self.animations && settled);
        let roll = &mut self.rolls[usize::from(b == BottomHit::Folders)];
        let rolling = roll.show(tab, label, animate, now);
        self.motion |= rolling.is_some();
        let spec = self.tab().view_spec;
        let (glyph, hidden) = if b == BottomHit::Folders { (G_FOLDER, spec.hide_dirs) } else { (G_FILE, spec.hide_files) };
        let font = self.ui_font(12.0);
        let (pad, icon) = (self.s(6.0), self.s(16.0));
        let w = self.counter_w(g, label);
        let br = Rect::new(right - w, r.y + self.s(2.0), w, r.h - self.s(4.0));
        let lit = self.lit(Hit::Bottom(b));
        if lit > 0.0 {
            g.dl.round_rect(br, super::widgets::faded(t.button_hover, lit), self.s(3.0));
        }
        let ir = Rect::new(br.x + pad, br.y, icon, br.h);
        centered(g, ir, glyph, self.icon_font(12.0), t.text_dim);
        if hidden {
            centered(g, ir, G_HIDDEN, self.icon_font(7.0), t.text_dim);
        }
        let m = g.metrics(font);
        let baseline = (r.y + (r.h + m.ascent - m.descent) / 2.0).round();
        let ink = if hidden { t.text_dim.alpha(0x90) } else { t.text_dim };
        match rolling {
            Some((old, e)) => {
                let lift = self.s(ROLL_LIFT);
                g.dl.set_clip(Some(br));
                g.text(ir.right() + pad, (baseline - e * lift).round(), &old, font, super::widgets::faded(ink, 1.0 - e), f32::INFINITY);
                g.text(ir.right() + pad, (baseline + (1.0 - e) * lift).round(), label, font, super::widgets::faded(ink, e), f32::INFINITY);
                g.dl.set_clip(None);
            }
            None => {
                g.text(ir.right() + pad, baseline, label, font, ink, f32::INFINITY);
            }
        }
        self.layout.bar.push((b, br));
        br.x - self.s(2.0)
    }

    fn bar_message<'a>(&self, arena: &'a Bump, t: &Theme) -> (&'a str, crate::render::Color) {
        let tab = self.tab();
        let mut s = bumpalo::collections::String::new_in(arena);
        let mut color = t.text_dim;
        if let Some(message) = &tab.status {
            s.push_str(&message.text);
            color = if message.error { t.error } else { t.text };
        } else if self.quick_tags {
            self.quick_tag_hint(&mut s);
            color = t.text;
        } else if let Some(n) = tab.undo.as_ref().map(|(n, _)| *n) {
            crate::trn_into!(&mut s, P::UiJobTrashBar, n as u64);
            color = t.text;
        } else if let Some(v) = current_view(self) {
            let k = v.selected_count();
            if k > 0 {
                crate::trn_into!(&mut s, P::UiStatusSelected, k);
                let size = v.selected_size();
                if size > 0 {
                    s.push_str("  ");
                    format::size_in(&mut s, size, self.style.decimal);
                }
            }
            if let Some(total) = self.unpacked_total() {
                if !s.is_empty() {
                    s.push_str("    ");
                }
                let mut size = String::new();
                format::size_in(&mut size, total, self.style.decimal);
                crate::tr_into!(&mut s, S::UiStatusUnpacked, size = size);
            }
            if !v.snap().done {
                if !s.is_empty() {
                    s.push_str("    ");
                }
                s.push_str(S::UiStatusLoading.t());
            }
        } else if let Some(l) = &tab.loading {
            s.push_str(l.note.as_deref().unwrap_or(S::UiStatusLoading.t()));
        }
        (s.into_bump_str(), color)
    }

    fn counter_w<B: TextBackend>(&self, g: &mut Gfx<B>, label: &str) -> f32 {
        g.measure(label, self.ui_font(12.0)) + self.s(16.0) + 3.0 * self.s(6.0)
    }

    pub(super) fn draw_status<B: TextBackend>(&mut self, g: &mut Gfx<B>, arena: &Bump, t: &Theme) {
        let r = self.status_face();
        self.layout.bar.clear();
        let right_from = g.dl.instances.len();
        let font = self.ui_font(12.0);
        let m = g.metrics(font);
        let baseline = (r.y + (r.h + m.ascent - m.descent) / 2.0).round();
        let pad = self.s(10.0);
        let bw = self.s(BUTTON_W);
        let br = |x: f32| Rect::new(x, r.y + (r.h - bw).max(0.0) / 2.0, bw, bw.min(r.h));
        let mut right = r.right() - self.s(6.0);
        let (message, color) = self.bar_message(arena, t);
        let trashed = self.tab().undo.is_some();
        let important = trashed || self.tab().status.is_some();
        let undo_label = S::ActionsEditUndo.t();
        let undo_w = if trashed { g.measure(undo_label, font) + self.s(16.0) } else { 0.0 };
        let undo_room = if trashed { undo_w + self.s(4.0) } else { 0.0 };
        let full = g.measure(message, font);
        let [reserve, least] = [MESSAGE_W, MESSAGE_MIN_W].map(|most| if important { full.min(self.s(most)) + undo_room + 2.0 * pad } else { self.s(6.0) });
        let filter_end = self.nav.filter.field.x + self.s(super::filter::MIN_W) + 2.0 * bw + self.s(10.0);
        let limit = filter_end + reserve;
        let tab = self.tab();
        let current = tab.view.as_ref().filter(|v| v.snap().gen == tab.gen && !tab.location().is_home_page());
        let counters = current.map(|v| {
            let (spec, all, shown) = (v.snap().view, v.all_counts(), v.shown_counts());
            let label = |n: usize, total: usize, hidden: bool| match hidden {
                true => bumpalo::format!(in arena, "0/{}", total),
                false if n == total => bumpalo::format!(in arena, "{}", total),
                false => bumpalo::format!(in arena, "{}/{}", n, total),
            };
            let (files, dirs) = (label(shown.files, all.files, spec.hide_files), label(shown.dirs, all.dirs, spec.hide_dirs));
            ([(BottomHit::Files, files), (BottomHit::Folders, dirs)], v.snap().done && tab.loading.is_none())
        });
        let counters_w: f32 = counters.iter().flat_map(|(labels, _)| labels).map(|(_, label)| self.counter_w(g, label) + self.s(2.0)).sum();
        let zoom_w = if self.tab().mode.zoomed() { self.s(ZOOM_W) + self.s(4.0) } else { 0.0 };
        let live_w = if self.tab().live_off.is_some() { bw + self.s(4.0) } else { 0.0 };
        let counted = if right - counters_w >= limit { counters_w } else { 0.0 };
        let controls = right - zoom_w - 2.0 * bw - self.s(8.0) - live_w - counted >= filter_end + least;
        let (mode, zoom) = (self.tab().mode, self.tab().zoom);
        if controls {
            let zr = Rect::new(right - self.s(ZOOM_W), r.y + self.s(2.0), self.s(ZOOM_W), r.h - self.s(4.0));
            if mode.zoomed() {
                let fill = Rect::new(zr.x, zr.y, zr.w * zoom.min(100) as f32 / 100.0, zr.h);
                g.dl.round_rect(zr, crate::theme::mix(t.input_bg, t.button_hover, self.lit(Hit::Bottom(BottomHit::Zoom)).max(f32::from(u8::from(self.menu_open_from(Hit::Bottom(BottomHit::Zoom)))))), self.s(3.0));
                if fill.w > 0.0 {
                    g.dl.round_rect(fill, t.accent.alpha(0x60), self.s(3.0));
                }
                let label = bumpalo::format!(in arena, "{}%", zoom);
                let w = g.measure(&label, font);
                g.text(zr.x + (zr.w - w) / 2.0, baseline, &label, font, t.text, f32::INFINITY);
                self.layout.bar.push((BottomHit::Zoom, zr));
                right = zr.x - self.s(4.0);
            }
            let look = if mode.zoomed() { layout_of_zoom(zoom) } else { mode };
            self.bar_button(g, t, br(right - bw), BottomHit::Layout, look.icon(), false);
            right -= bw + self.s(2.0);
            let order = self.tab().view_spec.sort.folders != Folders::First;
            self.bar_button(g, t, br(right - bw), BottomHit::Order, G_ORDER, order);
            right -= bw + self.s(6.0);
            if let Some(off) = self.tab().live_off {
                let b = br(right - bw);
                let lit = self.lit(Hit::Bottom(BottomHit::LiveOff));
                if lit > 0.0 {
                    g.dl.round_rect(b, super::widgets::faded(t.button_hover, lit), self.s(3.0));
                }
                centered(g, b, G_WARNING, self.icon_font(12.0), if off == LiveOff::Limit { t.error } else { t.text_dim });
                self.layout.bar.push((BottomHit::LiveOff, b));
                right -= bw + self.s(4.0);
            }
        }

        let in_bin = self.tab().view_loc.is_recycle_bin();
        let branch = self.git_branch_label().filter(|_| !in_bin);
        let branch_min = g.measure(G_BRANCH, font) + self.s(16.0);

        if let Some((labels, settled)) = &counters {
            for (b, label) in labels {
                if right - self.counter_w(g, label) < limit {
                    break;
                }
                right = self.counter(g, t, right, *b, label, *settled);
            }
        }
        let mut arrived = bumpalo::collections::Vec::new_in(arena);
        let stats = self.tab().stats;
        let at = g.dl.instances.len();
        if let Some(done) = stats.op.or(stats.done).filter(|d| d.as_millis() > ELAPSED_MIN_MS) {
            let mut n = bumpalo::collections::String::new_in(arena);
            crate::i18n::decimal(&mut n, done.as_secs_f64(), 1);
            let label = arena.alloc_str(&crate::tr!(S::FilterSeconds, n = n));
            let w = g.measure(label, font);
            let icon = self.s(16.0);
            if right - w - icon - self.s(10.0) >= limit {
                right -= w + icon + self.s(10.0);
                centered(g, Rect::new(right, r.y, icon, r.h), G_CLOCK, self.icon_font(12.0), t.text_dim);
                g.text(right + icon + self.s(4.0), baseline, label, font, t.text_dim, f32::INFINITY);
                self.layout.bar.push((BottomHit::Elapsed, Rect::new(right, r.y, w + icon + self.s(4.0), r.h)));
                right -= self.s(6.0);
                arrived.push((ARRIVE_ELAPSED, at, g.dl.instances.len()));
            }
        }
        let at = g.dl.instances.len();

        let encoding = self.encoding_label();
        let encoding = [encoding.as_str()];
        let bin = BIN_BUTTONS.map(S::t);
        let labels: &[&str] = if in_bin {
            &bin
        } else if encoding[0].is_empty() {
            &[]
        } else {
            &encoding
        };
        let mut buttons = [Rect::default(); 3];
        for (k, label) in labels.iter().enumerate().rev() {
            let w = g.measure(label, font) + self.s(16.0);
            if right - w < limit {
                break;
            }
            right -= w;
            let b = Rect::new(right, r.y + self.s(2.0), w, r.h - self.s(4.0));
            buttons[k] = b;
            let lit = self.lit(if in_bin { Hit::Bin(k) } else { Hit::Encoding });
            if lit > 0.0 {
                g.dl.round_rect(b, super::widgets::faded(t.button_hover, lit), self.s(3.0));
            }
            g.text(b.x + self.s(8.0), baseline, label, font, t.text_dim, f32::INFINITY);
            right -= self.s(4.0);
        }
        if !labels.is_empty() {
            arrived.push((ARRIVE_BUTTONS, at, g.dl.instances.len()));
        }
        let at = g.dl.instances.len();
        self.layout.encoding = if in_bin { Rect::default() } else { buttons[0] };
        self.layout.bin = if in_bin { buttons } else { Default::default() };
        self.layout.branch = Rect::default();
        if let Some(label) = branch.filter(|_| right - limit >= branch_min) {
            let label = arena.alloc_str(&format!("{G_BRANCH} {label}"));
            let full = g.measure(label, font) + self.s(16.0);
            let (label, w) = if full <= right - limit {
                (&*label, full)
            } else {
                let name = arena.alloc_str(&format!("{G_BRANCH} {}", self.git_branch().unwrap_or_default()));
                let width = g.measure(name, font) + self.s(16.0);
                if width <= right - limit {
                    (&*name, width)
                } else {
                    (G_BRANCH, branch_min)
                }
            };
            right -= w;
            let b = Rect::new(right, r.y + self.s(2.0), w, r.h - self.s(4.0));
            let lit = self.lit(Hit::Branch);
            if lit > 0.0 {
                g.dl.round_rect(b, super::widgets::faded(t.button_hover, lit), self.s(3.0));
            }
            g.text(b.x + self.s(8.0), baseline, label, font, t.text_dim, f32::INFINITY);
            self.layout.branch = b;
            arrived.push((ARRIVE_BRANCH, at, g.dl.instances.len()));
        }

        self.size_filter(g, right - 2.0 * bw - self.s(10.0) - reserve);
        let left_from = g.dl.instances.len();
        self.draw_filter(g, t, arena);
        let mut x = self.nav.filter.field.right() + self.s(4.0);
        if self.tab().lists_subfolders() {
            self.bar_button(g, t, br(x), BottomHit::Subfolders, G_SUBFOLDERS, self.tab().deep());
            x += bw + self.s(2.0);
        }
        self.bar_button(g, t, br(x), BottomHit::Retain, G_RETAIN, self.prefs.retain_filter);
        x += bw + self.s(4.0);
        let left_end = x;
        x += pad;

        let room = (right - x - pad - undo_room).max(0.0);
        let text_w = full.min(room);
        let text_x = right - text_w;
        self.layout.status_text = if full > room && self.tab().status.is_some() { Rect::new(text_x, r.y, text_w, r.h) } else { Rect::default() };
        if text_w > 0.0 {
            let at = g.dl.instances.len();
            g.text(text_x, baseline, message, font, color, text_w);
            arrived.push((ARRIVE_MESSAGE, at, g.dl.instances.len()));
        }
        if trashed && right - x - pad >= undo_room {
            let at = g.dl.instances.len();
            let (label, w) = (undo_label, undo_w);
            let b = Rect::new(text_x - w - self.s(4.0), r.y + self.s(2.0), w, r.h - self.s(4.0));
            let lit = self.lit(Hit::Bottom(BottomHit::Undo));
            if lit > 0.0 {
                g.dl.round_rect(b, super::widgets::faded(t.button_hover, lit), self.s(3.0));
            }
            g.text(b.x + self.s(8.0), baseline, label, font, t.accent, f32::INFINITY);
            self.layout.bar.push((BottomHit::Undo, b));
            arrived.push((ARRIVE_UNDO, at, g.dl.instances.len()));
        }
        let now = self.last_frame.unwrap_or_else(std::time::Instant::now);
        let keys = arena.alloc_slice_fill_iter(arrived.iter().map(|a| a.0));
        if self.bar_arrivals.settle(self.tab().id, keys, self.animations, now) {
            self.motion = true;
        }
        for &(key, from, to) in &arrived {
            let shown = self.bar_arrivals.shown(key, now);
            if shown < 1.0 {
                let edge = g.dl.instances[from..to].iter().map(|i| i.rect[0] + i.rect[2]).fold(0.0, f32::max);
                g.dl.grow_range(from..to, shown, (edge, r.y + r.h / 2.0), 0.9);
                g.dl.shift_range(from..to, ((1.0 - shown) * self.s(12.0)).round(), 0.0);
            }
        }
        let right_start = if text_w > 0.0 { text_x - pad } else { right - self.s(2.0) };
        let radius = self.s(6.0);
        let (left, right) = (Rect::new(r.x, r.y, (left_end - r.x).max(0.0), r.h), Rect::new(right_start, r.y, (r.right() - right_start).max(0.0), r.h));
        g.dl.beneath(left_from, |dl| bar_piece(dl, t, r, left, true, radius));
        g.dl.beneath(right_from, |dl| bar_piece(dl, t, r, right, false, radius));
        self.layout.bar_pieces = [left, right];
    }

    pub(super) fn raise_watch_limit(&mut self) {
        if self.tab().live_off == Some(LiveOff::Limit) && !std::mem::replace(&mut self.raising_watch_limit, true) {
            self.effects.push(super::Effect::Settings(super::SettingsCmd::RaiseWatchLimit));
        }
    }

    pub fn watch_limit_raised(&mut self, outcome: &WatchLimit, now: std::time::Instant) {
        let asked = std::mem::replace(&mut self.raising_watch_limit, false);
        match outcome {
            WatchLimit::Raised(n) => {
                self.each_pane(|a, k| {
                    if a.tabs.items[k].live_off == Some(LiveOff::Limit) {
                        a.reload(k, now);
                    }
                });
                if asked {
                    self.status(crate::tr!(S::UiAppWatchLimitRaised, n = n));
                }
            }
            WatchLimit::Cancelled => {}
            WatchLimit::Failed(e) if asked => self.status_error(crate::tr!(S::UiAppWatchLimitFailed, error = crate::i18n::localize(e))),
            WatchLimit::Failed(_) => {}
        }
        self.dirty = true;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatchLimit {
    Raised(u64),
    Cancelled,
    Failed(String),
}

pub(super) fn bar_piece(dl: &mut crate::render::DrawList, t: &Theme, face: Rect, p: Rect, open_left: bool, radius: f32) {
    let shape = Rect::new(if open_left { p.x - radius } else { p.x }, p.y, p.w + radius, p.h + radius);
    dl.set_clip(Some(face));
    dl.round_rect(shape, t.chrome, radius);
    dl.outline(shape, t.separator, radius, 1.0);
    dl.set_clip(None);
}

fn current_view(a: &App) -> Option<&crate::view::DirView> {
    let tab = a.tab();
    tab.view.as_ref().filter(|v| v.snap().gen == tab.gen && !tab.location().is_home_page())
}

#[cfg(test)]
#[path = "../../test/ui/bottom.rs"]
mod tests;
