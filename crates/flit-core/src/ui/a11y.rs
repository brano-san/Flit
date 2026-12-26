use super::actions::ACTIONS;
use super::bottom::BottomHit;
use super::describe::description;
use super::{space_map, App, Column, Focus, Hit, LayoutMode};
use super::focus::ORDER;
use crate::a11y::{Role, Tree};
use crate::hash;
use crate::i18n::S;
use crate::listing::Listing;
use crate::provider::TabId;
use crate::render::Rect;
use crate::view::Line;
use bumpalo::Bump;
use std::time::Instant;

const TABS: u64 = 2;
const NAV: u64 = 3;
const ADDRESS: u64 = 4;
const SIDEBAR: u64 = 6;
const FILES: u64 = 7;
const HEADER: u64 = 8;
const PREVIEW: u64 = 9;
const DIALOG: u64 = 10;
const RENAME_EDIT: u64 = 17;
pub(super) const LEAF: u64 = 1 << 63;

fn row_id(tab: TabId, l: &Listing, i: u32) -> u64 {
    hash::hash(&("row", tab, l.scope(i), l.name(i))) | LEAF
}

const NAV_IDS: [&str; 7] = ["nav.back", "nav.forward", "nav.up", "", "folder.cycle_view", "folder.bookmark", ""];

pub(super) fn leaf(h: Hit) -> u64 {
    hash::hash(&format!("{h:?}")) | LEAF
}

fn action_title(id: &str) -> &'static str {
    ACTIONS.iter().find(|a| a.id == id).map_or("", |a| a.title.t())
}

pub(super) fn union(rects: impl IntoIterator<Item = Rect>) -> Rect {
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for r in rects.into_iter().filter(|r| r.w > 0.0) {
        (x0, y0, x1, y1) = (x0.min(r.x), y0.min(r.y), x1.max(r.right()), y1.max(r.bottom()));
    }
    if x0 > x1 {
        Rect::default()
    } else {
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }
}

pub(super) fn put(t: &mut Tree, targets: &mut Vec<(u64, Hit)>, parent: usize, hit: Hit, role: Role, name: &str, r: Rect) -> usize {
    let id = leaf(hit);
    targets.push((id, hit));
    t.add(parent, id, role, name, r)
}

