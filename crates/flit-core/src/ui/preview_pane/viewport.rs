use super::*;

struct Bar {
    track: Rect,
    thumb: Rect,
    max: f32,
}

impl PreviewPane {
    pub(super) fn factor(&self, dpi: f32) -> f32 {
        let b = self.canvas();
        match &self.content {
            Content::Pdf(pdf) => match self.look.scale {
                Scale::Fit => (b.w - 2.0 * (PAD * dpi).round()).max(1.0) / pdf.natural_width(dpi),
                Scale::Original => 1.0,
                Scale::Custom => self.look.zoom,
            },
            _ => self.image.as_ref().map_or(1.0, |im| image_factor(self.look.scale, self.look.zoom, (im.width as f32, im.height as f32), (b.w, b.h))),
        }
    }

    pub(super) fn viewport(&mut self, dpi: f32) -> Rect {
        let b = self.canvas();
        let k = self.factor(dpi);
        let (w, h) = match &mut self.content {
            Content::Pdf(pdf) => {
                let width = (pdf.natural_width(dpi) * k).round().max(1.0);
                (width, pdf.arrange(width, (PAD * dpi).round(), &mut self.scroll))
            }
            _ => {
                let Some(im) = self.image.as_ref() else { return b };
                ((im.width as f32 * k).round().max(1.0), (im.height as f32 * k).round().max(1.0))
            }
        };
        self.hmax = (w - b.w).max(0.0);
        self.extent = h + (b.y - self.r.body.y);
        self.hscroll = self.hscroll.clamp(0.0, self.hmax);
        self.scroll = self.scroll.clamp(0.0, (h - b.h).max(0.0));
        Rect::new((b.x + ((b.w - w) * 0.5).max(0.0) - self.hscroll).round(), (b.y + ((b.h - h) * 0.5).max(0.0) - self.scroll).round(), w, h)
    }
}

impl App {
    pub(in crate::ui) fn zoomable_canvas(&self) -> bool {
        self.shows_image() || matches!(self.preview.content, Content::Pdf(_))
    }

    pub(in crate::ui) fn can_pan_at(&self, x: f32, y: f32) -> bool {
        let p = &self.preview;
        self.zoomable_canvas() && p.canvas().contains(x, y) && (p.hmax > 0.0 || p.extent > p.r.body.h)
    }

    pub(super) fn scale_canvas(&mut self, scale: Scale, factor: Option<f32>, anchor: Option<(f32, f32)>) {
        let p = &mut self.preview;
        let b = p.canvas();
        let (x, y) = anchor.filter(|&(x, y)| b.contains(x, y)).unwrap_or((b.x + b.w * 0.5, b.y + b.h * 0.5));
        let old = p.viewport(self.scale);
        let before = match &p.content {
            Content::Pdf(pdf) => pdf.position(y - old.y),
            _ => (0, (y - old.y) / old.h),
        };
        p.look.scale = scale;
        if let Some(k) = factor {
            p.look.zoom = k.clamp(ZOOM_RANGE.0, ZOOM_RANGE.1);
        }
        let new = p.viewport(self.scale);
        let offset = match &p.content {
            Content::Pdf(pdf) => pdf.offset(before),
            _ => before.1 * new.h,
        };
        p.hscroll = ((x - old.x) * new.w / old.w + b.x - x).clamp(0.0, p.hmax);
        p.scroll = (offset + b.y - y).clamp(0.0, (new.h - b.h).max(0.0));
        self.dirty = true;
    }

    pub(super) fn zoom_canvas(&mut self, steps: f32, anchor: Option<(f32, f32)>) {
        let k = self.preview.factor(self.scale);
        self.scale_canvas(Scale::Custom, Some(k * ZOOM_STEP.powf(steps.clamp(-32.0, 32.0))), anchor);
        if let Some((x, y)) = anchor {
            self.set_cursor(if self.can_pan_at(x, y) { CursorIcon::Hand } else { CursorIcon::Default });
        }
    }

    pub(super) fn canvas_key(&mut self, key: Key, mods: Mods) -> bool {
        if mods.alt || self.preview.look.card || !self.zoomable_canvas() {
            return false;
        }
        let p = &self.preview;
        let step = self.s(40.0);
        match key {
            Key::Char('0') if mods.ctrl => self.scale_canvas(Scale::Fit, None, None),
            Key::Char('1') if mods.ctrl => self.scale_canvas(Scale::Original, None, None),
            Key::Char('=' | '+') | Key::NumPlus if mods.ctrl => self.zoom_canvas(1.0, None),
            Key::Char('-') | Key::NumMinus if mods.ctrl => self.zoom_canvas(-1.0, None),
            Key::Left | Key::Right if p.hmax > 0.0 && !mods.ctrl && !mods.shift => self.pan_canvas(p.hscroll + if key == Key::Left { -step } else { step }, p.scroll),
            Key::Up | Key::Down if p.extent > p.r.body.h && !mods.ctrl && !mods.shift => self.pan_canvas(p.hscroll, p.scroll + if key == Key::Up { -step } else { step }),
            Key::PageUp | Key::PageDown if p.extent > p.r.body.h && !mods.ctrl && !mods.shift => self.pan_canvas(p.hscroll, p.scroll + p.canvas().h * if key == Key::PageUp { -0.9 } else { 0.9 }),
            _ => return false,
        }
        true
    }

