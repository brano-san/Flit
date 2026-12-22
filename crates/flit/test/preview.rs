use super::*;
use flit_core::provider::GenToken;
use flit_core::ui::{Bitmap, IconRequest};
use flit_platform::PlatformError;

struct Fake;

impl Shell for Fake {
    fn new() -> Result<Self, PlatformError> {
        Ok(Fake)
    }
    fn icon(&mut self, _: &IconRequest) -> Option<Bitmap> {
        None
    }
    fn type_name(&mut self, _: &[u8]) -> Option<String> {
        None
    }
    fn open(&mut self, _: &FsPath) -> Result<(), PlatformError> {
        Ok(())
    }
    fn preview_handler(&mut self, ext: &[u8]) -> Option<String> {
        ext.eq_ignore_ascii_case(b"docx").then(|| "{handler}".into())
    }

    fn preview_image(&mut self, path: &FsPath, _: u32) -> Option<Bitmap> {
        (path.file_name() == b"fallback.dng").then(|| Bitmap { width: 1, height: 1, rgba: vec![0, 0, 255, 255] })
    }
}

struct Dir(std::path::PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp() -> Dir {
    let d = std::env::temp_dir().join(format!("flit-preview-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

fn req(dir: &Dir, name: &str, details: bool) -> PreviewRequest {
    let p = dir.0.join(name);
    let size = std::fs::metadata(&p).map_or(0, |m| m.len());
    let path = FsPath::parse(p.to_str().unwrap()).unwrap();
    let kind = if p.is_dir() { Kind::Folder } else { preview::kind(p.extension().map_or(b"", |e| e.as_encoded_bytes())) };
    let cancel = GenToken::default();
    cancel.set(7);
    PreviewRequest { gen: 7, cancel, path, kind, size, details, px: 512, style: Default::default() }
}

#[test]
#[ignore]
fn repeated_file_workloads_release_resources() {
    use flit_core::ui::{App, Persisted};
    use flit_core::{attr, sort::CaseMode, ListingBuilder, Location};
    use flit_platform::Fs;
    use flit_search::engine::Engine;
    use flit_search::index::{IndexRecord, IndexSink, VolumeIndex};
    use flit_search::proto::{Sort, SortKey};
    use flit_search::query::{parse, Clock};
    use std::time::Instant;

    let _guard = crate::IO_PROBE.lock().unwrap();
    let dir = temp();
    let archive = dir.0.join("empty.zip");
    std::fs::write(&archive, [b"PK\x05\x06".as_slice(), &[0; 18]].concat()).unwrap();
    std::fs::write(dir.0.join("report.txt"), b"report").unwrap();
    let mut source = req(&dir, "report.txt", false);
    source.kind = Kind::Source;
    let root = FsPath::parse(dir.0.to_str().unwrap()).unwrap();
    let path = Location::parse(dir.0.to_str().unwrap()).unwrap();
    let mut app = App::new(Persisted { path, ..Default::default() }, Vec::new(), 0, false, 1.0, (1000, 700), Instant::now());
    app.drain_effects().for_each(drop);
    let mut volume = VolumeIndex::new("disk", b"/", b'/');
    volume.upsert(&IndexRecord { id: 1, parent: 1, name: b".", size: 0, modified: 0, attrs: attr::DIR });
    volume.upsert(&IndexRecord { id: 2, parent: 1, name: b"report.txt", size: 6, modified: 0, attrs: 0 });
    volume.commit();
    let engine = Engine { volumes: vec![volume], version: 1 };
    let query = parse("report", Clock { now: 0, utc_offset_min: 0 }).unwrap();
    let image = Bitmap { width: 16, height: 16, rgba: vec![7; 1024] };
    let mut cache = crate::thumbs::ThumbCache::new(dir.0.join("thumbs"), 8);
    cache.put(1, &image);
    #[cfg(windows)]
    let fs = flit_platform_windows::NtFs;
    #[cfg(target_os = "linux")]
    let fs = flit_platform_linux::LinuxFs;
    let rounds = std::env::var("FLIT_RESOURCE_ROUNDS").map_or(5, |n| n.parse::<usize>().unwrap());
    assert!(rounds > 1);
    for round in 0..rounds {
        let (_, _, _, live, peak) = crate::allocations::sample(|| {
            for _ in 0..256 {
                let mut accept = |_: &ListingBuilder<'_>| true;
                let mut listing = ListingBuilder::new(CaseMode::Insensitive, &mut accept);
                fs.read_dir(&root, &mut listing).unwrap();
                assert_eq!(listing.listing.len(), 3);
                assert!(matches!(load(&mut Fake, &source), Some(PreviewData::Doc(doc)) if doc.text == "report"));
                assert_eq!(cache.get(1).unwrap().rgba, image.rgba);
                cache.release();
                let now = Instant::now();
                assert!(app.run_action("tab.new", now));
                assert_eq!(app.tabs().len(), 2);
                assert!(app.run_action("tab.close", now));
                assert_eq!(app.tabs().len(), 1);
                app.drain_effects().for_each(drop);
                let mut results = engine.search(&query, Sort { key: SortKey::Name, descending: false }, &|| false).unwrap();
                assert_eq!(engine.rows(&mut results, 0, 10).0.len(), 1);
                assert!(flit_archive::members(&archive).unwrap().is_empty());
            }
        });
        println!("round={round} live_delta={live} peak_delta={peak}");
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

#[test]
#[ignore]
fn preview_io_probe() {
    let _guard = crate::IO_PROBE.lock().unwrap();
    let dir = temp();
    for i in 0..256 {
        std::fs::write(dir.0.join(format!("report{i:04}.txt")), []).unwrap();
    }
    let folder_req = req(&dir, "", false);
    let load_folder = || folder(&folder_req).unwrap();
    assert_eq!(load_folder().files, 256);
    let (calls, size) = crate::allocations::count(load_folder);
    println!("folder calls={calls} bytes={size}");
    for n in [200, 65536, 200000] {
        std::fs::write(dir.0.join("probe.txt"), vec![b'x'; n]).unwrap();
        let mut q = req(&dir, "probe.txt", false);
        q.kind = Kind::Source;
        let load_source = || load(&mut Fake, &q).unwrap();
        assert!(matches!(load_source(), PreviewData::Doc(_)));
        let (data, calls, size, _, _) = crate::allocations::sample(load_source);
        assert!(matches!(data, PreviewData::Doc(doc) if doc.text.len() == n.min(preview::TEXT_CHARS)));
        println!("source {n} calls={calls} bytes={size}");
    }
}

#[test]
fn inspector_source_bypasses_renderers_and_bounds_compressed_svg() {
    use std::io::Write;
    let d = temp();
    for (name, input, highlighted) in [("a.md", "## **bold**", false), ("a.csv", "name,\"quoted\"", false), ("a.rtf", r"{\rtf1\ansi Hello}", false), ("a.fb2", "<FictionBook/>", true), ("a.svg", "<svg/>", true)] {
        std::fs::write(d.0.join(name), input).unwrap();
        let mut q = req(&d, name, false);
        q.kind = Kind::Source;
        let Some(PreviewData::Doc(doc)) = load(&mut Fake, &q) else { panic!("{name}") };
        assert_eq!(doc.text, input);
        assert!(doc.tables.is_empty() && doc.runs.iter().all(|r| !r.bold), "{name}");
        assert_eq!(doc.runs.iter().any(|r| r.tone != preview::Tone::Plain), highlighted, "{name}");
        q.cancel.set(q.gen + 1);
        assert!(load(&mut Fake, &q).is_none());
    }
    let mut zipped = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    zipped.write_all(b"<svg>").unwrap();
    zipped.write_all(&vec![b'a'; TEXT_BYTES * 3]).unwrap();
    let path = d.0.join("a.svgz");
    std::fs::write(&path, zipped.finish().unwrap()).unwrap();
    let mut q = req(&d, "a.svgz", false);
    q.kind = Kind::Source;
    assert!(matches!(load(&mut Fake, &q), Some(PreviewData::Doc(d)) if d.truncated && d.text.starts_with("<svg>") && d.text.len() == preview::TEXT_CHARS));
    std::fs::write(path, b"\x1f\x8bgarbage").unwrap();
    assert!(matches!(load(&mut Fake, &q), Some(PreviewData::Basic { note: Some(Note::Message(_)), .. })));
}

#[test]
fn source_limits_plain_files_and_rejects_binary_data_within_the_prefix() {
    let d = temp();
    let path = d.0.join("report.txt");
    let mut bytes = vec![b'x'; TEXT_BYTES + 32];
    bytes[TEXT_BYTES..].fill(0);
    std::fs::write(&path, &bytes).unwrap();
    let mut q = req(&d, "report.txt", false);
    q.kind = Kind::Source;
    assert!(matches!(load(&mut Fake, &q), Some(PreviewData::Doc(doc)) if doc.truncated && doc.text.len() == preview::TEXT_CHARS));
    std::fs::write(path, [0, 1, 0, 2, 0, 3]).unwrap();
    assert!(matches!(load(&mut Fake, &q), Some(PreviewData::Basic { note: Some(Note::Message(_)), .. })));
}

#[test]
fn pretty_formats_structured_files_and_preserves_mixed_xml_content() {
    let d = temp();
    for (name, input, part) in [
        ("data.json", r#"{"b":123456789012345678901,"a":[1,2],"a":3}"#, r#"  "b": 123456789012345678901,"#),
        ("data.yaml", "list:\n -  a\n -   b\n", "  - a\n  - b"),
        ("data.toml", "count=3 # keep\nnames=[1,2]\n", "count = 3 # keep\nnames = [1, 2]"),
        ("data.xml", "<root><mixed>a <em>b</em> c</mixed><empty/></root>", "  <mixed>a <em>b</em> c</mixed>\n  <empty/>"),
    ] {
        let file = d.0.join(name);
        std::fs::write(&file, input).unwrap();
        assert!(super::pretty::format_file(&file).unwrap().contains(part), "{name}");
        assert_eq!(std::fs::read_to_string(file).unwrap(), input);
    }
    let file = d.0.join("encoded.json");
    let source = r#"{"file":"пример"}"#;
    let utf8 = [b"\xef\xbb\xbf".as_slice(), source.as_bytes()].concat();
    let utf16 = [0xff, 0xfe].into_iter().chain(source.encode_utf16().flat_map(u16::to_le_bytes)).collect::<Vec<_>>();
    for bytes in [utf8, utf16] {
        std::fs::write(&file, bytes).unwrap();
        assert_eq!(super::pretty::format_file(&file).unwrap(), "{\n  \"file\": \"пример\"\n}\n");
    }
}

#[test]
fn pretty_refuses_invalid_formats_and_files_over_its_read_limit() {
    let d = temp();
    for (name, input) in [("bad.json", "[1,"), ("bad.yaml", "items: ["), ("bad.toml", "items = ["), ("bad.xml", "<a><b></a>")] {
        let p = d.0.join(name);
        std::fs::write(&p, input).unwrap();
        assert_eq!(super::pretty::format_file(&p), Err(preview::PrettyError::Invalid), "{name}");
    }
    let p = d.0.join("big.json");
    std::fs::File::create(&p).unwrap().set_len(preview::PRETTY_FILE_LIMIT + 1).unwrap();
    assert_eq!(super::pretty::format_file(&p), Err(preview::PrettyError::TooLarge));
}

#[test]
fn svg_renders_shapes_but_never_loads_a_local_image_href() {
    let d = temp();
    let outside = d.0.join("outside.svg");
    std::fs::write(&outside, r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="red"/></svg>"#).unwrap();
    let source = d.0.join("source.svg");
    let href = quick_xml::escape::escape(outside.to_string_lossy());
    std::fs::write(&source, format!(r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="32" height="32"><image xlink:href="{href}" width="32" height="32"/><rect width="4" height="4" fill="lime"/></svg>"#)).unwrap();
    let image = super::svg::render_file(&source, 32).unwrap();
    assert_eq!((image.width, image.height), (32, 32));
    assert_eq!(&image.rgba[..4], &[0, 255, 0, 255]);
    assert_eq!(&image.rgba[(16 * 32 + 16) * 4..][..4], &[0, 0, 0, 0]);
}

#[test]
fn svg_refuses_an_oversized_source_and_caps_the_raster_dimensions() {
    let d = temp();
    let source = d.0.join("source.svg");
    std::fs::write(&source, r#"<svg xmlns="http://www.w3.org/2000/svg" width="10000" height="1000"><rect width="10000" height="1000"/></svg>"#).unwrap();
    let image = super::svg::render_file(&source, 200).unwrap();
    assert_eq!((image.width, image.height), (200, 20));
    std::fs::write(&source, r#"<svg xmlns="http://www.w3.org/2000/svg" width="2082" height="100"><rect width="2082" height="100"/></svg>"#).unwrap();
    assert_eq!(super::svg::render_file(&source, 1600).unwrap().width, 1600);
    std::fs::File::options().write(true).open(&source).unwrap().set_len(3 << 20).unwrap();
    assert!(super::svg::render_file(&source, 200).is_none());
}

#[test]
fn review_svg_rasterizes_a_small_icon_at_each_requested_size() {
    let d = temp();
    let path = d.0.join("icon.svg");
    std::fs::write(&path, r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="8"><rect width="16" height="8" fill="red"/></svg>"#).unwrap();
    for (px, expected) in [(256, (256, 128)), (1024, (1024, 512)), (u32::MAX, (1600, 800))] {
        let image = super::svg::render_file(&path, px).unwrap();
        assert_eq!((image.width, image.height), expected);
        assert_eq!(&image.rgba[image.rgba.len() - 4..], &[255, 0, 0, 255]);
    }
}

#[test]
fn review_svg_gzip_enforces_the_expanded_limit_and_loads_fonts() {
    use std::io::Write;
    let d = temp();
    let path = d.0.join("drawing.svgz");
    let compress = |svg: &[u8]| {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(svg).unwrap();
        let bytes = encoder.finish().unwrap();
        assert!(bytes.len() < 2 << 20);
        std::fs::write(&path, bytes).unwrap();
    };
    let mut svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="32"><rect width="2" height="2" fill="red"/>"#.to_vec();
    svg.resize(16 << 20, b' ');
    svg.extend_from_slice(b"</svg>");
    compress(&svg);
    assert!(super::svg::render_file(&path, 80).is_none());
    svg.truncate((16 << 20) - b"</svg>".len());
    svg.extend_from_slice(b"</svg>");
    compress(&svg);
    assert!(super::svg::render_file(&path, 80).is_some());

    let text = br#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="32"><text x="2" y="28" font-size="26">Flit</text></svg>"#;
    let plain = d.0.join("drawing.svg");
    std::fs::write(&plain, text).unwrap();
    compress(text);
    let rendered = super::svg::render_file(&plain, 80).unwrap();
    assert!(rendered.rgba.as_chunks::<4>().0.iter().any(|p| p[3] != 0));
    assert_eq!(super::svg::render_file(&path, 80).unwrap().rgba, rendered.rgba);
    std::fs::write(&path, b"\x1f\x8b\x08").unwrap();
    assert!(super::svg::render_file(&path, 80).is_none());
}

#[cfg(windows)]
#[test]
fn review_svg_worker_job_enforces_a_per_process_memory_limit() {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{JobObjectExtendedLimitInformation, QueryInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_PROCESS_MEMORY};

    let bytes = 256 << 20;
    let job = super::child::memory_job(bytes).unwrap();
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    unsafe {
        QueryInformationJobObject(Some(HANDLE(job.as_raw_handle())), JobObjectExtendedLimitInformation, (&raw mut info).cast(), size_of_val(&info) as u32, None).unwrap();
    }
    assert_eq!(info.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOB_OBJECT_LIMIT_PROCESS_MEMORY);
    assert_eq!(info.ProcessMemoryLimit, bytes);
}

#[cfg(target_os = "linux")]
#[test]
fn review_svg_worker_limits_its_linux_address_space_before_exec() {
    let mut child = std::process::Command::new("sh");
    child.args(["-c", "ulimit -v"]);
    let bytes = 256 << 20;
    super::child::limit_address_space(&mut child, bytes);
    let output = child.output().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8(output.stdout).unwrap().trim().parse::<usize>().unwrap() <= bytes / 1024);
}

#[test]
fn review_raw_inspector_falls_back_to_the_windows_image_decoder_for_regular_files() {
    let d = temp();
    let path = d.0.join("fallback.dng");
    std::fs::write(&path, b"no embedded JPEG").unwrap();
    let result = load(&mut Fake, &req(&d, "fallback.dng", false));
    if cfg!(windows) {
        assert!(matches!(result, Some(PreviewData::Image(image)) if image.rgba == [0, 0, 255, 255]));
    } else {
        assert!(matches!(result, Some(PreviewData::Basic { poster: None, .. })));
    }
    std::fs::write(d.0.join("unsupported.dng"), b"no embedded JPEG").unwrap();
    assert!(matches!(load(&mut Fake, &req(&d, "unsupported.dng", false)), Some(PreviewData::Basic { poster: None, .. })));
    std::fs::remove_file(path).unwrap();
    assert!(matches!(load(&mut Fake, &req(&d, "fallback.dng", false)), Some(PreviewData::Basic { poster: None, .. })));
}

#[test]
fn raw_preview_reads_the_embedded_jpeg_at_its_tiff_offset() {
    use std::io::{Seek, SeekFrom, Write};
    let d = temp();
    let path = d.0.join("photo.DNG");
    let jpeg = include_bytes!("fixtures/raw-preview.jpg");
    let offset = 32 << 20;
    let mut file = std::fs::File::create(&path).unwrap();
    file.write_all(&raw_ifd(offset, jpeg.len() as u32, 0)).unwrap();
    file.seek(SeekFrom::Start(u64::from(offset))).unwrap();
    file.write_all(jpeg).unwrap();
    drop(file);
    let Some(PreviewData::Image(b)) = load(&mut Fake, &req(&d, "photo.DNG", false)) else {
        panic!("the embedded JPEG should be previewed");
    };
    assert_eq!((b.width, b.height, b.rgba.len()), (16, 8, 512));
    assert!(b.rgba[2] > b.rgba[1] && b.rgba[1] > b.rgba[0] && b.rgba[3] == 255);
}

#[test]
fn review_raw_thumbnail_uses_the_smallest_adequate_jpeg_and_inspector_uses_the_largest() {
    use flit_core::ui::IconKind;
    let d = temp();
    let small = include_bytes!("fixtures/raw-preview.jpg");
    let large = include_bytes!("fixtures/raw-preview-large.jpg");
    let small_at = 68;
    let large_at = small_at + small.len() as u32;
    let mut data = raw_ifd(small_at, small.len() as u32, 38);
    data.extend_from_slice(&raw_ifd(large_at, large.len() as u32, 0)[8..]);
    data.extend_from_slice(small);
    data.extend_from_slice(large);
    std::fs::write(d.0.join("camera.dng"), data).unwrap();
    let mut request = req(&d, "camera.dng", false);
    let mut thumb = IconRequest { key: 1, kind: IconKind::Thumbnail, path: request.path.clone(), size: 16, gen: 1, row: 0 };
    let small_image = thumbnail(&mut Fake, &thumb, || true).unwrap();
    assert!(small_image.rgba[2] > small_image.rgba[0]);
    thumb.size = 256;
    let large_image = thumbnail(&mut Fake, &thumb, || true).unwrap();
    assert_eq!((large_image.width, large_image.height), (256, 128));
    assert!(large_image.rgba[0] > large_image.rgba[2]);
    thumb.size = 512;
    assert_eq!(thumbnail(&mut Fake, &thumb, || true).unwrap().width, 320);
    request.px = 16;
    assert!(matches!(load(&mut Fake, &request), Some(PreviewData::Image(b)) if b.rgba[0] > b.rgba[2]));
}

#[test]
fn raw_preview_rejects_truncated_cyclic_and_out_of_range_tiff_catalogs() {
    use std::io::Cursor;
    let mut huge = raw_ifd(38, 512, 0);
    huge[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    for bytes in [raw_ifd(38, 512, 0)[..22].to_vec(), raw_ifd(38, 512, 8), raw_ifd(u32::MAX, u32::MAX, 0), huge] {
        let result = super::raw::locations(&mut Cursor::new(&bytes), bytes.len() as u64, || true);
        assert!(result.is_none_or(|(_, candidates)| candidates.is_empty()));
    }
}

fn raw_ifd(jpeg_at: u32, jpeg_len: u32, next: u32) -> Vec<u8> {
    let mut bytes = b"II\x2a\x00\x08\x00\x00\x00\x02\x00".to_vec();
    for (tag, value) in [(513u16, jpeg_at), (514, jpeg_len)] {
        bytes.extend_from_slice(&tag.to_le_bytes());
        bytes.extend_from_slice(&4u16.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes.extend_from_slice(&next.to_le_bytes());
    bytes
}

#[test]
fn loads_by_kind_within_limits() {
    let d = temp();
    std::fs::write(d.0.join("a.rs"), "fn main() {}\n").unwrap();
    std::fs::write(d.0.join("big.txt"), "x".repeat(200_000)).unwrap();
    std::fs::write(d.0.join("notes.cfg"), "key = value\n").unwrap();
    std::fs::write(d.0.join("blob.bin"), [0u8, 1, 2, 3, 0, 9]).unwrap();
    std::fs::write(d.0.join("fake.ts"), [0x47u8, 0, 0, 0x10]).unwrap();
    std::fs::write(d.0.join("doc.docx"), "PK").unwrap();
    std::fs::create_dir(d.0.join("sub")).unwrap();
    let mut s = Fake;
    assert!(matches!(load(&mut s, &req(&d, "a.rs", false)), Some(PreviewData::Doc(doc)) if doc.text.starts_with("fn main")));
    match load(&mut s, &req(&d, "big.txt", false)) {
        Some(PreviewData::Doc(doc)) => assert!(doc.truncated && doc.text.len() == preview::TEXT_CHARS),
        _ => panic!("big text"),
    }
    assert!(matches!(load(&mut s, &req(&d, "notes.cfg", false)), Some(PreviewData::Doc(_))));
    assert!(matches!(load(&mut s, &req(&d, "blob.bin", false)), Some(PreviewData::Doc(doc)) if doc.encoding == "HEX"));
    assert!(matches!(load(&mut s, &req(&d, "fake.ts", false)), Some(PreviewData::Doc(doc)) if doc.encoding == "HEX"), "binary data without a shell poster is shown in hex");
    assert!(matches!(load(&mut s, &req(&d, "doc.docx", false)), Some(PreviewData::Handler(h)) if h == "{handler}"));
    assert!(matches!(load(&mut s, &req(&d, "a.rs", true)), Some(PreviewData::Props(p)) if p.is_empty()));
    match load(&mut s, &req(&d, "", false)) {
        Some(PreviewData::Folder(f)) => assert_eq!((f.dirs, f.files, f.complete), (1, 6, true)),
        _ => panic!("folder summary"),
    }
    let stale = req(&d, "a.rs", false);
    stale.cancel.set(8);
    assert!(load(&mut s, &stale).is_none());
}

#[test]
fn archive_preview_uses_basic_details_for_time_size_and_password_limits() {
    use parse_process::Error;
    let d = temp();
    let req = req(&d, "archive.7z", false);
    let mut shell = Fake;
    assert!(matches!(archive_preview(&mut shell, &req, Err(Error::TooLarge)), Some(PreviewData::Basic { note: Some(Note::TooLarge), .. })));
    for error in [Error::TimedOut, Error::PasswordRequired] {
        assert!(matches!(archive_preview(&mut shell, &req, Err(error)), Some(PreviewData::Basic { note: None, .. })));
    }
    let response = |names: &[u8]| [parse_process::ARCHIVE_HEADER, names].concat();
    for broken in [Err(Error::Failed), Ok(response(&[255, b'\n'])), Ok(response(b"truncated")), Ok(b"unframed\n".to_vec())] {
        assert!(matches!(archive_preview(&mut shell, &req, broken), Some(PreviewData::Basic { note: Some(Note::Message(_)), .. })));
    }
    assert!(archive_preview(&mut shell, &req, Err(Error::Cancelled)).is_none());
    let row = preview::ArchiveRow { name: "sample.txt".into(), dir: false, size: Some(12), mode: None };
    let archive = preview::ArchivePreview { format: flit_core::archive::Format::SevenZ, packed: 64, unpacked: Some(12), rows: vec![row], truncated: false };
    let mut data = postcard::to_allocvec(&archive).unwrap();
    assert!(matches!(archive_preview(&mut shell, &req, Ok(response(&data))), Some(PreviewData::Doc(doc)) if doc.text == "sample.txt" && doc.archive.as_deref() == Some(&archive)));
    data.push(0);
    assert!(matches!(archive_preview(&mut shell, &req, Ok(response(&data))), Some(PreviewData::Basic { note: Some(Note::Message(_)), .. })));
}

#[test]
fn jpeg_dimensions_can_follow_the_short_image_signature() {
    let dir = temp();
    let jpeg = include_bytes!("fixtures/raw-preview.jpg");
    std::fs::write(dir.0.join("photo.jpg"), jpeg).unwrap();
    let request = req(&dir, "photo.jpg", false);
    let signature = input::signature(&request.path, true);
    assert!(flit_fileinfo::picture::dimensions(&signature).is_none());
    let expected = flit_fileinfo::picture::dimensions(jpeg).unwrap();
    assert_eq!(input::dimensions(&request.path, &signature), Some(expected));
}

#[test]
fn rich_picture_facts_use_original_header_and_obey_cancellation() {
    use flit_core::i18n::S;
    let d = temp();
    std::fs::write(d.0.join("photo.png"), b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x10\0\0\0\x08\0\x08\x06\0\0\0").unwrap();
    let r = req(&d, "photo.png", false);
    let Some(PreviewData::Facts { groups, .. }) = facts(&mut Fake, &r) else { panic!() };
    let find = |key: S| groups.iter().flat_map(|group| &group.rows).find(|(k, _)| k == key.t()).map(|r| r.1.as_str());
    assert_eq!(find(S::DetailsColumnDimensions), Some("4096 × 2048"));
    assert_eq!(find(S::PreviewSummaryDepth), Some("32"));
    r.cancel.set(0);
    assert!(facts(&mut Fake, &r).is_none());
}

#[test]
fn structured_files_use_the_worker_and_highlighted_originals() {
    let dir = temp();
    for ext in ["json", "JSONC", "json5", "geojson", "webmanifest", "har", "ipynb", "jsonl", "ndjson", "HTML", "htm", "xhtml", "shtml"] {
        let name = format!("sample.{ext}");
        let html = preview::is_html(ext.as_bytes());
        let input = if html { "<h1>Title</h1>" } else { r#"{"k":true}"# };
        std::fs::write(dir.0.join(&name), input).unwrap();
        let mut request = req(&dir, &name, false);
        assert!(preview::has_source(request.kind, ext.as_bytes()));
        match load(&mut Fake, &request) {
            Some(PreviewData::Doc(d)) if html => assert_eq!(d.paras[0].block, preview::Block::Heading(1)),
            Some(PreviewData::Json(tree)) if !html => assert!(tree.data.nodes.len() >= 2),
            _ => panic!("{name}"),
        }
        request.kind = Kind::Source;
        let Some(PreviewData::Doc(d)) = load(&mut Fake, &request) else { panic!("{name}") };
        assert_eq!(d.text, input);
        assert!(d.runs.iter().any(|r| r.tone != preview::Tone::Plain));
        request.cancel.set(8);
        assert!(load(&mut Fake, &request).is_none());
    }
    for ext in [b"mht".as_slice(), b"mhtml", b"xml", b"rs"] {
        assert!(!preview::has_source(preview::kind(ext), ext));
    }
}

#[test]
fn json_fallback_limits_and_uses_the_error_position_after_the_text_cutoff() {
    let dir = temp();
    let path = dir.0.join("data.json");
    std::fs::write(&path, format!("[123,{}\n  ?]", " ".repeat(TEXT_BYTES))).unwrap();
    let request = req(&dir, "data.json", false);
    let Some(PreviewData::Doc(doc)) = load(&mut Fake, &request) else { panic!() };
    assert_eq!(doc.json_error, Some(preview::json::Error::Invalid { line: 2, column: 3 }));
    assert!(doc.truncated && doc.runs.iter().any(|r| r.tone == preview::Tone::Number));
    std::fs::OpenOptions::new().write(true).open(path).unwrap().set_len(preview::PRETTY_FILE_LIMIT + 1).unwrap();
    let Some(PreviewData::Doc(doc)) = load(&mut Fake, &request) else { panic!() };
    assert_eq!(doc.json_error, Some(preview::json::Error::TooLarge));
    assert!(doc.text.len() <= preview::TEXT_CHARS);
}

#[cfg(windows)]
#[test]
#[ignore = "needs FLIT_PREVIEW_SAMPLES, a folder of sample files"]
fn every_sample_file_gets_a_preview() {
    use flit_platform::ShellPlatform;
    let root = std::path::PathBuf::from(std::env::var("FLIT_PREVIEW_SAMPLES").unwrap());
    let mut shell = <crate::P as ShellPlatform>::Shell::new().unwrap();
    let mut files: Vec<_> = walk(&root);
    files.sort();
    let mut weak = Vec::new();
    for p in files {
        let path = FsPath::parse(p.to_str().unwrap()).unwrap();
        let size = std::fs::metadata(&p).map_or(0, |m| m.len());
        let cancel = GenToken::default();
        cancel.set(7);
        let kind = preview::kind_of(path.file_name());
        let req = PreviewRequest { gen: 7, cancel, path, kind, size, details: false, px: 512, style: Default::default() };
        let shown = match load(&mut shell, &req) {
            Some(PreviewData::Doc(d)) => format!("doc mono={} html={} archive={} lines={}", d.mono, d.html.is_some(), d.archive.is_some(), d.paras.len()),
            Some(PreviewData::Json(_)) => "json".into(),
            Some(PreviewData::Image(b)) => format!("image {}x{}", b.width, b.height),
            Some(PreviewData::Pdf(_)) => "pdf".into(),
            Some(PreviewData::Media { video, poster }) => format!("media video={video} poster={}", poster.is_some()),
            Some(PreviewData::Handler(c)) => format!("handler {c}"),
            Some(PreviewData::Basic { poster, note }) => format!("basic poster={} note={note:?}", poster.is_some()),
            Some(PreviewData::Folder(_)) => "folder".into(),
            other => format!("{:?}", other.is_some()),
        };
        if shown.starts_with("basic") || shown.starts_with("doc mono=false html=false archive=false") || shown.starts_with("false") {
            weak.push(p.display().to_string());
        }
        println!("{:<60} {kind:?} -> {shown}", p.strip_prefix(&root).unwrap().display());
    }
    println!("weak: {}", weak.len());
}

#[cfg(windows)]
fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(dir).unwrap().flatten().flat_map(|e| if e.path().is_dir() { walk(&e.path()) } else { vec![e.path()] }).collect()
}

#[test]
fn unknown_files_show_json_as_a_tree_other_text_as_text_and_binary_data_in_hex() {
    let dir = temp();
    std::fs::write(dir.0.join("sample.map"), br#"{"version": 3, "file": "sample.js", "sources": ["sample.ts"], "names": [], "mappings": ""}"#).unwrap();
    std::fs::write(dir.0.join("linker.map"), b" Start         Length     Name\n 0001:00000000 00001000H .text\n").unwrap();
    std::fs::write(dir.0.join("broken.map"), b"{ not json at all").unwrap();
    std::fs::write(dir.0.join("quake.map"), b"{\n\"classname\" \"worldspawn\"\n( 0 0 0 ) ( 1 0 0 ) ( 0 1 0 ) base/floor 0 0 0 1 1\n}\n").unwrap();
    std::fs::write(dir.0.join("big.map"), " 0001:00000000       ?main@@YAHXZ             00401000 f   main.obj\n".repeat(12_000)).unwrap();
    std::fs::write(dir.0.join("tiles.map"), [0u8, 1, 2, 3, 0, 0, 7, 9].repeat(64)).unwrap();
    assert!(matches!(load(&mut Fake, &req(&dir, "sample.map", false)), Some(PreviewData::Json(_))));
    for name in ["linker.map", "broken.map", "quake.map"] {
        assert!(matches!(load(&mut Fake, &req(&dir, name, false)), Some(PreviewData::Doc(d)) if d.mono && !d.truncated), "{name}");
    }
    assert!(std::fs::metadata(dir.0.join("big.map")).unwrap().len() > preview::SNIFF_LIMIT);
    assert!(matches!(load(&mut Fake, &req(&dir, "big.map", false)), Some(PreviewData::Doc(d)) if d.mono && d.truncated), "a large text map shows its beginning");
    assert!(matches!(load(&mut Fake, &req(&dir, "tiles.map", false)), Some(PreviewData::Doc(d)) if d.encoding == "HEX"), "a binary map is shown in hex, not as text");
}

#[test]
fn unknown_binary_data_is_shown_in_hex_but_programs_keep_their_details() {
    let dir = temp();
    let data: Vec<u8> = (0..=255u8).cycle().take(5000).collect();
    std::fs::write(dir.0.join("sample.bin"), &data).unwrap();
    std::fs::write(dir.0.join("tool.dat"), [b"MZ".as_slice(), &[0; 200]].concat()).unwrap();
    let Some(PreviewData::Doc(d)) = load(&mut Fake, &req(&dir, "sample.bin", false)) else { panic!("hex view") };
    assert!(d.mono && d.truncated && d.encoding == "HEX");
    assert_eq!(d.paras.len(), preview::HEX_ROWS);
    assert!(d.text.starts_with("00000000  00 01 02 03 04 05 06 07  08 09 0A 0B 0C 0D 0E 0F  ................"), "{}", &d.text[..90]);
    assert!(d.text.chars().count() <= preview::TEXT_CHARS);
    assert!(matches!(load(&mut Fake, &req(&dir, "tool.dat", false)), Some(PreviewData::Basic { .. })));
}

#[test]
fn mail_and_notebooks_are_rendered_and_their_source_stays_one_click_away() {
    let dir = temp();
    std::fs::write(dir.0.join("letter.eml"), b"From: a@example.invalid\nSubject: Hello\n\nBody text.\n").unwrap();
    std::fs::write(dir.0.join("lab.ipynb"), br##"{"cells": [{"cell_type": "markdown", "source": "# Results"}], "metadata": {}}"##).unwrap();
    std::fs::write(dir.0.join("odd.ipynb"), br#"{"not": "a notebook"}"#).unwrap();
    let Some(PreviewData::Doc(mail)) = load(&mut Fake, &req(&dir, "letter.eml", false)) else { panic!("mail") };
    assert!(mail.text.contains("Hello") && mail.text.contains("Body text.") && !mail.text.contains("Subject: Hello\n"), "{}", mail.text);
    let Some(PreviewData::Doc(notebook)) = load(&mut Fake, &req(&dir, "lab.ipynb", false)) else { panic!("notebook") };
    assert_eq!(notebook.text, "Results");
    assert!(matches!(load(&mut Fake, &req(&dir, "odd.ipynb", false)), Some(PreviewData::Json(_))));
    let source = PreviewRequest { kind: Kind::Source, ..req(&dir, "lab.ipynb", false) };
    assert!(matches!(load(&mut Fake, &source), Some(PreviewData::Json(_) | PreviewData::Doc(_))));
    let source = PreviewRequest { kind: Kind::Source, ..req(&dir, "letter.eml", false) };
    assert!(matches!(load(&mut Fake, &source), Some(PreviewData::Doc(d)) if d.text.starts_with("From: a@example.invalid")));
}

#[test]
fn files_that_cannot_be_read_get_an_answer_unless_the_request_is_stale() {
    let dir = temp();
    for name in ["gone.txt", "gone.md", "gone.rs", "gone.rtf", "gone.eml", "gone.unknown", "gone.json", "gone.html"] {
        let request = req(&dir, name, false);
        assert!(matches!(load(&mut Fake, &request), Some(PreviewData::Basic { poster: None, note: Some(Note::Message(_)) })), "{name}");
        request.cancel.set(8);
        assert!(load(&mut Fake, &request).is_none(), "{name}");
    }
}
