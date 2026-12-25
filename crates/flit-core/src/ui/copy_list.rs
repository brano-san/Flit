use super::actions::smart_quote;
use super::{App, Effect};
use crate::i18n::S;
use crate::listing::attr;
use crate::name::display;

pub(super) const COPY_LISTS: [(&str, S); 4] = [("item.copy_names", S::MenuCopyNames), ("item.copy_relative_paths", S::MenuCopyRelativePaths), ("item.copy_paths_line", S::MenuCopyPathsLine), ("item.copy_table", S::MenuCopyTable)];

fn posix_word(text: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "/._-+,:@%".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

fn cell(text: &str) -> String {
    text.replace(char::is_control, " ")
}

impl App {
    pub(super) fn picked_as_shown(&self) -> Vec<u32> {
        let Some(v) = &self.tab().view else { return Vec::new() };
        let mut left: std::collections::HashSet<u32> = v.selected().collect();
        let mut picked: Vec<u32> = v.rows().iter().copied().filter(|i| left.remove(i)).collect();
        picked.extend(v.selected().filter(|i| left.contains(i)));
        picked
    }

    pub(super) fn can_copy_list(&self, id: &str) -> bool {
        let Some(v) = &self.tab().view else { return false };
        match id {
            "item.copy_relative_paths" => v.selected().any(|i| !v.listing().folder(i).is_empty()),
            _ => v.selected_count() > 0,
        }
    }

    pub(super) fn copy_lines(&mut self, lines: Vec<String>) {
        if !lines.is_empty() {
            let line_break = if self.caps.unix_paths { "\n" } else { "\r\n" };
            self.effects.push(Effect::SetClipboard(lines.join(line_break)));
        }
    }

    fn relative_name(&self, i: u32) -> String {
        let Some(v) = &self.tab().view else { return String::new() };
        let (folder, name) = (v.listing().folder(i), v.listing().name(i));
        if folder.is_empty() {
            return display(name).into_owned();
        }
        display(&[folder, &[v.separator()], name].concat()).into_owned()
    }

    pub(super) fn copy_names(&mut self) {
        let names = |v: &crate::view::DirView| self.picked_as_shown().into_iter().map(|i| display(v.listing().name(i)).into_owned()).collect();
        let lines = self.tab().view.as_ref().map(names).unwrap_or_default();
        self.copy_lines(lines);
    }

    pub(super) fn copy_relative_paths(&mut self) {
        let lines = self.picked_as_shown().into_iter().map(|i| self.relative_name(i)).collect();
        self.copy_lines(lines);
    }

    pub(super) fn copy_paths_line(&mut self) {
        let word = if self.caps.unix_paths { posix_word } else { smart_quote };
        let words: Vec<String> = self.picked_as_shown().into_iter().filter_map(|i| self.tab().entry_location(i)).map(|l| word(&l.address_text())).collect();
        if !words.is_empty() {
            self.effects.push(Effect::SetClipboard(words.join(" ")));
        }
    }

    pub(super) fn copy_table(&mut self) {
        let row = |v: &crate::view::DirView, i: u32| {
            let e = &v.listing().entries[i as usize];
            let size = if e.is_dir() && e.attrs & attr::SIZE_KNOWN == 0 { String::new() } else { e.size.to_string() };
            let mut modified = String::new();
            crate::fmt::datetime(&mut modified, e.modified, self.utc_offset_min);
            [cell(&self.relative_name(i)), size, modified].join("\t")
        };
        let rows: Vec<String> = self.tab().view.as_ref().map(|v| self.picked_as_shown().into_iter().map(|i| row(v, i)).collect()).unwrap_or_default();
        if !rows.is_empty() {
            let header = [S::MenuSortName, S::MenuSortSize, S::MenuSortModified].map(S::t).join("\t");
            self.copy_lines([vec![header], rows].concat());
        }
    }
}

#[cfg(test)]
#[path = "../../test/ui/copy_list.rs"]
mod tests;
