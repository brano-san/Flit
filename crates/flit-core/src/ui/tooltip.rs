use super::actions::{index, ACTIONS};
use super::ops::TIMER_SLACK;
use super::options::InspectorAt;
use super::preview_pane::{PaneHit, PaneTool, Scale};
use super::settings_page::SHit;
use super::widgets::{Paint, RADIUS};
use super::{App, Column, Drag, Hit, ViewMode};
use crate::i18n::S;
use crate::render::Rect;
use crate::text::{Gfx, TextBackend};
use crate::theme::Theme;
use std::time::{Duration, Instant};

pub(super) const DELAY: Duration = Duration::from_millis(600);
const GAP: f32 = 6.0;
const PAD_X: f32 = 12.0;
const PAD_Y: f32 = 8.0;
const LINE_GAP: f32 = 6.0;
const MAX_W: f32 = 520.0;

pub(super) fn clipped(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Tip {
    pub hit: Hit,
    pub at: Instant,
    pub shown: Option<Instant>,
    pub pinned: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TipText {
    pub line: String,
    pub command: Option<String>,
    pub keys: Vec<String>,
    pub details: Vec<String>,
}

fn view_tip(mode: ViewMode) -> S {
    match mode {
        ViewMode::None => S::TooltipViewNone,
        ViewMode::Folder => S::TooltipViewFolder,
        ViewMode::Subfolders => S::TooltipViewSubfolders,
    }
}

fn text(line: S, command: &str) -> (String, Option<&str>) {
    (line.t().to_owned(), Some(command).filter(|c| !c.is_empty()))
}

impl App {
    pub(super) fn tip_hover(&mut self, h: Hit, now: Instant) {
        if self.tip_pinned() {
            return;
        }
        let quiet = self.tooltips && self.drag == Drag::None && self.pressed == Hit::None && self.own_menu.is_none() && self.dialogs.confirm.is_none();
        let wanted = quiet && !matches!(h, Hit::FormInfo(_)) && self.tip_anchor(h).is_some() && self.tip_text(h).is_some();
        match (wanted, self.tip) {
            (true, Some(t)) if t.hit == h => {}
            (true, prev) => {
                let shown = prev.is_some_and(|t| t.shown.is_some());
                let chained = shown && !matches!(h, Hit::Row(_) | Hit::Pane(..) | Hit::SearchRow(_));
                if shown && !chained {
                    self.tip_hide();
                }
                let at = if chained { now } else { now + DELAY };
                self.tip = Some(Tip { hit: h, at, shown: chained.then_some(now), pinned: false });
                if chained {
                    self.dirty = true;
                } else {
                    self.arm_timer(now, at);
                }
            }
            (false, Some(_)) => self.tip_hide(),
            (false, None) => {}
        }
    }

    pub(super) fn tip_timer(&mut self, now: Instant) {
        let Some(t) = self.tip.filter(|t| t.shown.is_none()) else { return };
        if now + TIMER_SLACK < t.at {
            return self.arm_timer(now, t.at);
        }
        let hovered = if matches!(t.hit, Hit::SearchRow(_)) { self.search_tip_hit() } else { self.hover };
        if self.tip_anchor(t.hit).is_none() || hovered != t.hit {
            self.tip = None;
            return;
        }
        self.tip = Some(Tip { shown: Some(now), ..t });
        self.dirty = true;
    }

    pub(super) fn tip_pinned(&self) -> bool {
        self.tip.is_some_and(|t| t.pinned)
    }

    pub(super) fn toggle_form_info(&mut self, k: usize, now: Instant) {
        let hit = Hit::FormInfo(k);
        if self.tip.is_some_and(|t| t.hit == hit && t.pinned) {
            self.tip_hide();
        } else {
            self.form_a11y_focus(k);
            if self.tip_anchor(hit).is_some() {
                self.tip = Some(Tip { hit, at: now, shown: Some(now), pinned: true });
                self.dirty = true;
            }
        }
    }

    pub(super) fn tip_hide(&mut self) {
        if let Some(t) = self.tip.take() {
            self.dirty |= t.shown.is_some();
        }
    }

    pub(super) fn set_tooltips(&mut self, on: bool) {
        self.tooltips = on;
        if !on {
            self.tip_hide();
        }
    }

    pub fn tooltip(&self) -> Option<TipText> {
        self.tip.filter(|t| t.shown.is_some() && (self.tooltips || t.pinned)).and_then(|t| self.tip_text(t.hit))
    }

    fn tip_anchor(&self, h: Hit) -> Option<Rect> {
        let l = &self.layout;
        let p = &self.tabs.panels;
        let r = match h {
            Hit::Menu => p.menu,
            Hit::QuickToggle => p.quick,
            Hit::Caption(i) => *p.caption.get(i)?,
            Hit::Tab(i) => l.tabs.get(i)?.0,
            Hit::TabClose(i) => l.tabs.get(i)?.1,
            Hit::NewTab => l.new_tab,
            Hit::TabActions => l.actions,
            Hit::TabScroll(right) => l.tab_arrows[usize::from(right)],
            Hit::Nav(i) => *l.nav.get(i)?,
            Hit::ViewMode => l.view,
            Hit::Bookmark => l.bookmark,
            Hit::PanelMenu => l.more,
            Hit::CrumbScroll(right) => l.crumb_arrows[usize::from(right)],
            Hit::Crumb(i) => *l.crumbs.get(i)?,
            Hit::CrumbChevron(i) => *l.crumb_chevrons.get(i)?,
            Hit::QuickClear => self.nav.sidebar.clear,
            Hit::GoButton(_) => self.palette_button(h)?,
            Hit::OpsButton => l.ops_button,
            Hit::Encoding => l.encoding,
            Hit::Branch => l.branch,
            Hit::GitAbort => l.git_bar[2],
            Hit::GitConflicts => l.git_bar[3],
            Hit::Bin(k) => *l.bin.get(k)?,
            Hit::Side(i) if self.nav.sidebar.items.get(i)?.offline => *self.nav.sidebar.rects.get(i)?,
            Hit::SidePin(i) => self.nav.sidebar.rects.get(i).map(|r| self.nav.sidebar.pin_rect(*r, self.scale))?,
            Hit::Eject => self.eject_rect()?,
            Hit::GrantAccess => self.grant_rect()?,
            Hit::FilterClose => self.nav.filter.close,
            Hit::FilterField => self.nav.filter.field,
            Hit::Bottom(b) => l.bar.iter().find(|x| x.0 == b)?.1,
            Hit::StatusText => l.status_text,
            Hit::PaletteClose | Hit::PaletteDescribe | Hit::PaletteScroll(_) | Hit::PaletteKeys(_) => self.palette_button(h)?,
            Hit::Preview(ph) => self.preview_rect(ph)?,
            Hit::Settings(SHit::Context) => self.settings.screen.as_ref()?.context,
            Hit::Settings(SHit::Modified) => self.settings.screen.as_ref()?.modified,
            Hit::Settings(SHit::Nav(k)) => self.settings_nav_tip(k)?.0,
            Hit::Row(r) => self.row_tip_anchor(r)?,
            Hit::Pane(i, Some(row)) => self.pane_tip_anchor(i, row)?,
            Hit::SearchRow(row) => self.search_tip_anchor(row)?,
            Hit::FormInfo(k) => self.dialogs.form.as_ref()?.info_anchor(k)?,
            Hit::Map(spot) => self.map_tip_anchor(spot)?,
            _ => return None,
        };
        (r.w > 0.0 && r.h > 0.0).then_some(r)
    }

    fn row_tip_anchor(&self, row: usize) -> Option<Rect> {
        let cell = self.row_rect(row)?;
        let p = self.item_parts(cell);
        let r = if self.layout.mode.rows() { Rect::new(p.icon.x, cell.y, p.name.right() - p.icon.x, cell.h) } else { p.body };
        let list = self.layout.list;
        let (top, bottom) = (r.y.max(list.y), r.bottom().min(list.bottom()));
        (bottom > top).then(|| Rect::new(r.x, top, r.w, bottom - top))
    }

    fn row_tip(&self, row: usize) -> Option<TipText> {
        if self.is_renaming() || self.search.active {
            return None;
        }
        let v = self.tab().view.as_ref()?;
        self.entry_tip(v.listing(), *v.rows().get(row)?, self.details.elided.contains(&row))
    }

    fn pane_tip(&self, pane: usize, row: usize) -> Option<TipText> {
        if self.is_renaming() || self.search.active {
            return None;
        }
        let v = self.tab().panes.get(pane)?.view.as_ref()?;
        self.entry_tip(v.listing(), *v.rows().get(row)?, self.details.pane_elided.contains(&(pane, row)))
    }

    fn entry_tip(&self, l: &crate::listing::Listing, i: u32, elided: bool) -> Option<TipText> {
        let tip = |line: String, details: Vec<String>| Some(TipText { line, command: None, keys: Vec::new(), details });
        if elided {
            return tip(self.shown_name(l, i).into_owned(), Vec::new());
        }
        let arena = bumpalo::Bump::new();
        let labelled = |title: S, col: Column| {
            let value = self.cell_text(&arena, l, i, col);
            (!value.is_empty()).then(|| format!("{}: {value}", title.t()))
        };
        let mut lines = labelled(S::DetailsColumnType, Column::Type).into_iter();
        let line = lines.next()?;
        let details = if l.entries[i as usize].is_dir() { Vec::new() } else { [labelled(S::DetailsColumnSize, Column::Size), labelled(S::DetailsColumnModified, Column::Modified)].into_iter().flatten().collect() };
        tip(line, details)
    }

    pub(super) fn tip_text(&self, h: Hit) -> Option<TipText> {
        let quick = if self.nav.sidebar.state.sidebar { S::TooltipQuickShown } else { S::TooltipQuickHidden };
        let (line, command) = match h {
            Hit::Map(spot) => return self.map_tip(spot),
            Hit::Menu => text(S::TooltipMenu, "menu.main"),
            Hit::QuickToggle => text(quick, "quick_access.toggle"),
            Hit::Caption(0) => text(S::TooltipMinimize, "window.minimize"),
            Hit::Caption(1) => text(if self.maximized { S::TooltipRestore } else { S::TooltipMaximize }, ""),
            Hit::Caption(_) => text(S::TooltipCloseWindow, "window.close"),
            Hit::Tab(i) => (super::tabbar::full_name(self.tabs.items.get(i)?), None),
            Hit::TabClose(_) => text(S::TooltipCloseTab, "tab.close"),
            Hit::NewTab => text(S::TooltipNewTab, "tab.new"),
            Hit::TabActions => text(S::TooltipTabActions, "tab.search"),
            Hit::TabScroll(right) => {
                let (line, hidden) = self.tab_arrow_text(right);
                return Some(TipText { line: line.to_owned(), command: None, keys: Vec::new(), details: hidden.into_iter().collect() });
            }
            Hit::Nav(0) => text(S::TooltipBack, "nav.back"),
            Hit::Nav(1) => text(S::TooltipForward, "nav.forward"),
            Hit::Nav(2) => text(S::TooltipUp, "nav.up"),
            Hit::Nav(_) => text(S::TooltipVisited, ""),
            Hit::ViewMode => text(view_tip(self.view_mode()), "folder.cycle_view"),
            Hit::Bookmark => text(if self.nav.sidebar.is_pinned(self.current_location()) { S::TooltipBookmarked } else { S::TooltipNotBookmarked }, "folder.bookmark"),
            Hit::PanelMenu => text(S::TooltipPanelMenu, ""),
            Hit::CrumbScroll(right) => text(if right { S::TooltipCrumbRight } else { S::TooltipCrumbLeft }, ""),
            Hit::CrumbChevron(i) if i < self.tab().crumbs.len() => text(S::TooltipCrumb, "folder.dropdown"),
            Hit::QuickClear => text(S::TooltipQuickClear, ""),
            Hit::GoButton(0) => text(S::TooltipBack, "goto.back"),
            Hit::GoButton(1) => text(S::TooltipForward, "goto.forward"),
            Hit::GoButton(_) => text(S::TooltipUp, "goto.up"),
            Hit::OpsButton => text(S::TooltipOps, "ops.show"),
            Hit::Encoding => text(S::TooltipEncoding, "archive.encoding"),
            Hit::Branch => text(S::TooltipBranch, "git.branches"),
            Hit::GitAbort => text(S::GitSequenceConfirm, "git.abort"),
            Hit::GitConflicts => text(S::GitSequenceSelect, "git.show_conflicts"),
            Hit::Bin(0) => text(S::TooltipToolBinRestore, "bin.restore"),
            Hit::Bin(1) => text(S::TooltipToolBinRestoreAll, "bin.restore_all"),
            Hit::Bin(_) => text(S::TooltipToolBinEmpty, "bin.empty"),
            Hit::Side(i) if self.nav.sidebar.items.get(i)?.offline => text(S::SidebarDriveLoginConnect, ""),
            Hit::SidePin(_) => text(S::TooltipRemoveBookmark, ""),
            Hit::Eject => text(S::TooltipEject, ""),
            Hit::GrantAccess => text(S::ErrorsFsGrantHint, ""),
            Hit::FilterClose => text(S::TooltipRevertFilter, ""),
            Hit::FilterField => text(S::TooltipFilterBox, "view.filter"),
            Hit::Bottom(b) => text(self.bottom_tip(b), self.bottom_command(b)),
            Hit::StatusText => (self.tab().status.as_ref()?.text.clone(), None),
            Hit::Header(c) => match self.layout.columns.get(c)? {
                Column::Type if self.tab().hidden_types.is_empty() => text(S::TooltipTypes, "folder.types"),
                Column::Type => text(S::TooltipTypesActive, "folder.types"),
                Column::Name if self.prefs.checkboxes => text(S::TooltipSelectAll, "select.all"),
                _ => return None,
            },
            Hit::PaletteClose => text(S::TooltipClosePalette, ""),
            Hit::PaletteKeys(_) => text(S::TooltipShortcuts, ""),
            Hit::PaletteDescribe => text(if self.prefs.command_descriptions { S::TooltipPaletteDescriptionsOn } else { S::TooltipPaletteDescriptionsOff }, ""),
            Hit::PaletteScroll(down) => text(if down { S::TooltipScrollDown } else { S::TooltipScrollUp }, ""),
            Hit::Preview(ph) => match ph {
                PaneHit::Cover => text(S::PreviewOpenCover, ""),
                PaneHit::Source => text(self.preview.source_label(), ""),
                PaneHit::Close if self.shows_cover() => text(S::ActionsNavBack, ""),
                PaneHit::Close => text(S::TooltipInspectorClose, "inspector.toggle"),
                PaneHit::At(InspectorAt::Auto) => text(S::TooltipInspectorAuto, "inspector.layout"),
                PaneHit::At(InspectorAt::Right) => text(S::TooltipInspectorRight, "inspector.layout"),
                PaneHit::At(InspectorAt::Below) => text(S::TooltipInspectorBelow, "inspector.layout"),
                PaneHit::Tool(PaneTool::Wrap) => text(S::TooltipInspectorWrap, "inspector.wrap"),
                PaneHit::Tool(PaneTool::Lines) => text(S::TooltipInspectorLines, "inspector.line_numbers"),
                PaneHit::Tool(PaneTool::Spaces) => text(S::TooltipInspectorSpaces, "inspector.whitespace"),
                PaneHit::Tool(PaneTool::Scale(Scale::Fit)) => text(S::TooltipInspectorFit, "inspector.scale"),
                PaneHit::Tool(PaneTool::Scale(Scale::Original)) => text(S::TooltipInspectorOriginal, "inspector.scale"),
                PaneHit::Tool(PaneTool::Scale(Scale::Custom)) => text(S::TooltipInspectorCustom, "inspector.scale"),
                PaneHit::Tool(PaneTool::Grid) => text(S::TooltipInspectorGrid, "inspector.grid"),
                PaneHit::JsonRow(id) => (self.json_tip(id)?, None),
                PaneHit::Subtitle => (self.preview_subtitle()?, None),
                PaneHit::HtmlLink(index) => (self.html_link_tip(index)?, None),
                PaneHit::ArchivePath(index) => (self.archive_path_tip(index)?, None),
                PaneHit::Title => text(S::TooltipInspectorTitle, ""),
                PaneHit::CardDetails => text(S::TooltipInspectorDetails, "inspector.details"),
                PaneHit::CardClose => text(S::TooltipInspectorCardClose, ""),
                PaneHit::Size if self.zoomable_canvas() => text(S::TooltipInspectorZoom, "inspector.zoom_in"),
                PaneHit::Size => text(S::TooltipInspectorSize, "inspector.zoom_in"),
                PaneHit::Filter => text(S::TooltipFilterBox, "inspector.filter"),
                _ => return None,
            },
            Hit::Settings(SHit::Context) => (format!("{} · Ctrl+Enter", S::SettingsPageLineContext.t()), None),
            Hit::Settings(SHit::Modified) => (format!("{} · Alt+M", S::SettingsPageButtonModified.t()), None),
            Hit::Settings(SHit::Nav(k)) => (self.settings_nav_tip(k)?.1, None),
            Hit::Row(row) => return self.row_tip(row),
            Hit::Pane(i, Some(row)) => return self.pane_tip(i, row),
            Hit::SearchRow(row) => return self.search_tip(row),
            Hit::FormInfo(k) => {
                let (title, details) = self.dialogs.form.as_ref()?.controls.get(k)?.info()?;
                return Some(TipText { line: title.t().to_owned(), command: None, keys: Vec::new(), details: details.t().lines().map(str::to_owned).collect() });
            }
            _ => return None,
        };
        let (command, keys) = match command.and_then(index) {
            Some(i) => {
                let keys = self.settings.keymap.shown(i);
                (Some(ACTIONS[i].title.t().to_owned()), if keys.is_empty() { vec![S::WidgetsBlank.t().to_owned()] } else { keys })
            }
            None => (None, Vec::new()),
        };
        let details = if h == Hit::Branch { self.git_branch_label().into_iter().collect() } else { Vec::new() };
        Some(TipText { line, command, keys, details })
    }

    pub(super) fn draw_tooltip<B: TextBackend>(&mut self, g: &mut Gfx<B>, t: &Theme) {
        let Some(tip) = self.tip.filter(|t| t.shown.is_some()) else { return };
        let (Some(text), Some(anchor)) = (self.tooltip(), self.tip_anchor(tip.hit)) else { return };
        let (font, small, sc) = (self.ui_font(12.5), self.ui_font(12.0), self.scale);
        let s = |v: f32| (v * sc).round();
        let (w, h) = self.size;
        let from = g.dl.instances.len();
        let mut p = Paint::new(g, t, sc);
        let m = p.g.metrics(font);
        let line_h = (m.ascent + m.descent).ceil();
        let lead = S::WidgetsCmd.t();
        let cmd = text.command.as_deref().unwrap_or_default();
        let (lead_w, cmd_w) = (p.g.measure(lead, small), p.g.measure(cmd, small));
        let caps_w = p.keycaps_w(&text.keys, small);
        let second_w = if text.command.is_some() { lead_w + s(6.0) + cmd_w + s(8.0) + caps_w } else { 0.0 };
        let cap_h = line_h + s(6.0);
        let max_w = s(MAX_W).min(w - 2.0 * s(GAP));
        let room = (max_w - 2.0 * s(PAD_X)).max(1.0);
        let mut rows = Vec::new();
        if tip.hit == Hit::StatusText || matches!(tip.hit, Hit::Preview(PaneHit::JsonRow(_) | PaneHit::HtmlLink(_) | PaneHit::Subtitle)) {
            let limit = ((h - 2.0 * s(GAP + PAD_Y)) / (line_h + s(2.0))).max(1.0) as usize;
            let mut rest = text.line.as_str();
            while !rest.is_empty() {
                let part = clipped(rest, 1024);
                if rows.len() + 1 == limit || part.len() == rest.len() && p.g.measure(part, font) <= room {
                    rows.push(part);
                    break;
                }
                let end = p.g.hit(part, font, (room - s(6.0)).max(1.0)).max(part.chars().next().map_or(0, char::len_utf8));
                rows.push(&rest[..end]);
                rest = &rest[end..];
            }
        } else {
            rows.push(text.line.as_str());
        }
        for line in &text.details {
            if tip.pinned && p.g.measure(line, font) > room {
                rows.extend(super::settings_page::wrap(p.g, line, font, room));
            } else {
                rows.push(line);
            }
        }
        let widths: Vec<f32> = rows.iter().map(|l| p.g.measure(l, font).min(max_w - 2.0 * s(PAD_X))).collect();
        let first_w = widths.iter().copied().fold(0.0, f32::max);
        let bw = (first_w.max(second_w) + 2.0 * s(PAD_X)).ceil().min(max_w);
        let block_h = line_h * rows.len() as f32 + s(2.0) * (rows.len() - 1) as f32;
        let bh = 2.0 * s(PAD_Y) + block_h + if text.command.is_some() { s(LINE_GAP) + cap_h } else { 0.0 };
        let below = anchor.bottom() + s(GAP);
        let y = if below + bh <= h - s(GAP) { below } else { (anchor.y - s(GAP) - bh).max(s(GAP)) };
        let x = (anchor.x + anchor.w / 2.0 - bw / 2.0).round().min(w - bw - s(GAP)).max(s(GAP));
        let r = Rect::new(x, y.round(), bw, bh);
        p.g.dl.round_rect(r, t.popup, s(RADIUS));
        p.g.dl.outline(r, t.popup_border, s(RADIUS), 1.0);
        let top = r.y + s(PAD_Y);
        for (n, (row, w)) in rows.iter().zip(&widths).enumerate() {
            let x = if rows.len() == 1 { (r.x + (bw - w) / 2.0).round() } else { r.x + s(PAD_X) };
            let color = if n == 0 { t.text } else { t.text_dim };
            p.g.text(x, (top + n as f32 * (line_h + s(2.0)) + m.ascent).round(), row, font, color, max_w - 2.0 * s(PAD_X));
        }
        if text.command.is_some() {
            let cy = top + block_h + s(LINE_GAP) + cap_h / 2.0;
            let ms = p.g.metrics(small);
            let base = (cy + (ms.ascent - ms.descent) / 2.0).round();
            let mut cx = (r.x + (bw - second_w) / 2.0).round();
            cx += p.g.text(cx, base, lead, small, t.text_dim.alpha(0xA0), f32::INFINITY) + s(6.0);
            cx += p.g.text(cx, base, cmd, small, t.text_dim, f32::INFINITY) + s(8.0);
            p.keycaps(cx, cy, &text.keys, small);
        }
        let since = tip.shown.unwrap_or(tip.at);
        let center = (r.x + r.w / 2.0, if r.y > anchor.y { r.y } else { r.bottom() });
        self.keep_ghost(g, super::widgets::Ghost::Tooltip, from, center);
        self.pop(g, from, since, center);
    }
}

#[cfg(test)]
#[path = "../../test/ui/tooltip.rs"]
mod tests;
