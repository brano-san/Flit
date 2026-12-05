use super::super::archive::Kind;
use super::super::form::{Control, Form, Tile, Tiles};
use super::super::menu::MenuImage;
use super::super::{App, Effect, SettingsCmd};
use super::{ext_of, glyph, GLYPHS, ICON_FILES};
use crate::i18n::S;
use crate::path::FsPath;
use std::sync::LazyLock;

const BROWSE: &str = "\0browse";
const SEARCH: usize = 0;
const GRID: usize = 1;

static PICK_EXTS: LazyLock<Vec<&str>> = LazyLock::new(|| {
    let mut exts = crate::preview::IMAGES.to_vec();
    exts.extend(ICON_FILES.iter().copied().filter(|ext| !crate::preview::IMAGES.contains(ext)));
    exts
});

pub(in crate::ui) struct IconPick {
    pub(in crate::ui) parent: Form,
    slot: usize,
    custom: String,
    browsing: Option<u64>,
    checking: Option<(u64, String)>,
}

pub(super) fn is_icon_file(path: &FsPath) -> bool {
    PICK_EXTS.contains(&ext_of(path.file_name()).as_str())
}

pub(in crate::ui) fn tile(value: &str) -> Tile {
    let (name, glyph, image) = match value {
        "" => (S::UserMenuNoIcon.t().to_owned(), "", None),
        BROWSE => (S::UserMenuChooseOwn.t().to_owned(), "\u{E8E5}", None),
        _ => match GLYPHS.iter().find(|g| g.0 == value) {
            Some(&(_, glyph, label)) => (label.t().to_owned(), glyph, None),
            None => {
                let path = FsPath::parse_exact(value.as_bytes());
                let name = path.as_ref().map_or_else(|| value.to_owned(), |p| crate::name::display(p.file_name()).into_owned());
                (name, "", path.map(MenuImage::File))
            }
        },
    };
    Tile { name, glyph, image, value: value.to_owned() }
}

pub(super) fn icon_control(value: &str) -> Control {
    Control::Picker { label: S::UserMenuIcon.t().to_owned(), tile: tile(value) }
}

fn grid(custom: &str, query: &str, selected: &str) -> Control {
    let needle = query.trim().to_lowercase();
    let tiles: Vec<_> = std::iter::once("")
        .chain(cfg!(any(windows, target_os = "linux")).then_some(BROWSE))
        .chain((!custom.is_empty()).then_some(custom))
        .chain(GLYPHS.iter().map(|g| g.0))
        .map(tile)
        .filter(|t| needle.is_empty() || t.name.to_lowercase().contains(&needle) || (glyph(&t.value).is_some() && t.value.contains(&needle)))
        .collect();
    let cur = tiles.iter().position(|t| t.value == selected).unwrap_or_default();
    Control::Tiles(Box::new(Tiles::new(S::UserMenuPickerTitle.t().to_owned(), tiles, cur)))
}

fn selected(f: &Form) -> Option<&str> {
    Some(f.tiles(GRID)?.current()?.value.as_str())
}

fn choose(pick: IconPick, value: &str) -> Form {
    let IconPick { mut parent, slot, .. } = pick;
    parent.controls[slot] = icon_control(value);
    parent.focus = slot;
    parent.say("", false);
    parent
}

impl App {
    pub(in crate::ui) fn open_icon_picker(&mut self, slot: usize) {
        let Some(f) = self.dialogs.form.as_mut() else { return };
        let Kind::UserMenu { checking, .. } = &mut f.kind else { return };
        if !matches!(f.controls.get(slot), Some(Control::Picker { .. })) {
            return;
        }
        *checking = None;
        let Some(parent) = self.dialogs.form.take() else { return };
        let value = parent.picked(slot);
        let custom = if glyph(value).is_none() { value.to_owned() } else { String::new() };
        let controls = vec![Control::text(S::UserMenuSearch.t(), "", S::UserMenuSearchHint.t()), grid(&custom, "", value)];
        let kind = Kind::IconPicker(Box::new(IconPick { parent, slot, custom, browsing: None, checking: None }));
        let mut f = Form::new(kind, S::UserMenuPickerTitle.t(), controls, vec![S::ArchiveOk.t(), S::SettingsPageDialogCancel.t()]);
        f.focus = GRID;
        self.open_form(f);
    }