impl App {
    pub fn accessibility(&mut self) -> Tree {
        let mut targets: Vec<(u64, Hit)> = Vec::new();
        let mut focus: Option<usize> = None;
        let (w, h) = self.size;
        let mut t = Tree::new(self.tab().title(), Rect::new(0.0, 0.0, w, h));
        if let Some(confirm) = &self.dialogs.confirm {
            confirm.accessibility(&mut t, self.active);
            self.a11y_targets.clear();
            return t;
        }
        let l = self.layout.clone();
        let kb = matches!(self.focus, Focus::TabBar | Focus::Nav).then_some(self.kb);

        let tabs = t.add(0, TABS, Role::TabList, S::A11yRegionTabs.t(), l.title);
        for (i, &(r, _)) in l.tabs.iter().enumerate() {
            let k = put(&mut t, &mut targets, tabs, Hit::Tab(i), Role::Tab, &self.tabs.items[i].title(), r);
            t.nodes[k].selected = i == self.tabs.cur;
            t.nodes[k].help = self.tabs.items[i].location().display().into_owned();
            if self.focus == Focus::TabBar && kb == Some(i) {
                focus = Some(k);
            }
        }
        let k = put(&mut t, &mut targets, tabs, Hit::NewTab, Role::Button, S::A11yButtonNewTab.t(), l.new_tab);
        t.nodes[k].help = description("tab.new").into();
        if self.focus == Focus::TabBar && kb == Some(l.tabs.len()) {
            focus = Some(k);
        }
        for (k, name) in [S::A11yButtonTabsLeft, S::A11yButtonTabsRight].into_iter().enumerate().filter(|&(k, _)| l.tab_arrows[k].w > 0.0) {
            let node = put(&mut t, &mut targets, tabs, Hit::TabScroll(k == 1), Role::Button, name.t(), l.tab_arrows[k]);
            let hidden = self.tab_arrow_text(k == 1).1;
            t.nodes[node].enabled = hidden.is_some();
            t.nodes[node].help = hidden.unwrap_or_default();
        }
        if l.actions.w > 0.0 {
            put(&mut t, &mut targets, tabs, Hit::TabActions, Role::Button, S::A11yButtonTabActions.t(), l.actions);
        }
        let max = if self.maximized { S::A11yButtonRestore } else { S::A11yButtonMaximize };
        for (i, name) in [S::A11yButtonMinimize, max, S::A11yButtonClose].into_iter().enumerate() {
            if self.tabs.panels.caption[i].w <= 0.0 {
                continue;
            }
            put(&mut t, &mut targets, tabs, Hit::Caption(i), Role::Button, name.t(), self.tabs.panels.caption[i]);
        }
        put(&mut t, &mut targets, tabs, Hit::Menu, Role::Button, S::A11yButtonMainMenu.t(), self.tabs.panels.menu);
        put(&mut t, &mut targets, tabs, Hit::QuickToggle, Role::Button, S::A11yButtonQuickAccess.t(), self.tabs.panels.quick);

        if l.ops_button.w > 0.0 {
            let (r, label) = self.job_notice().unwrap_or((l.ops_button, S::UiJobOperations.t()));
            put(&mut t, &mut targets, tabs, Hit::OpsButton, Role::Button, label, r);
        }
        let nav = t.add(0, NAV, Role::ToolBar, S::A11yRegionNavigation.t(), union(l.nav.iter().copied().chain([l.view, l.bookmark, l.more])));
        let tab = self.tab();
        let enabled = [tab.history.can_back(), tab.history.can_forward(), tab.location().parent().is_some(), true, true, true, true];
        let hits = [Hit::Nav(0), Hit::Nav(1), Hit::Nav(2), Hit::Nav(3), Hit::ViewMode, Hit::Bookmark, Hit::PanelMenu];
        let rects = [l.nav[0], l.nav[1], l.nav[2], l.nav[3], l.view, l.bookmark, l.more];
        for i in 0..hits.len() {
            let (name, help) = match NAV_IDS[i] {
                "" => (if i == 3 { S::TooltipVisited.t() } else { S::TooltipPanelMenu.t() }, String::new()),
                id => (action_title(id), description(id).into()),
            };
            let k = put(&mut t, &mut targets, nav, hits[i], Role::Button, name, rects[i]);
            t.nodes[k].help = help;
            t.nodes[k].enabled = enabled[i];
            if self.focus == Focus::Nav && kb == Some(i) {
                focus = Some(k);
            }
        }

        if l.address.w > 0.0 && !self.search.active {
            let loc = self.tab().location().display().into_owned();
            let a = t.add(0, ADDRESS, Role::ToolBar, S::A11yRegionAddress.t(), l.address);
            t.nodes[a].value = loc;
            t.nodes[a].help = description("nav.address").into();
            let tab = self.tab();
            for (i, r) in l.crumbs.iter().enumerate().filter(|(_, r)| r.w > 0.0) {
                if let Some((label, target)) = tab.crumb(i) {
                    let k = put(&mut t, &mut targets, a, Hit::Crumb(i), Role::Button, label, *r);
                    if let Some(&c) = l.crumb_chevrons.get(i).filter(|c| c.w > 0.0) {
                        let k = put(&mut t, &mut targets, a, Hit::CrumbChevron(i), Role::Button, &format!("{label} ›"), c);
                        t.nodes[k].help = S::TooltipCrumb.t().into();
                    }
                    t.nodes[k].help = match i < tab.crumbs.len() {
                        true => target.display().into_owned(),
                        false => format!("{}: {}", S::AddressVisitedDeeper.t(), target.display()),
                    };
                }
            }
        }

        let sb = &self.nav.sidebar;
        if sb.rect.w > 0.0 {
            let side = t.add(0, SIDEBAR, Role::Tree, S::A11yRegionSidebar.t(), sb.rect);
            let here = self.tab().location().clone();
            for (r, section) in &sb.headers {
                let k = put(&mut t, &mut targets, side, Hit::SideHeader(*section), Role::TreeItem, section.title(), *r);
                if self.focus == Focus::Sidebar && sb.head == Some(*section) {
                    focus = Some(k);
                }
            }
            for (i, (it, &r)) in sb.items.iter().zip(&sb.rects).enumerate() {
                let k = put(&mut t, &mut targets, side, Hit::Side(i), Role::TreeItem, &it.label, r);
                t.nodes[k].selected = it.loc == here;
                t.nodes[k].help = it.loc.display().into_owned();
                if self.focus == Focus::Sidebar && sb.head.is_none() && sb.cursor == i {
                    focus = Some(k);
                }
            }
        }

        if self.search.active {
            focus = Some(self.search_accessibility(&mut t, &mut targets));
        } else if self.on_home() {
            let node = self.home_accessibility(&mut t, &mut targets);
            if self.focus == Focus::List {
                focus = Some(node);
            }
        } else if self.on_map() {
            let node = self.map_accessibility(&mut t, &mut targets);
            if self.focus == Focus::List {
                focus = Some(node);
            }
        } else if l.list.w > 0.0 {
            let details = l.mode == LayoutMode::Details;
            let files = t.add(0, FILES, if details { Role::DataGrid } else { Role::List }, S::A11yRegionFiles.t(), union([l.header, l.list]));
            t.nodes[files].multiple = true;
            if self.focus == Focus::List {
                focus = Some(files);
            }
            if details && l.header.h > 0.0 {
                let head = t.add(files, HEADER, Role::Header, S::A11yRegionColumns.t(), l.header);
                for (c, col) in l.columns.iter().enumerate() {
                    put(&mut t, &mut targets, head, Hit::Header(c), Role::HeaderItem, col.title(), l.cols[c]);
                }
            }
            let tab = &self.tabs.items[self.tabs.cur];
            if let Some(v) = &tab.view {
                let arena = Bump::new();
                let f = self.flow();
                let listing = v.listing();
                for line in self.visible_lines(&f) {
                    let Some(Line::Row(row)) = v.line(line) else { continue };
                    let i = v.rows()[row];
                    let body = self.item_parts(self.line_rect(&f, line)).body;
                    let id = row_id(tab.id, listing, i);
                    targets.push((id, Hit::Row(row)));
                    let k = t.add(files, id, if details { Role::DataItem } else { Role::ListItem }, self.shown_name(listing, i), body);
                    t.nodes[k].selected = v.is_selected(i);
                    if self.focus == Focus::List && v.focus == Some(i) {
                        focus = Some(k);
                    }
                    let cols: Vec<(Column, Rect)> = if details { l.columns.iter().copied().zip(l.cols.iter().copied()).skip(1).collect() } else { Vec::new() };
                    let mut values = Vec::new();
                    for (col, r) in cols {
                        let text = self.cell_text(&arena, listing, i, col);
                        let c = t.add(k, id ^ hash::hash(col.title()), Role::Text, text, Rect::new(r.x, body.y, r.w, body.h));
                        t.nodes[c].help = col.title().into();
                        values.push(format!("{}: {text}", col.title()));
                    }
                    t.nodes[k].value = values.join("; ");
                }
            }
        }

        let field = self.nav.filter.field;
        if field.w > 0.0 && !self.search.active {
            let k = put(&mut t, &mut targets, 0, Hit::FilterField, Role::Edit, S::ActionsViewFilter.t(), field);
            t.nodes[k].value = self.tab().filter.as_ref().map(|f| f.text().to_owned()).unwrap_or_default();
            t.nodes[k].help = description("view.filter").into();
            if self.focus == Focus::Filter {
                focus = Some(k);
            }
        }

        if let Some((text, rect)) = self.rename_text().zip(self.rename_ime_area()).filter(|(_, r)| !self.search.active && r.w > 0.0 && r.h > 0.0) {
            let k = t.add(0, RENAME_EDIT, Role::Edit, S::ActionsFileRename.t(), rect);
            t.nodes[k].value = text.to_owned();
            focus = Some(k);
        }

        let pane = self.preview_area();
        if pane.w > 0.0 {
            let k = t.add(0, PREVIEW, Role::Pane, S::A11yRegionPreview.t(), pane);
            self.summary_accessibility(&mut t, k);
            let source = super::preview_pane::PaneHit::Source;
            if let Some(r) = self.preview_rect(source) {
                put(&mut t, &mut targets, k, Hit::Preview(source), Role::Button, self.preview.source_label().t(), r);
            }
            let details = super::preview_pane::PaneHit::Title;
            if let Some(r) = self.preview_rect(details) {
                put(&mut t, &mut targets, k, Hit::Preview(details), Role::Button, S::TooltipInspectorTitle.t(), r);
            }
            self.facts_accessibility(&mut t, &mut targets, k);
            let selected = self.json_accessibility(&mut t, &mut targets, k);
            if self.focus == Focus::Preview {
                focus = Some(selected.unwrap_or(k));
            }
        }

        if let Some(k) = self.settings_a11y(&mut t, &mut targets) {
            focus = Some(k);
        }

        if let Some(k) = self.palette_accessibility(&mut t, &mut targets) {
            focus = Some(k);
        }

        focus = self.jobs_accessibility(&mut t, &mut targets).or(focus);

        if let Some((title, lines)) = self.dialog_text() {
            let (rect, buttons) = self.dialog_rects();
            let buttons = buttons.to_vec();
            let d = t.add(0, DIALOG, Role::Dialog, title, rect);
            t.nodes[d].help = lines.join(" ");
            focus = Some(d);
            for (k, (label, r)) in self.dialog_buttons().into_iter().zip(buttons).enumerate() {
                let b = put(&mut t, &mut targets, d, Hit::DialogButton(k), Role::Button, label, r);
                if k == self.dialogs.sel {
                    focus = Some(b);
                }
            }
            if let Some((label, r)) = self.dialog_check() {
                let k = put(&mut t, &mut targets, d, Hit::DialogCheck, Role::CheckBox, label, r);
                t.nodes[k].selected = self.dialogs.all;
                if self.dialog_check_focused() {
                    focus = Some(k);
                }
            }
        }

        if let Some(message) = &self.tab().status {
            let id = hash::hash(&("status", self.tab().id, message.issued)) | LEAF;
            t.add(0, id, if message.error { Role::Alert } else { Role::Status }, &message.text, l.bar_pieces[1]);
        }

        if let Some(notice) = self.list_notice().filter(|_| !self.search.active && !self.tab().paged()) {
            let tab = self.tab();
            t.add(0, hash::hash(&("notice", tab.id, tab.gen)) | LEAF, Role::Status, notice.t(), l.list);
        }

        for &(b, r) in l.bar.iter().filter(|(b, _)| self.bottom_live(*b)) {
            let (id, tip, on) = (self.bottom_command(b), self.bottom_tip(b).t(), self.bottom_on(b));
            let role = match b {
                _ if on.is_some() => Role::CheckBox,
                BottomHit::Elapsed | BottomHit::LiveOff if id.is_empty() => Role::Text,
                _ => Role::Button,
            };
            let k = put(&mut t, &mut targets, 0, Hit::Bottom(b), role, if id.is_empty() { tip } else { action_title(id) }, r);
            t.nodes[k].help = tip.into();
            t.nodes[k].selected = on == Some(true);
        }

        if let Some(labels) = self.git_bar_labels() {
            for (i, (label, r)) in labels.into_iter().zip(l.git_bar).enumerate() {
                if i >= 2 {
                    put(&mut t, &mut targets, 0, if i == 2 { Hit::GitAbort } else { Hit::GitConflicts }, Role::Button, &label, r);
                } else {
                    t.add(0, hash::hash(&format!("git_sequence_{i}")) | LEAF, Role::Text, &label, r);
                }
            }
        }

        if let Some(r) = self.network_settings_rect() {
            let k = put(&mut t, &mut targets, 0, Hit::NetworkSettings, Role::Button, S::UiButtonOpenNetworkSettings.t(), r);
            t.nodes[k].help = S::UiEmptyNetworkDiscoveryDisabled.t().into();
        }

        if let Some(r) = self.listing_refresh_rect() {
            put(&mut t, &mut targets, 0, Hit::ListingRefresh, Role::Button, S::MenuRefresh.t(), r);
        }

        if let Some(k) = self.form_a11y(&mut t, &mut targets) {
            focus = Some(k);
        }

        self.picker_accessibility(&mut t, &mut focus);
        focus = self.menu_a11y(&mut t, &mut targets).or(focus);
        t.focus = if self.active { focus } else { None };
        self.a11y_targets = targets;
        t
    }

