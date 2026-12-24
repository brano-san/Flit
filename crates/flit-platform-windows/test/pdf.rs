use super::*;
use flit_core::preview::Kind;
use flit_core::provider::GenToken;
use flit_core::FsPath;
use std::path::{Path, PathBuf};

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir(tag: &str) -> Dir {
    let dir = std::env::temp_dir().join(format!("flit-pdf-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Dir(dir)
}

fn sample() -> Vec<u8> {
    let content = "0 0 0 rg 0 0 100 100 re f";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 5 0 R >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Rotate 90 /Contents 5 0 R >>".to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
    out
}

fn request(path: &Path, px: u32) -> PreviewRequest {
    let cancel = GenToken::default();
    cancel.set(7);
    PreviewRequest { gen: 7, cancel, path: FsPath::parse(path.to_str().unwrap()).unwrap(), kind: Kind::Other, size: 0, details: false, px, style: Default::default() }
}

fn approx(size: Option<pdf::Size>, width: f32, height: f32) -> bool {
    size.is_some_and(|s| (s.width - width).abs() < 0.5 && (s.height - height).abs() < 0.5)
}

#[test]
fn document_reports_page_sizes_in_points_with_rotation_applied() {
    let d = dir("sizes");
    let file = d.0.join("two pages.pdf");
    std::fs::write(&file, sample()).unwrap();
    let sizes = document(&request(&file, pdf::PAGE_PX)).unwrap();
    assert_eq!(sizes.len(), 2);
    assert!(approx(sizes[0], 200.0, 100.0), "{sizes:?}");
    assert!(approx(sizes[1], 100.0, 200.0), "{sizes:?}");
}

#[test]
fn page_renders_fitted_to_the_requested_size() {
    let d = dir("render");
    let file = d.0.join("страницы.pdf");
    std::fs::write(&file, sample()).unwrap();
    let image = page(&request(&file, 64), 1, None).unwrap();
    assert_eq!((image.width, image.height), (64, 32));
    assert_eq!(image.rgba.len(), 64 * 32 * 4);
    let pixel = |x: u32, y: u32| &image.rgba[((y * image.width + x) * 4) as usize..][..4];
    assert_eq!(pixel(8, 16), [0, 0, 0, 255]);
    assert_eq!(pixel(56, 16), [255, 255, 255, 255]);
    let turned = page(&request(&file, 64), 2, None).unwrap();
    assert_eq!((turned.width, turned.height), (32, 64));
}

#[test]
fn page_size_never_exceeds_the_preview_limit() {
    let d = dir("limit");
    let file = d.0.join("a.pdf");
    std::fs::write(&file, sample()).unwrap();
    let image = page(&request(&file, 100_000), 1, None).unwrap();
    assert_eq!(image.width, pdf::PAGE_PX);
}

#[test]
fn missing_pages_damaged_files_and_cancelled_requests_yield_nothing() {
    let d = dir("bad");
    let file = d.0.join("a.pdf");
    std::fs::write(&file, sample()).unwrap();
    assert!(page(&request(&file, 64), 0, None).is_none());
    assert!(page(&request(&file, 64), 3, None).is_none());
    let stale = request(&file, 64);
    stale.cancel.set(8);
    assert!(document(&stale).is_none());
    assert!(page(&stale, 1, None).is_none());
    let junk = d.0.join("junk.pdf");
    std::fs::write(&junk, b"not a pdf at all").unwrap();
    assert!(document(&request(&junk, 64)).is_none());
    assert!(document(&request(&d.0.join("missing.pdf"), 64)).is_none());
}

#[test]
fn tiles_render_in_page_coordinates_above_the_thumbnail_limit() {
    let d = dir("tiles");
    let file = d.0.join("tiles.pdf");
    std::fs::write(&file, sample()).unwrap();
    let req = request(&file, 2048);
    for (x, color) in [(0, 0), (512, 0), (1024, 255), (1536, 255)] {
        let tile = pdf::Tile { x, y: 512, width: 2048, height: 1024 };
        let b = page(&req, 1, Some(tile)).unwrap();
        assert_eq!((b.width, b.height), (512, 512));
        assert_eq!(b.rgba[4 * (256 * 512 + 256)], color);
    }
    let edge = pdf::Tile { x: 512, y: 1024, width: 700, height: 1400 };
    let b = page(&req, 2, Some(edge)).unwrap();
    assert_eq!((b.width, b.height), (188, 376));
}
