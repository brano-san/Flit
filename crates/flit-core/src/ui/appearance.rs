use super::palette::{Palette as PickList, Pick};
use super::settings::{Kind, Picker, Value, SETTINGS};
use super::settings_page::SettingPick;
use super::{App, Effect, SettingsCmd};
use crate::i18n::S;
use super::Bitmap;
use crate::path::FsPath;
use crate::render::{DrawList, Rect};
use crate::theme::{Accent, Area, Mode, Palette, SystemColors, Tint};

const MAX_FONT: usize = 64;
const BACKDROP_ALPHA: u8 = 0x48;
const SYSTEM_TEXT: (f32, f32) = (1.0, 2.25);

pub(super) fn cover_uv(window_aspect: f32, image_aspect: f32) -> [f32; 4] {
    if image_aspect > window_aspect {
        let half = window_aspect / image_aspect / 2.0;
        [0.5 - half, 0.0, 0.5 + half, 1.0]
    } else {
        let half = image_aspect / window_aspect / 2.0;
        [0.0, 0.5 - half, 1.0, 0.5 + half]
    }
}

pub struct Look {
    pub mode: Mode,
    pub background: Tint,
    pub areas: [Tint; 5],
    pub font: String,
    pub palette: Palette,
    pub font_missing: bool,
    pub(super) fonts: Option<Vec<String>>,
    pub(super) font_pick: Option<usize>,
    system_dark: bool,
    pub contrast: Option<SystemColors>,
    pub system_accent: Option<Accent>,
    pub backdrop_path: String,
    pub backdrop_failed: bool,
    backdrop: Option<Bitmap>,
    backdrop_gen: u64,
    backdrop_rev: u64,
}

impl Look {
    pub(super) fn new(system_dark: bool) -> Self {
        Self {
            mode: Mode::System,
            background: Tint::Default,
            areas: [Tint::Default; 5],
            font: String::new(),
            palette: Palette::new(system_dark, Tint::Default, [Tint::Default; 5]),
            font_missing: false,
            fonts: None,
            font_pick: None,
            system_dark,
            contrast: None,
            system_accent: None,
            backdrop_path: String::new(),
            backdrop_failed: false,
            backdrop: None,
            backdrop_gen: 0,
            backdrop_rev: 0,
        }
    }
}

impl Picker {
    pub fn accepts(self, s: &str) -> bool {
        match self {
            Picker::Color => Tint::parse(s).is_some(),
            Picker::Font => s.len() <= MAX_FONT && !s.chars().any(char::is_control),
        }
    }
}

impl App {
    pub fn is_dark(&self) -> bool {
        self.dark
    }

    pub(super) fn set_system_dark(&mut self, dark: bool) {
        self.look.system_dark = dark;
        self.restyle();
    }

    pub(super) fn set_contrast(&mut self, colors: Option<SystemColors>) {
        self.look.contrast = colors;
        self.restyle();
    }

    pub(super) fn set_system_accent(&mut self, accent: Option<Accent>) {
        self.look.system_accent = accent;
        self.restyle();
    }

    pub(super) fn set_system_text_scale(&mut self, factor: f32) {
        let factor = if factor.is_finite() { factor.clamp(SYSTEM_TEXT.0, SYSTEM_TEXT.1) } else { 1.0 };
        if factor != self.system_text {
            self.system_text = factor;
            self.rescale();
        }
    }

    pub(super) fn set_system_animations(&mut self, on: bool) {
        self.settings.system_animations = on;
        self.sync_animations();
    }

    pub(super) fn set_animations_wanted(&mut self, on: bool) {
        self.settings.animations_wanted = on;
        self.sync_animations();
    }

    fn sync_animations(&mut self) {
        self.animations = self.settings.animations_wanted && self.settings.system_animations;
        self.dirty = true;
    }

    pub fn system_title(&self) -> bool {
        self.system_title
    }

    pub fn system_title_wanted(&self) -> bool {
        self.settings.system_title_wanted
    }

    pub(super) fn set_system_title_wanted(&mut self, on: bool) {
        self.settings.system_title_wanted = on;
        if on && self.server_frames == Some(false) {
            self.status(S::SettingsStatusNoSystemTitle.t());
        }
        self.sync_title();
    }

    pub(super) fn set_server_frames(&mut self, available: bool) {
        if self.server_frames == Some(available) {
            return;
        }
        self.server_frames = Some(available);
        self.sync_title();
        self.dirty = true;
    }

    fn sync_title(&mut self) {
        let on = self.settings.system_title_wanted && self.server_frames == Some(true);
        if on == self.system_title {
            return;
        }
        self.system_title = on;
        self.effects.push(Effect::Window(super::WindowCmd::ServerDecorations(on)));
        self.hover = super::Hit::None;
        self.pressed = super::Hit::None;
        self.layout();
        self.dirty = true;
    }