    fn a11y_hit(&self, id: u64) -> Option<Hit> {
        let hit = self.a11y_targets.iter().find(|(k, _)| *k == id).map(|&(_, h)| h)?;
        if self.dialogs.confirm.is_some() {
            return None;
        }
        let allowed = if self.own_menu.is_some() {
            matches!(hit, Hit::MenuEntry(key) if self.menu_offers(key, id))
        } else if self.dialogs.form.is_some() {
            matches!(hit, Hit::Form(_) | Hit::FormFlag(..) | Hit::FormInfo(_) | Hit::FormTile(..))
        } else if !self.dialogs.asks.is_empty() {
            matches!(hit, Hit::DialogButton(_) | Hit::DialogCheck)
        } else if self.nav.palette.is_some() {
            matches!(hit, Hit::PaletteRow(_) | Hit::PaletteClose | Hit::PaletteDescribe)
        } else if self.settings_open() {
            matches!(hit, Hit::Settings(_))
        } else {
            match hit {
                Hit::Row(row) => {
                    let t = self.tab();
                    !self.search.active && t.view.as_ref().is_some_and(|v| v.rows().get(row).is_some_and(|&i| row_id(t.id, v.listing(), i) == id))
                }
                Hit::Header(_) => !self.search.active,
                Hit::SearchRow(row) => self.accessible_search_id(row) == Some(id),
                Hit::SearchField => self.search.active,
                Hit::HomeItem(i) => !self.search.active && self.on_home() && self.home_a11y_id(i) == Some(id),
                Hit::Map(_) => !self.search.active && self.on_map(),
                Hit::OpsRow(_) | Hit::OpsPause(_) | Hit::OpsCancel(_) => self.job_a11y_id(hit) == Some(id),
                Hit::DialogButton(_) | Hit::DialogCheck | Hit::Form(_) | Hit::FormFlag(..) | Hit::FormInfo(_) | Hit::FormTile(..) => false,
                _ => true,
            }
        };
        if !allowed {
            return None;
        }
        if let Hit::PaletteRow(row) = hit {
            return self.palette_has_accessible_command(row, id).then_some(hit);
        }
        Some(hit)
    }

