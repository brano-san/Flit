use super::*;

fn topic(set: &Setting) -> (u8, Option<S>) {
    let id = set.id;
    match set.page {
        Page::Interface => match id {
            settings::LANGUAGE | "general.date_format" => (1, Some(S::SettingsPageLineRegion)),
            "appearance.font" | "appearance.scale" | settings::CONTENT_SCALE | settings::SPACING => (0, Some(S::SettingsPageLineTypeSize)),
            _ if id.starts_with("appearance.inspector") => (2, Some(S::A11yRegionPreview)),
            _ => (3, Some(S::SettingsPageLinePanels)),
        },
        Page::Files => match id {
            _ if id.starts_with("layout.column_") => (3, Some(S::SettingsPageLineColumns)),
            _ if id.starts_with("layout.") => (2, Some(S::SettingsPageLineSorting)),
            "files.confirm_delete" | "files.warn_extension" | "files.conflicts" | settings::BUILTIN_ARCHIVES | "files.archives_as_folders" | "files.portable_ads" | "files.hide_companions" => (1, Some(S::SettingsPageLineOperations)),
            _ => (0, Some(S::SettingsPageLineVisibility)),
        },
        Page::Data if id.starts_with("files.sizes_") || id.starts_with("files.count_") || id == "files.auto_sizes" => (1, Some(S::SettingsPageLineSizes)),
        Page::Data if matches!(id, "files.git_integration" | "advanced.indexing") => (2, Some(S::SettingsPageLineProviders)),
        Page::Input if id.contains("scroll") || id.contains("wheel") => (1, Some(S::SettingsPageLineScrolling)),
        Page::Windows if id.starts_with("general.home_") => (2, Some(S::SettingsPageLineHome)),
        Page::Windows if id.starts_with("windows.inspector") || id == "windows.svg_background" => (1, Some(S::A11yRegionPreview)),
        Page::Windows => (0, Some(S::SettingsPageLineStartup)),
        Page::Colors if id.starts_with("appearance.color_") && id != "appearance.color_scheme" => (1, Some(S::SettingsPageLinePanels)),
        _ => (0, None),
    }
}

pub(super) fn search(query: &str, set: &Setting) -> bool {
    option_matches(query, set) || matches(query, &format!("{} {}", set.id, topic(set).1.map_or("", |key| key.t()).to_lowercase()))
}

impl App {
    pub(super) fn section_rows(&self, page: Page, out: &mut Vec<Line>) {
        if page == Page::Menu {
            return;
        }
        let mut rows: Vec<_> = SETTINGS.iter().enumerate().filter(|(_, s)| s.page == page && !matches!(s.id, settings::LOG_LEVEL | settings::CHECK_UPDATES)).collect();
        rows.sort_by_key(|(_, s)| topic(s).0);
        let mut current = None;
        for (i, set) in rows {
            let at = out.len();
            self.setting_lines(i, out);
            if out.len() == at {
                continue;
            }
            if let Some(title) = topic(set).1.filter(|title| Some(*title) != current) {
                out.insert(at, Line::Group(title.t()));
                current = Some(title);
            }
        }
    }
}

impl SettingsUi {
    pub(super) fn show_context(&mut self) {
        let Some(Line::Setting(i) | Line::Off(i)) = self.lines.get(self.focus) else { return };
        self.destination = Some(*i);
        self.changed_only = false;
        self.search.edit.set("");
        self.zone = Zone::List;
    }

    pub(super) fn active_range(&self) -> std::ops::Range<usize> {
        if self.filtered || self.nav.w == 0.0 || self.starts.is_empty() {
            return 0..self.lines.len();
        }
        let at = self.page_at();
        self.starts[at].line..self.starts.get(at + 1).map_or(self.lines.len(), |s| s.line)
    }

    pub(super) fn select_page(&mut self) {
        if let Some(i) = self.destination.take() {
            if let Some(k) = self.lines.iter().position(|l| matches!(l,Line::Setting(n)|Line::Off(n) if *n==i)) {
                self.page = SETTINGS[i].page;
                self.jump = None;
                self.focus = k;
                self.scroll.snap(0.0);
                self.reveal = true;
            }
        }
        if self.filtered || self.nav.w == 0.0 {
            return;
        }
        if let Some((page, restore)) = self.jump.take() {
            self.page = page;
            let range = self.active_range();
            let (offset, y) = self.positions[page as usize].filter(|_| restore).unwrap_or_default();
            self.focus = range.start + offset;
            self.sub = 0;
            self.scroll.snap(y);
            self.reveal = false;
        } else if self.reveal {
            if let Some(start) = self.starts.iter().rev().find(|st| st.line <= self.focus && self.focus < self.lines.len() && st.page != self.page && !self.active_range().contains(&self.focus)) {
                self.page = start.page;
                self.scroll.snap(0.0);
            }
        }
    }
}
