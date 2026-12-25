use crate::{colors, comments, layers};
use serde_json::json;

fn metadata(bad_dependency: bool) -> layers::Metadata {
    let names = ["flit-core", "flit-gen", "xtask", "flit-proto", "flit-sign", "flit-search", "flit-platform", "flit-archive", "flit-fileinfo", "flit-platform-linux", "flit-platform-windows", "flit-platform-linux-gui", "flit", "flit-indexd"];
    let mut members = names.to_vec();
    if bad_dependency {
        members.push("flit-unregistered");
    }
    let packages: Vec<_> = members
        .iter()
        .map(|&name| {
            let dependency = match (name, bad_dependency) {
                ("flit-proto", false) => Some("flit-core"),
                ("flit-core", true) => Some("flit-proto"),
                _ => None,
            };
            let deps: Vec<_> = dependency.into_iter().map(|dep| json!({"name":dep, "rename":"alias", "path":format!("/repo/{dep}")})).collect();
            json!({"id":name, "name":name, "manifest_path":format!("/repo/{name}/Cargo.toml"), "dependencies":deps})
        })
        .collect();
    serde_json::from_value(json!({"packages":packages, "workspace_members":members, "resolve":{"nodes":[]}})).unwrap()
}

#[test]
fn workspace_accepts_lower_layers_and_rejects_higher_and_unknown_crates() {
    let mut problems = Vec::new();
    layers::check(&metadata(false), &mut problems);
    assert!(problems.is_empty(), "{problems:?}");
    layers::check(&metadata(true), &mut problems);
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(problems.iter().any(|p| p.contains("flit-core (layer 0) depends on flit-proto (layer 1)")));
    assert!(problems.iter().any(|p| p.contains("Unregistered workspace crate: flit-unregistered")));
}

#[test]
fn color_check_distinguishes_theme_literals_and_protocol_constants() {
    let source = r##"
const MASK: u32 = 0xFF00_0000;
fn draw(user_color: u32, dark: bool) {
    let _ = Color::rgb(user_color & 0xFF_FFFF);
    let _ = Color(user_color | 0xFF00_0000);
    let _ = Editor::Color(0);
    let _ = "Color::rgb(0x123456)";
    let _ = render::Color::rgba(
        0x0011_22FF,
    );
    let _ = Color::rgb(if dark { 0 } else { user_color });
    let _ = "#ff00ff";
    let _ = Color(255);
}
const BADGE_COLOR: [u8; 4] = [3, 4, 5, 255];
fn drag(user_color: u32) {
    let _ = WindowAux::new().background_pixel(0xf4f4f4);
    let _ = vec![Ink::rgb(0xffffff), Ink(user_color)];
}
use flit_core::render::{Color as Ink, Rect};
"##;
    assert_eq!(colors::lines(source).unwrap(), [8, 11, 12, 13, 15, 17, 18]);
}

#[test]
fn comment_check_reports_whole_line_comments_and_ignores_strings_and_shebangs() {
    let found = |extension: &str, source: &str| comments::lines(source, comments::markers(extension).unwrap());
    assert_eq!(found("rs", "// a\nlet url = \"https://site\";\n    /// b\n\t/* c */\nlet s = \"// d\";\n#[test]\n//! e\n"), [1, 3, 4, 7]);
    assert_eq!(found("hlsl", "float a;\r\n  // b\r\n#define C 1\r\n"), [2]);
    assert_eq!(found("yml", "# a\nname: x\n  # b\ncolor: \"#fff\"\n"), [1, 3]);
    assert_eq!(found("sh", "#!/bin/sh\n# b\necho $#\ncat <<E\n#!/bin/sh\nE\n"), [2]);
    assert_eq!(found("ps1", "<# a #>\n$b = 1\n"), [1]);
    assert!(comments::markers("md").is_none());
}

#[test]
fn comment_check_covers_new_files_and_leaves_ignored_and_deleted_ones_alone() {
    let root = std::env::temp_dir().join(format!("flit-xtask-comments-{}", std::process::id()));
    std::fs::create_dir_all(root.join("ignored")).unwrap();
    let git = |args: &[&str]| assert!(std::process::Command::new("git").current_dir(&root).args(args).status().unwrap().success());
    git(&["init", "--quiet"]);
    for (name, text) in [(".gitignore", &b"ignored/\n"[..]), ("ignored/a.py", b"# a\n"), ("deleted.rs", b"// a\n"), ("tracked.rs", b"fn a() {}\n// b\n"), ("new.sh", b"\xff\n# b\n")] {
        std::fs::write(root.join(name), text).unwrap();
    }
    git(&["add", "--intent-to-add", "deleted.rs", "tracked.rs"]);
    std::fs::remove_file(root.join("deleted.rs")).unwrap();
    let mut problems = Vec::new();
    comments::check(&root, &mut problems).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    problems.sort();
    assert_eq!(problems, ["new.sh:2: comments are not allowed", "tracked.rs:2: comments are not allowed"]);
}