    fn restyle(&mut self) {
        let l = &mut self.look;
        l.palette = match &l.contrast {
            Some(c) => Palette::high_contrast(c),
            None => Palette::new(l.mode.dark(l.system_dark), l.background, l.areas).with_accent(l.system_accent),
        };
        self.dark = l.palette.dark;
        self.dirty = true;
    }

    pub(super) fn set_theme_mode(&mut self, mode: Mode) {
        self.look.mode = mode;
        self.restyle();
    }

    pub(super) fn set_background(&mut self, key: &str) {
        self.look.background = Tint::parse(key).unwrap_or_default();
        self.restyle();
    }

    pub(super) fn set_area_color(&mut self, area: Area, key: &str) {
        self.look.areas[area as usize] = Tint::parse(key).unwrap_or_default();
        self.restyle();
    }

    pub(super) fn set_backdrop(&mut self, path: String) {
        let path = path.trim().to_owned();
        if path == self.look.backdrop_path {
            return;
        }
        let l = &mut self.look;
        l.backdrop_gen += 1;
        l.backdrop_rev += 1;
        l.backdrop = None;
        l.backdrop_failed = false;
        l.backdrop_path = path;
        self.request_backdrop();
        self.dirty = true;
    }

    pub fn request_backdrop(&mut self) {
        let l = &self.look;
        if let Some(path) = FsPath::parse(&l.backdrop_path).filter(|_| !l.backdrop_path.is_empty()) {
            self.effects.push(Effect::Backdrop { gen: l.backdrop_gen, path });
        }
    }

    pub fn on_backdrop(&mut self, gen: u64, image: Option<Bitmap>) {
        if gen != self.look.backdrop_gen {
            return;
        }
        if image.is_none() {
            self.status_error(crate::tr!(S::AppearanceBackdropFailed, path = self.look.backdrop_path));
        }
        self.look.backdrop_failed = image.is_none();
        self.look.backdrop = image;
        self.look.backdrop_rev += 1;
        self.dirty = true;
    }

    pub fn backdrop_image(&self) -> (u64, Option<&Bitmap>) {
        (self.look.backdrop_rev, self.look.backdrop.as_ref())
    }

    pub(super) fn draw_backdrop(&self, dl: &mut DrawList) {
        let Some(b) = &self.look.backdrop else { return };
        let (w, h) = self.size;
        if w <= 0.0 || h <= 0.0 || b.width == 0 || b.height == 0 {
            return;
        }
        dl.backdrop(Rect::new(0.0, 0.0, w, h), cover_uv(w / h, b.width as f32 / b.height as f32), BACKDROP_ALPHA);
    }

    pub(super) fn set_ui_font(&mut self, name: &str) {
        self.look.font = name.trim().to_owned();
        self.dirty = true;
    }

    pub(super) fn toggle_theme(&mut self) {
        let dark = self.look.mode.dark(self.look.system_dark);
        self.set_theme_mode(if dark { Mode::Light } else { Mode::Dark });
    }

    pub(super) fn pick_font(&mut self, i: usize) {
        let Some(fonts) = &self.look.fonts else {
            self.look.font_pick = Some(i);
            self.effects.push(Effect::Settings(SettingsCmd::Fonts));
            return;
        };
        let items = std::iter::once(S::AppearanceSystemFont.t().to_owned()).chain(fonts.iter().cloned()).map(|f| (f, String::new())).collect();
        self.open_pick(PickList::new(Pick::Setting(SettingPick::Font(i)), items, ""));
    }

    pub fn set_fonts(&mut self, fonts: Vec<String>) {
        self.look.fonts = Some(fonts);
        if let Some(i) = self.look.font_pick.take() {
            self.activate_setting(i, None);
        }
    }

    pub(super) fn choose_font(&mut self, i: usize, id: usize) {
        let name = match id {
            0 => String::new(),
            _ => self.look.fonts.as_ref().and_then(|f| f.get(id - 1)).cloned().unwrap_or_default(),
        };
        if SETTINGS[i].set(self, Value::Text(name)) {
            self.layout();
        }
    }

    pub(super) fn pick_text(&self, i: usize) -> Option<String> {
        let Kind::Pick(picker, get, _) = SETTINGS[i].kind else { return None };
        let v = get(self);
        Some(match picker {
            Picker::Color => match Tint::parse(&v).unwrap_or_default() {
                Tint::Default => S::AppearanceDefault.t().to_owned(),
                t => t.label(),
            },
            Picker::Font if v.is_empty() => S::AppearanceSystemFont.t().to_owned(),
            Picker::Font if self.look.font_missing => crate::tr!(S::AppearanceNotInstalled, font = v),
            Picker::Font => v,
        })
    }

    pub(super) fn swatch(&self, i: usize) -> Option<crate::render::Color> {
        let Kind::Pick(Picker::Color, get, _) = SETTINGS[i].kind else { return None };
        Tint::parse(&get(self)).and_then(|t| t.color(self.dark))
    }
}

#[cfg(test)]
#[path = "../../test/ui/appearance.rs"]
mod tests;
