use super::*;
use flit_core::ui::IconKind;

#[test]
fn queued_content_requests_follow_exact_visible_keys_even_without_a_generation() {
    let visible = Visible::default();
    let req = IconRequest { key: 7, kind: IconKind::Content, path: flit_core::FsPath::parse("/tmp/image").unwrap(), size: 16, gen: 0, row: 0 };
    assert!(!visible.wants(&req));
    *visible.content.lock().unwrap() = vec![7];
    assert!(visible.wants(&req));
    assert!(!Visible::default().wants(&req), "another window has its own visibility");
    *visible.content.lock().unwrap() = vec![9];
    assert!(!visible.wants(&req), "scrolling away cancels a queued gen=0 search or column request");
    assert!(visible.wants(&IconRequest { kind: IconKind::Type, ..req }));
}

#[derive(Default)]
struct Folders {
    prepared: Vec<Vec<u64>>,
    drawn: Vec<u64>,
}

impl Shell for Folders {
    const BATCHES_FOLDER_ICONS: bool = true;
    fn new() -> Result<Self, PlatformError> {
        Ok(Folders::default())
    }
    fn icon(&mut self, req: &IconRequest) -> Option<flit_core::ui::Bitmap> {
        self.drawn.push(req.key);
        req.key.is_multiple_of(2).then(|| flit_core::ui::Bitmap { width: 1, height: 1, rgba: vec![0; 4] })
    }
    fn prepare_icons(&mut self, reqs: &[IconRequest]) {
        self.prepared.push(reqs.iter().map(|r| r.key).collect());
    }
    fn type_name(&mut self, _: &[u8]) -> Option<String> {
        None
    }
    fn open(&mut self, _: &FsPath) -> Result<(), PlatformError> {
        Ok(())
    }
}

struct Plain;

impl Shell for Plain {
    fn new() -> Result<Self, PlatformError> {
        Ok(Plain)
    }
    fn icon(&mut self, _: &IconRequest) -> Option<flit_core::ui::Bitmap> {
        None
    }
    fn type_name(&mut self, _: &[u8]) -> Option<String> {
        None
    }
    fn open(&mut self, _: &FsPath) -> Result<(), PlatformError> {
        Ok(())
    }
}

fn folder(key: u64, row: u32) -> IconRequest {
    IconRequest { key, kind: IconKind::CustomFolder, path: flit_core::FsPath::parse(&format!("/home/ann/d{key}")).unwrap(), size: 32, gen: 5, row }
}

#[test]
fn visible_folder_icons_are_prepared_together_and_scrolled_away_ones_are_skipped() {
    let visible = Visible::default();
    visible.pane.store((5, 0, 9));
    let mut shell = Folders::default();
    let reqs = vec![folder(2, 1), folder(3, 2), folder(4, 50), folder(6, 9)];
    let done = batch_icons(&mut shell, 7, reqs, &visible);
    assert_eq!(shell.prepared, vec![vec![2, 3, 6]], "one preparation for the visible folders only");
    assert_eq!(shell.drawn, vec![2, 3, 6]);
    let results: Vec<(u64, &str)> = done
        .iter()
        .map(|d| match d {
            Done::Icon { window: 7, req, result } => (
                req.key,
                match result {
                    IconResult::Ready(_) => "ready",
                    IconResult::Failed => "failed",
                    IconResult::Skipped => "skipped",
                    IconResult::Shared(..) => "shared",
                },
            ),
            _ => panic!("only icon results"),
        })
        .collect();
    assert_eq!(results.len(), 4, "every request gets an answer so none stays pending");
    for want in [(2, "ready"), (3, "failed"), (4, "skipped"), (6, "ready")] {
        assert!(results.contains(&want), "{want:?} in {results:?}");
    }
    let mut idle = Folders::default();
    let done = batch_icons(&mut idle, 7, vec![folder(8, 70)], &visible);
    assert!(idle.prepared.is_empty() && idle.drawn.is_empty());
    assert_eq!(done.len(), 1);
}

#[test]
fn folder_icon_batches_hold_at_most_a_hundred_and_only_platforms_that_ask_batch() {
    let sizes = |n: u64| folder_batches((0..n).map(|k| folder(k, 0)).collect()).iter().map(Vec::len).collect::<Vec<_>>();
    assert_eq!(sizes(0), Vec::<usize>::new());
    assert_eq!(sizes(1), [1]);
    assert_eq!(sizes(100), [100]);
    assert_eq!(sizes(205), [100, 100, 5]);
    assert!(batched::<Folders>(&folder(1, 0)));
    assert!(!batched::<Folders>(&IconRequest { kind: IconKind::Folder, ..folder(1, 0) }));
    assert!(!batched::<Plain>(&folder(1, 0)), "other platforms keep one request per job");
}