    pub(super) fn press_canvas(&mut self, x: f32, y: f32, clicks: u8) {
        self.preview.fields.clear_selection();
        self.preview.filtering = false;
        if clicks == 2 {
            let mode = if self.preview.look.scale == Scale::Fit { Scale::Original } else { Scale::Fit };
            self.scale_canvas(mode, None, Some((x, y)));
            self.set_cursor(if self.can_pan_at(x, y) { CursorIcon::Hand } else { CursorIcon::Default });
        } else if self.can_pan_at(x, y) && !self.touch_input {
            self.drag = Drag::Preview { hit: PaneHit::Pan, start: x + self.preview.hscroll, size: y + self.preview.scroll };
        }
    }

    pub(super) fn pan_canvas(&mut self, x: f32, y: f32) {
        let p = &mut self.preview;
        p.hscroll = x.clamp(0.0, p.hmax);
        p.scroll = y.clamp(0.0, (p.extent - p.r.body.h).max(0.0));
        self.dirty = true;
    }

    fn preview_bar(&self, horizontal: bool) -> Option<Bar> {
        let p = &self.preview;
        let b = if self.zoomable_canvas() { p.canvas() } else { p.r.body };
        let (len, max, pos) = if horizontal { (b.w, p.hmax, p.hscroll) } else { (b.h, p.extent - p.r.body.h, p.scroll) };
        if max <= 0.0 || len < self.s(12.0) || p.host.handler && p.host.ready {
            return None;
        }
        let length = (len * len / (len + max)).round().max(self.s(20.0)).min(len * 0.8);
        let offset = ((len - length) * pos / max).round();
        let thickness = self.s(10.0);
        let (track, thumb) = if horizontal {
            let track = Rect::new(b.x, b.bottom(), len, self.s(6.0));
            (track, Rect::new(track.x + offset, track.y + self.s(1.0), length, self.s(4.0)))
        } else {
            let track = Rect::new(b.right(), b.y, thickness, len);
            (track, Rect::new(track.x + self.s(3.0), track.y + offset, self.s(5.0), length))
        };
        Some(Bar { track, thumb, max })
    }

    pub(super) fn draw_preview_bars<B: TextBackend>(&self, g: &mut Gfx<B>, t: &Theme) {
        for horizontal in [false, true] {
            if let Some(bar) = self.preview_bar(horizontal) {
                let hit = PaneHit::Scroll(horizontal);
                let hot = self.hover == Hit::Preview(hit) || matches!(self.drag, Drag::Preview { hit: h, .. } if h == hit);
                g.dl.round_rect(bar.thumb, if hot { t.scrollbar_hover } else { t.scrollbar }, self.s(2.5));
            }
        }
    }

    pub(super) fn bar_at(&self, x: f32, y: f32) -> Option<bool> {
        [false, true].into_iter().find(|&horizontal| self.preview_bar(horizontal).is_some_and(|b| b.track.contains(x, y)))
    }

    pub(super) fn press_bar(&mut self, horizontal: bool, x: f32, y: f32) {
        let Some(bar) = self.preview_bar(horizontal) else { return };
        let (from, len) = if horizontal { (x - bar.thumb.x, bar.thumb.w) } else { (y - bar.thumb.y, bar.thumb.h) };
        let grab = if (0.0..len).contains(&from) { from } else { len * 0.5 };
        self.drag = Drag::Preview { hit: PaneHit::Scroll(horizontal), start: grab, size: 0.0 };
        self.drag_bar(horizontal, x, y, grab);
    }

    pub(super) fn drag_bar(&mut self, horizontal: bool, x: f32, y: f32, grab: f32) {
        let Some(b) = self.preview_bar(horizontal) else { return };
        let (pos, len) = if horizontal { (x - b.track.x, b.track.w - b.thumb.w) } else { (y - b.track.y, b.track.h - b.thumb.h) };
        let value = ((pos - grab) / len.max(1.0)).clamp(0.0, 1.0) * b.max;
        if horizontal {
            self.preview.hscroll = value;
        } else {
            self.preview.scroll = value;
        }
        self.dirty = true;
    }
}