    pub(super) fn a11y_invoke(&mut self, id: u64, now: Instant) {
        match self.a11y_hit(id) {
            Some(Hit::SearchRow(row)) => {
                self.focus_search_result(Some(row));
                self.open_search_row(now);
            }
            Some(Hit::SearchField) => self.focus_search_result(None),
            Some(Hit::FilterField) => self.open_focused_filter(),
            Some(Hit::Preview(hit)) => self.preview_click(hit),
            Some(Hit::OpsButton) => self.toggle_jobs(),
            Some(Hit::OpsRow(row)) => self.point_job(row),
            Some(Hit::HomeItem(i)) => self.open_home_item(i, false, now),
            Some(Hit::Map(spot)) => self.map_invoke(spot, true, now),
            Some(Hit::MenuEntry(k)) => self.menu_a11y_entry(k, true, now),
            Some(Hit::Form(k)) => self.form_a11y_invoke(k),
            Some(Hit::FormFlag(k, j)) => self.form_a11y_flag(k, j, true),
            Some(Hit::FormInfo(k)) => self.toggle_form_info(k, now),
            Some(Hit::FormTile(k, i)) => self.form_tile(k, i, true),
            Some(h) => self.activate(h, now),
            None => {}
        }
    }

    pub(super) fn a11y_focus(&mut self, id: u64) {
        let Some(h) = self.a11y_hit(id) else { return };
        self.dirty = true;
        match h {
            Hit::Preview(super::preview_pane::PaneHit::JsonAction(gen, id)) => self.json_action(gen, id, false),
            Hit::MenuEntry(k) => self.menu_a11y_entry(k, false, self.clock()),
            Hit::Settings(sh) => self.settings_a11y_focus(sh),
            Hit::Form(k) => self.form_a11y_focus(k),
            Hit::FormFlag(k, j) => self.form_a11y_flag(k, j, false),
            Hit::FormInfo(k) => self.form_a11y_focus(k),
            Hit::FormTile(k, i) => self.form_tile(k, i, false),
            Hit::DialogButton(k) => self.dialogs.sel = k,
            Hit::DialogCheck => self.focus_dialog_check(),
            Hit::OpsRow(row) => self.point_job(row),
            Hit::HomeItem(i) => self.point_home(i),
            Hit::Map(space_map::Spot::Tile(_) | space_map::Spot::Row(_) | space_map::Spot::File(_)) => self.a11y_select(id, self.clock()),
            Hit::Map(_) => self.focus = Focus::List,
            Hit::FilterField => self.open_focused_filter(),
            Hit::SearchRow(row) => self.focus_search_result(Some(row)),
            Hit::SearchField => self.focus_search_result(None),
            Hit::PaletteRow(row) => {
                if let Some(p) = &mut self.nav.palette {
                    p.select_row(row);
                }
                self.layout();
            }
            Hit::Row(row) => {
                self.focus = Focus::List;
                if let Some(v) = &mut self.tabs.items[self.tabs.cur].view {
                    v.focus = v.rows().get(row).copied();
                }
            }
            _ => {
                let Some((region, n)) = ORDER.into_iter().find_map(|r| self.focus_targets(r).iter().position(|&(k, _)| k == h).map(|n| (r, n))) else { return };
                if region == Focus::Address {
                    return self.enter_focus(region);
                }
                self.focus = region;
                self.kb = n;
                if region == Focus::Sidebar {
                    self.nav.sidebar.point(n);
                }
            }
        }
    }

    pub(super) fn a11y_select(&mut self, id: u64, now: Instant) {
        match self.a11y_hit(id) {
            Some(Hit::Row(row)) => {
                self.focus = Focus::List;
                self.tabs.items[self.tabs.cur].focus_row(row, crate::input::Mods::default());
                self.dirty = true;
            }
            Some(Hit::HomeItem(_) | Hit::FilterField | Hit::SearchRow(_) | Hit::SearchField | Hit::PaletteRow(_) | Hit::Preview(super::preview_pane::PaneHit::JsonAction(..))) => self.a11y_focus(id),
            Some(Hit::FormTile(k, i)) => self.form_tile(k, i, false),
            Some(Hit::Map(spot)) => self.map_invoke(spot, false, now),
            Some(_) => self.a11y_invoke(id, now),
            None => {}
        }
    }
}

#[cfg(test)]
#[path = "../../test/ui/a11y.rs"]
mod tests;
