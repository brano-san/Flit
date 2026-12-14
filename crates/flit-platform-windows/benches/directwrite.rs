#[cfg(windows)]
#[path = "../../../tools/measure/bench.rs"]
mod measure;

#[cfg(windows)]
fn main() {
    use flit_core::text::{FontFamily, FontStyle, ShapedText, TextBackend};
    use flit_platform_windows::DWriteText;
    use std::hint::black_box;

    let mut c = criterion::Criterion::default().configure_from_args();
    let mut text = DWriteText::new().unwrap_or_else(measure::fail);
    let mut out = ShapedText::default();
    let style = FontStyle::new(FontFamily::Ui, 13.0, false);
    for (name, value) in [("dwrite_filename", "Report 7919.txt"), ("dwrite_mixed", "Отчёт 2026 שלום 📁.pdf")] {
        text.shape(value, style, &mut out);
        assert!(out.width > 0.0 && !out.glyphs.is_empty());
        measure::bench(&mut c, name, || {
            text.shape(black_box(value), style, &mut out);
            black_box(&out);
        });
    }
    c.final_summary();
}

#[cfg(not(windows))]
fn main() {}