struct Typed;

impl Shell for Typed {
    fn new() -> Result<Self, PlatformError> {
        Ok(Typed)
    }
    fn icon(&mut self, _: &IconRequest) -> Option<flit_core::ui::Bitmap> {
        Some(flit_core::ui::Bitmap { width: 1, height: 1, rgba: vec![1; 4] })
    }
    fn shared_icon(&mut self, req: &IconRequest) -> (Option<flit_core::ui::Bitmap>, Option<u64>) {
        (self.icon(req), (req.kind == IconKind::Content).then_some(42))
    }
    fn preview_image(&mut self, path: &FsPath, _: u32) -> Option<flit_core::ui::Bitmap> {
        (path.file_name() == b"flit.png").then(|| flit_core::ui::Bitmap { width: 1, height: 1, rgba: vec![1; 4] })
    }
    fn type_name(&mut self, _: &[u8]) -> Option<String> {
        None
    }
    fn open(&mut self, _: &FsPath) -> Result<(), PlatformError> {
        Ok(())
    }
}

#[test]
fn content_icons_arrive_with_the_type_they_share_and_other_icons_stay_per_key() {
    let content = IconRequest { key: 7, kind: IconKind::Content, path: flit_core::FsPath::parse("/tmp/image").unwrap(), size: 16, gen: 0, row: 0 };
    assert!(matches!(icon_result(&mut Typed, &content), IconResult::Shared(42, _)));
    assert!(matches!(icon_result(&mut Typed, &IconRequest { kind: IconKind::Type, ..content.clone() }), IconResult::Ready(_)));
    assert!(matches!(icon_result(&mut Plain, &content), IconResult::Failed));
}

#[test]
fn action_icon_requires_a_file_and_a_decodable_picture_even_when_the_shell_has_a_generic_icon() {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = |name| FsPath::parse(source.join(name).to_str().unwrap()).unwrap();
    assert!(action_icon_valid(&mut Typed, &path("../../assets/icon/hicolor/16x16/apps/flit.png")));
    assert!(!action_icon_valid(&mut Typed, &path("test/golden/windows/conflict-dark.png")));
    assert!(!action_icon_valid(&mut Typed, &path("test/golden/windows/flit.png")));
    assert!(!action_icon_valid(&mut Typed, &path("Cargo.toml")));
    assert!(!action_icon_valid(&mut Typed, &path("test/golden")));
}

#[test]
fn action_icon_validates_container_headers_before_using_the_shell_icon() {
    let dir = crate::find::tests::Scratch::new("action-icons", &["icons/"]);
    let icons = dir.0.join("icons");
    let check = |name, bytes: &[u8]| {
        let file = icons.join(name);
        std::fs::write(&file, bytes).unwrap();
        let valid = action_icon_valid(&mut Typed, &FsPath::parse(file.to_str().unwrap()).unwrap());
        std::fs::remove_file(file).unwrap();
        valid
    };
    for extension in ["exe", "DLL", "cpl", "icl", "lnk", "msc"] {
        assert!(!check(format!("bad.{extension}"), b"plain text"));
    }
    let mut executable = vec![0; 320];
    executable[..2].copy_from_slice(b"MZ");
    executable[60..64].copy_from_slice(&128_u32.to_le_bytes());
    executable[128..132].copy_from_slice(b"PE\0\0");
    assert!(check("program.exe".into(), &executable));
    executable[128..132].copy_from_slice(b"NE\0\0");
    assert!(check("library.ICL".into(), &executable));
    let icon = include_bytes!("../../../assets/icon/flit.ico");
    assert!(check("images.icl".into(), icon));
    assert!(!check("truncated.icl".into(), &icon[..22]));
    let mut link = [0; 76];
    link[..20].copy_from_slice(&[0x4c, 0, 0, 0, 1, 0x14, 2, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
    assert!(check("shortcut.lnk".into(), &link));
    link[11] = 4;
    assert!(!check("invalid.lnk".into(), &link));
    let msc: Vec<_> = "\u{feff}<?xml version=\"1.0\"?><MMC_ConsoleFile/>".encode_utf16().flat_map(u16::to_le_bytes).collect();
    assert!(check("console.msc".into(), &msc));
    assert!(!check("other.msc".into(), b"<outer><MMC_ConsoleFile/></outer>"));
}