    pub(in crate::ui) fn icon_search_changed(&mut self, k: usize) {
        let Some(f) = self.dialogs.form.as_mut() else { return };
        if let Kind::UserMenu { checking, .. } = &mut f.kind {
            *checking = None;
        }
        if k != SEARCH {
            return;
        }
        let Kind::IconPicker(pick) = &f.kind else { return };
        f.controls[GRID] = grid(&pick.custom, f.text(SEARCH), selected(f).unwrap_or_default());
        let empty = selected(f).is_none();
        f.say(if empty { S::UserMenuNoMatch.t() } else { "" }, false);
        self.layout();
    }

    pub(in crate::ui) fn submit_icon_pick(&mut self, mut f: Form) -> Option<Form> {
        let Some(value) = selected(&f).map(str::to_owned) else { return Some(f) };
        let Kind::IconPicker(pick) = &mut f.kind else { return Some(f) };
        if value == BROWSE {
            if pick.browsing.is_none() {
                let request = self.gen();
                pick.browsing = Some(request);
                let start = (!pick.custom.is_empty()).then(|| FsPath::parse_exact(pick.custom.as_bytes())).flatten().and_then(|p| p.parent()).or_else(|| self.current_location().to_windows().filter(|p| self.caps.is_native(p)));
                self.effects.push(Effect::Settings(SettingsCmd::BrowseActionIcon { request, exts: PICK_EXTS.as_slice(), start }));
            }
            return Some(f);
        }
        if !value.is_empty() && glyph(&value).is_none() {
            if let Some(path) = FsPath::parse_exact(value.as_bytes()).filter(is_icon_file) {
                if pick.checking.as_ref().is_none_or(|(_, pending)| *pending != value) {
                    let request = self.gen();
                    pick.checking = Some((request, value));
                    self.effects.push(Effect::Settings(SettingsCmd::CheckActionIcon { request, path }));
                }
            } else {
                f.say(S::UserMenuBadImage.t(), true);
            }
            return Some(f);
        }
        let Kind::IconPicker(pick) = f.kind else { return None };
        Some(choose(*pick, &value))
    }

    pub fn on_action_icon_browsed(&mut self, request: u64, path: Option<FsPath>) {
        let Some(f) = self.dialogs.form.as_mut() else { return };
        let Kind::IconPicker(pick) = &mut f.kind else { return };
        if pick.browsing != Some(request) {
            return;
        }
        pick.browsing = None;
        let Some(path) = path else { return };
        if is_icon_file(&path) && std::str::from_utf8(path.as_bytes()).is_ok() {
            pick.custom = path.display().into_owned();
            pick.checking = None;
            f.controls[GRID] = grid(&pick.custom, "", &pick.custom);
            f.set_text(SEARCH, "");
            f.focus = GRID;
            f.say("", false);
        } else {
            f.say(S::UserMenuBadImage.t(), true);
        }
        self.layout();
        self.dirty = true;
    }

    pub fn on_action_icon_checked(&mut self, request: u64, valid: bool) {
        let Some(mut f) = self.dialogs.form.take() else { return };
        let result = match &mut f.kind {
            Kind::UserMenu { checking, .. } if *checking == Some(request) => {
                *checking = None;
                if valid {
                    self.submit_user_entry(f, true)
                } else {
                    f.say(S::UserMenuBadImage.t(), true);
                    Some(f)
                }
            }
            Kind::IconPicker(pick) if pick.checking.as_ref().is_some_and(|p| p.0 == request) => {
                let value = pick.checking.take().map(|p| p.1).unwrap_or_default();
                if selected(&f) != Some(value.as_str()) {
                    Some(f)
                } else if valid {
                    let Kind::IconPicker(pick) = f.kind else { return };
                    Some(choose(*pick, &value))
                } else {
                    f.say(S::UserMenuBadImage.t(), true);
                    Some(f)
                }
            }
            _ => {
                self.dialogs.form = Some(f);
                return;
            }
        };
        self.dialogs.form = result;
        self.layout();
        self.dirty = true;
    }
}
