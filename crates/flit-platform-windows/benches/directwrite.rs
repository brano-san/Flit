#[cfg(windows)]
#[path = "../../../tools/measure/bench.rs"]
mod measure;

#[cfg(windows)]
fn main() {
    use flit_core::render::Color;
    use flit_core::text::{FontFamily, FontStyle, Gfx, ShapedText, TextBackend};
    use flit_platform_windows::DWriteText;
    use std::hint::black_box;

    let mut c = criterion::Criterion::default().configure_from_args();
    let mut text = DWriteText::new().unwrap_or_else(measure::fail);
    let mut out = ShapedText::default();
    let style = FontStyle::new(FontFamily::Ui, 13.0, false);
    for (name, value) in [("dwrite_filename", "Report 7919.txt"), ("dwrite_mixed", "Отчёт 2026 שלום 📁.pdf")] {
        text.shape(value, style, &mut out);
        assert!(out.width > 0.0 && !out.glyphs.is_empty());
        measure::bench(&mut c, &format!("{name}_reused"), || {
            text.shape(black_box(value), style, &mut out);
            black_box(&out);
        });
        measure::bench(&mut c, &format!("{name}_fresh"), || {
            let mut fresh = ShapedText::default();
            text.shape(black_box(value), style, &mut fresh);
            fresh
        });
    }
    let mut gfx = Gfx::new(text, 2048);
    let names = (0..32)
        .map(|i| match i % 4 {
            0 => format!("Report {}.txt", i * 7919),
            1 => format!("Отчёт за декабрь {i}.pdf"),
            2 => format!("IMG_20261215_{i:04}.jpg"),
            _ => format!("שלום 📁 {i}.zip"),
        })
        .collect::<Vec<_>>();
    for (name, width) in [("dwrite_rows", 400.0), ("dwrite_elided", 64.0)] {
        let frame = |gfx: &mut Gfx<_>| {
            gfx.begin(Color::default());
            for (i, title) in names.iter().enumerate() {
                let y = 16.0 + i as f32 * 24.0;
                gfx.text(10.0, y, title, style, Color::default(), width);
                gfx.text(430.0, y, "15.12.2026 10:34", style, Color::default(), 150.0);
                gfx.text(600.0, y, "128 KB", style, Color::default(), 70.0);
            }
            black_box(&gfx.dl);
        };
        frame(&mut gfx);
        let expected = gfx.dl.instances.len();
        assert!(expected > names.len());
        gfx.uploads.clear();
        measure::bench(&mut c, name, || frame(&mut gfx));
        assert_eq!(gfx.dl.instances.len(), expected);
        assert!(gfx.uploads.rects.is_empty());
    }
    c.final_summary();
}

#[cfg(not(windows))]
fn main() {}
