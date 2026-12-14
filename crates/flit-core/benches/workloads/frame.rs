use super::{bench, entries, measure, snapshot};
use criterion::Criterion;
use flit_core::input::Event;
use flit_core::text::{FontMetrics, FontStyle, Gfx, GlyphBitmap, GlyphKey, ShapedGlyph, ShapedText, TextBackend};
use flit_core::ui::{App, Effect, Persisted};
use flit_core::{Location, ProviderRequest};
use std::hint::black_box;
use std::time::Instant;

struct Mono;

impl TextBackend for Mono {
    fn shape(&mut self, text: &str, _: FontStyle, out: &mut ShapedText) {
        out.glyphs.clear();
        for (i, (b, c)) in text.char_indices().enumerate() {
            out.glyphs.push(ShapedGlyph { font: 0, id: c as u16, x: i as f32 * 10.0, y: 0.0, cluster: b as u32 });
        }
        out.width = out.glyphs.len() as f32 * 10.0;
    }

    fn rasterize(&mut self, key: GlyphKey, out: &mut GlyphBitmap) -> bool {
        if key.id == ' ' as u16 {
            return false;
        }
        *out = GlyphBitmap { left: 1, top: 7, width: 6, height: 8, data: vec![255; 48], color: false, lcd: false };
        true
    }

    fn metrics(&mut self, _: FontStyle) -> FontMetrics {
        FontMetrics { ascent: 8.0, descent: 2.0 }
    }
}

pub fn list(c: &mut Criterion) {
    let path = Location::parse(r"C:\bench").ok_or("location").unwrap_or_else(measure::fail);
    let now = Instant::now();
    let mut app = App::new(Persisted { path, ..Default::default() }, Vec::new(), 0, false, 1.0, (1400, 900), now);
    app.animations = false;
    let mut gfx = Gfx::new(Mono, 1024);
    for effect in app.drain_effects() {
        if let Effect::Provider { req: ProviderRequest::List { gen, path, view, out, .. }, .. } = effect {
            out.publish(snapshot(path, &entries(50_000), view, gen));
        }
    }
    app.frame(&mut gfx, now);
    app.drain_effects().for_each(drop);
    assert_eq!(app.tab().rows(), 50_000);
    assert!(app.visible_rows().2 > 0);
    assert!(!gfx.dl.instances.is_empty());
    bench(c, "frame_list_50k", || {
        app.frame(&mut gfx, now);
        black_box(&gfx.dl);
        app.drain_effects().for_each(drop);
    });
    let mut width = 1400;
    bench(c, "layout_resize_50k", || {
        width = 2801 - width;
        app.on_event(&Event::Resized { width, height: 900 }, now);
        black_box(&app);
        app.drain_effects().for_each(drop);
    });
    let mut dy = 1.0;
    bench(c, "frame_wheel_50k", || {
        dy = -dy;
        app.on_event(&Event::Wheel { dx: 0.0, dy }, now);
        app.frame(&mut gfx, now);
        black_box(&gfx.dl);
        app.drain_effects().for_each(drop);
    });
}
