use super::context::{MenuKind, PATH_SEP};
use super::menu_keys::{action_key, join, label_of, EDIT_TAGS, NAMED};
use super::settings_page::SHit;
use super::widgets::{faded, Paint};
use super::{centered, App, Hit};
use crate::render::Rect;
use crate::text::{FontStyle, Gfx, TextBackend};
use crate::theme::Theme;

pub const MAX_SEEN: usize = 200;
pub const KINDS: [MenuKind; 3] = [MenuKind::File, MenuKind::Folder, MenuKind::Background];
const PAD: f32 = 16.0;
const GRIP_W: f32 = 18.0;
const INDENT: f32 = 22.0;
const BOX: f32 = 24.0;
const G_GRIP: &str = "\u{E700}";
const G_CLOSED: &str = "\u{E76C}";
const G_OPENED: &str = "\u{E70D}";
const G_PIN: &str = "\u{E718}";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuPrefs {
    pub kind: usize,
    pub hidden: [Vec<String>; 3],
    pub order: [Vec<String>; 3],
    pub seen: [Vec<String>; 3],
    pub unfolded: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct MenuRow {
    pub path: String,
    pub label: String,
    pub depth: usize,
    pub submenu: bool,
    pub open: bool,
    pub hidden: bool,
    pub pinned: bool,
    pub disabled: bool,
}

impl MenuRow {
    pub fn label(&self) -> &str {
        &self.label
    }
}

fn parent(path: &str) -> Option<&str> {
    path.rsplit_once(PATH_SEP).map(|(p, _)| p)
}

pub fn remember(seen: &mut Vec<String>, latest: Vec<String>) {
    let old = std::mem::replace(seen, latest.clone());
    let mut after: Option<String> = None;
    for p in old {
        if latest.contains(&p) {
            after = Some(p);
            continue;
        }
        if parent(&p).is_some_and(|up| latest.iter().any(|l| l == up)) {
            continue;
        }
        let at = after.as_ref().and_then(|a| seen.iter().position(|s| s == a)).map_or(seen.len(), |k| k + 1);
        seen.insert(at, p.clone());
        after = Some(p);
    }
    seen.truncate(MAX_SEEN);
}

pub(super) fn check_rect(r: Rect, depth: usize, s: impl Fn(f32) -> f32) -> Rect {
    let x = r.x + s(PAD) + s(GRIP_W) + depth as f32 * s(INDENT);
    Rect::new(x, r.y + ((r.h - s(BOX)) / 2.0).round(), s(BOX), s(BOX))
}

pub(super) fn fold_rect(r: Rect, depth: usize, s: impl Fn(f32) -> f32) -> Rect {
    let c = check_rect(r, depth, &s);
    Rect::new(c.right(), c.y, s(BOX), c.h)
}

pub(super) fn star_rect(r: Rect, s: impl Fn(f32) -> f32) -> Rect {
    Rect::new(r.right() - s(PAD) - s(28.0), r.y + ((r.h - s(BOX)) / 2.0).round(), s(28.0), s(BOX))
}

pub(super) fn row_hit(row: &MenuRow, r: Rect, k: usize, (x, y): (f32, f32), s: impl Fn(f32) -> f32) -> SHit {
    if row.disabled {
        SHit::Panel
    } else if check_rect(r, row.depth, &s).contains(x, y) {
        SHit::Check(k)
    } else if row.submenu && fold_rect(r, row.depth, &s).contains(x, y) {
        SHit::Fold(k)
    } else if !row.submenu && star_rect(r, &s).contains(x, y) {
        SHit::Star(k)
    } else {
        SHit::Line(k)
    }
}

impl App {
    fn builtin_menu_keys(&self, kind: usize) -> Vec<String> {
        const OPENING: [&str; 5] = ["item.open", "item.open_tab", "item.open_window", "panel.open_right", "panel.open_bottom"];
        const COMMON: [&str; 7] = ["file.cut", "file.copy", "file.shortcut", "file.rename", "file.batch_rename", "item.trash", "file.new_folder_with_selection"];
        const TAGS: [&str; 2] = ["tags.new", "tags.remove"];
        const LAST: [&str; 2] = ["item.copy_path", "item.properties"];
        const LISTS: (&str, &[&str]) = ("menu.copy_list", &["item.copy_names", "item.copy_relative_paths", "item.copy_paths_line", "item.copy_table"]);
        let groups: &[(&str, &[&str])] = match kind {
            2 => &[("", &["nav.refresh", "file.paste", "app.terminal", "folder.file_manager", "folder.bookmark"]), ("file.new_item", &["file.new_folder", "file.new_shortcut"]), ("", &LAST)],
            1 => &[("menu.open_in", &OPENING), ("", &COMMON), ("", &["file.paste_into", "item.pin", "app.terminal", "file.folder_icon", "file.folder_icon_reset", "file.flatten"]), ("menu.compress", &["archive.compress"]), ("tags.edit", &TAGS), LISTS, ("", &LAST)],
            _ => &[
                ("", &["item.open"]),
                ("", &COMMON),
                ("", &["file.hashes", "file.run_in_terminal"]),
                ("menu.extract", &["archive.extract", "archive.extract_here", "archive.smart", "archive.open"]),
                ("menu.compress", &["archive.compress"]),
                ("tags.edit", &TAGS),
                LISTS,
                ("", &LAST),
            ],
        };
        let mut keys = Vec::new();
        for (parent, ids) in groups {
            let parent = if parent.is_empty() { String::new() } else { action_key(parent) };
            let offered: Vec<String> = ids.iter().filter(|id| self.supports(id) || id.starts_with("tags.")).map(|id| join(&parent, &action_key(id))).collect();
            if !offered.is_empty() && !parent.is_empty() {
                keys.push(parent);
            }
            keys.extend(offered);
        }
        keys
    }

    fn menu_label(&self, path: &str) -> Option<String> {
        if path.rsplit(PATH_SEP).next() == Some("@item.copy_path") {
            return Some(self.as_path_label().to_owned());
        }
        label_of(path).map(str::to_owned)
    }

    fn menu_index(&self) -> usize {
        self.settings.opts.menu.kind.min(KINDS.len() - 1)
    }

    pub(super) fn menu_rows(&self) -> Vec<MenuRow> {
        let k = self.menu_index();
        let m = &self.settings.opts.menu;
        let builtins = self.builtin_menu_keys(k);
        let mut all: Vec<&str> = Vec::new();
        let mut known = std::collections::HashSet::new();
        let saved = self.settings.opts.pins[k].iter().chain(&m.hidden[k]).filter(|p| !p.starts_with(NAMED));
        for p in m.seen[k].iter().chain(&builtins).chain(saved) {
            if known.insert(p.as_str()) {
                all.push(p);
            }
        }
        let mut tops = Vec::new();
        let mut anchor = -1;
        for p in all.iter().copied().filter(|p| parent(p).is_none_or(|up| !known.contains(up))) {
            if let Some(at) = m.order[k].iter().position(|o| o == p) {
                anchor = at as isize;
            }
            tops.push((anchor, p));
        }
        tops.sort_by_key(|&(anchor, _)| anchor);
        let mut out = Vec::new();
        for (_, p) in tops {
            self.menu_row(p, 0, &all, &mut out);
        }
        out
    }

    fn menu_row(&self, path: &str, depth: usize, all: &[&str], out: &mut Vec<MenuRow>) {
        let Some(label) = self.menu_label(path) else { return };
        let k = self.menu_index();
        let m = &self.settings.opts.menu;
        let children: Vec<&str> = all.iter().copied().filter(|c| parent(c) == Some(path)).collect();
        let disabled = self.tag_menu_disabled(path);
        let open = !disabled && !children.is_empty() && m.unfolded.iter().any(|u| u == path);
        let hidden = disabled || m.hidden[k].iter().any(|h| h == path);
        let pinned = !disabled && self.settings.opts.pins[k].iter().any(|p| p == path);
        out.push(MenuRow { path: path.to_owned(), label, depth, submenu: !children.is_empty(), open, hidden, pinned, disabled });
        if open {
            for c in children {
                self.menu_row(c, depth + 1, all, out);
            }
        }
    }

    pub(super) fn menu_line_text(row: &MenuRow) -> String {
        let fold = match (row.submenu, row.open) {
            (false, _) => "",
            (true, false) => " >",
            (true, true) => " v",
        };
        format!("menu {}[{}] {}{fold}{}", "  ".repeat(row.depth), if row.hidden { ' ' } else { 'x' }, row.label(), if row.pinned { " *" } else { "" })
    }

    fn tag_menu_disabled(&self, path: &str) -> bool {
        !self.tags_enabled() && path.split(PATH_SEP).next() == Some(EDIT_TAGS)
    }

    pub(super) fn toggle_menu_item(&mut self, path: &str) {
        if self.tag_menu_disabled(path) {
            return;
        }
        let k = self.menu_index();
        let hidden = &mut self.settings.opts.menu.hidden[k];
        match hidden.iter().position(|h| h == path) {
            Some(at) => {
                hidden.remove(at);
            }
            None => hidden.push(path.to_owned()),
        }
        self.layout();
        self.dirty = true;
    }

    pub(super) fn pin_menu_item(&mut self, path: &str) {
        if self.tag_menu_disabled(path) {
            return;
        }
        let k = self.menu_index();
        let pinned = self.settings.opts.pins[k].iter().any(|p| p == path);
        self.set_pin(KINDS[k], path.to_owned(), !pinned);
        self.layout();
    }

    pub(super) fn fold_menu_item(&mut self, path: &str, open: Option<bool>) {
        if self.tag_menu_disabled(path) {
            return;
        }
        let unfolded = &mut self.settings.opts.menu.unfolded;
        let was = unfolded.iter().any(|u| u == path);
        let now = open.unwrap_or(!was);
        unfolded.retain(|u| u != path);
        if now {
            unfolded.push(path.to_owned());
        }
        self.layout();
        self.dirty = true;
    }

    fn menu_tops(&self) -> Vec<String> {
        self.menu_rows().into_iter().filter(|r| r.depth == 0).map(|r| r.path).collect()
    }

    pub(super) fn move_menu_item(&mut self, path: &str, to: usize) {
        if self.tag_menu_disabled(path) {
            return;
        }
        let mut tops = self.menu_tops();
        let Some(from) = tops.iter().position(|p| p == path) else { return };
        let to = to.min(tops.len() - 1);
        if to == from {
            return;
        }
        let p = tops.remove(from);
        tops.insert(to, p);
        let k = self.menu_index();
        self.settings.opts.menu.order[k] = tops;
        self.layout();
        self.dirty = true;
    }

    pub(super) fn shift_menu_item(&mut self, path: &str, down: bool) {
        let Some(at) = self.menu_tops().iter().position(|p| p == path) else { return };
        match (down, at) {
            (false, 0) => {}
            (false, at) => self.move_menu_item(path, at - 1),
            (true, at) => self.move_menu_item(path, at + 1),
        }
    }

    pub(super) fn reset_menu(&mut self) {
        let k = self.menu_index();
        self.settings.opts.menu.hidden[k].clear();
        self.settings.opts.menu.order[k].clear();
        self.layout();
        self.dirty = true;
    }

    pub(super) fn remember_menu(&mut self, kind: MenuKind, latest: Vec<String>) {
        if let Some(k) = kind.pins() {
            remember(&mut self.settings.opts.menu.seen[k], latest);
        }
    }

    pub(super) fn draw_menu_row<B: TextBackend>(&self, g: &mut Gfx<B>, t: &Theme, r: Rect, k: usize, row: &MenuRow, (font, icons): (FontStyle, FontStyle)) {
        let sc = self.scale;
        let s = |v: f32| (v * sc).round();
        if !row.disabled && row.depth == 0 {
            centered(g, Rect::new(r.x + s(PAD) - s(4.0), r.y, s(GRIP_W), r.h), G_GRIP, icons, t.text_dim.alpha(0x90));
        }
        let c = check_rect(r, row.depth, s);
        let lit = self.lit(Hit::Settings(SHit::Check(k)));
        if lit > 0.0 {
            g.dl.round_rect(c, faded(t.button_hover, lit), s(4.0));
        }
        let inner = Rect::new(c.x + (c.w - s(16.0)) / 2.0, c.y + (c.h - s(16.0)) / 2.0, s(16.0), s(16.0)).snap();
        Paint::new(g, t, sc).checkbox(inner, !row.hidden);
        let f = fold_rect(r, row.depth, s);
        if row.submenu {
            let lit = self.lit(Hit::Settings(SHit::Fold(k)));
            if lit > 0.0 {
                g.dl.round_rect(f, faded(t.button_hover, lit), s(4.0));
            }
            centered(g, f, if row.open { G_OPENED } else { G_CLOSED }, icons, t.text_dim);
        }
        let star = star_rect(r, s);
        let tx = f.right() + s(4.0);
        let ink = if row.hidden { t.text_dim.alpha(0xA0) } else { t.text };
        let y = super::widgets::baseline(g, r, font);
        g.text(tx, y, row.label(), font, ink, (star.x - s(8.0) - tx).max(0.0));
        if row.disabled {
            g.dl.rect(r, t.bg.alpha(0xA0));
        } else if !row.submenu {
            let lit = self.lit(Hit::Settings(SHit::Star(k)));
            if lit > 0.0 {
                g.dl.round_rect(star, faded(t.button_hover, lit), s(4.0));
            }
            centered(g, star, G_PIN, icons, if row.pinned { t.accent } else { t.text_dim.alpha(0x70) });
        }
    }
}

#[cfg(test)]
#[path = "../../test/ui/menu_editor.rs"]
mod tests;
