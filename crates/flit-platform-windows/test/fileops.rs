use super::*;
use flit_core::provider::{Conflict, Failure, OpCtl, Recover, Resolve};
use flit_platform::{Shell, CANCELLED};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        Self::under(&crate::test_temp(), tag)
    }
    fn under(root: &Path, tag: &str) -> Self {
        let dir = root.join(format!("flit-ops-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn path(&self, rel: &str) -> FsPath {
        FsPath::parse(self.0.join(rel).to_str().unwrap()).unwrap()
    }
    fn file(&self, rel: &str, body: &str) -> FsPath {
        std::fs::write(self.0.join(rel), body).unwrap();
        self.path(rel)
    }
    fn assert_no_stages(&self, rel: &str) {
        assert!(!std::fs::read_dir(self.0.join(rel)).unwrap().any(|entry| {
            let name = entry.unwrap().file_name();
            flit_platform::pending::is_stage_name(name.to_string_lossy().as_bytes())
        }));
    }
    fn has(&self, rel: &str) -> bool {
        self.0.join(rel).exists()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn info_file(recycled: &FsPath) -> String {
    let name = String::from_utf8_lossy(recycled.file_name()).replacen("$R", "$I", 1);
    recycled.parent().unwrap().join(name.as_bytes()).display().into_owned()
}

fn names(items: &[(FsPath, FsPath)]) -> Vec<String> {
    items.iter().map(|(_, to)| String::from_utf8_lossy(to.file_name()).into_owned()).collect()
}

fn run(sh: &mut ShellCom, op: &FileOp) -> OpOutcome {
    sh.file_op(op, &Job::detached(Resolve::KeepBoth))
}

struct UnavailableRecycle;

impl Recycle for UnavailableRecycle {
    fn direct(&self, _: &FsPath) -> Option<FsPath> {
        None
    }

    fn shell(&self, _: &FsPath, _: &Job) -> Result<FsPath, PlatformError> {
        panic!("native file operations must not call the Shell recycler")
    }
}

fn run_native(op: &FileOp, job: &Job) -> engine::Outcome {
    engine::run_with_recycler(op, job, &UnavailableRecycle)
}

fn read(t: &TempDir, rel: &str) -> String {
    std::fs::read_to_string(t.0.join(rel)).unwrap()
}

type Asked = Arc<Mutex<Vec<Conflict>>>;

#[test]
fn native_hard_links_share_content_and_have_two_directory_entries() {
    let t = TempDir::new("w10-hard");
    let source = t.file("source.txt", "shared");
    std::fs::create_dir(t.0.join("out")).unwrap();
    let op = FileOp::LinkAs { items: vec![source], dest: t.path("out"), kind: flit_core::provider::LinkKind::Hard };
    let out = run(&mut ShellCom::new().unwrap(), &op);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.items.len(), 1);
    assert_eq!(std::fs::read_to_string(std_path(&out.items[0].1)).unwrap(), "shared");
    assert!(matches!(crate::fs::link_info(&out.items[0].1), Some(crate::fs::LinkInfo::Hard(2))));
}

#[test]
fn native_junctions_open_the_target_and_deleting_them_preserves_the_target() {
    let t = TempDir::new("w10-junction");
    std::fs::create_dir(t.0.join("source")).unwrap();
    t.file("source\\keep.txt", "keep");
    std::fs::create_dir(t.0.join("out")).unwrap();
    let mut shell = ShellCom::new().unwrap();
    let op = FileOp::LinkAs { items: vec![t.path("source")], dest: t.path("out"), kind: flit_core::provider::LinkKind::Junction };
    let out = run(&mut shell, &op);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.items.len(), 1);
    let junction = &out.items[0].1;
    assert!(matches!(crate::fs::link_info(junction), Some(crate::fs::LinkInfo::Junction(_))));
    assert_eq!(std::fs::read_to_string(std_path(&junction.join(b"keep.txt"))).unwrap(), "keep");
    let deleted = run(&mut shell, &FileOp::Delete(vec![junction.clone()]));
    assert!(deleted.error.is_none(), "{:?}", deleted.error);
    assert_eq!(read(&t, "source\\keep.txt"), "keep");
}

#[test]
fn native_links_reject_invalid_targets_and_honor_cancellation() {
    let t = TempDir::new("w10-invalid");
    let source = t.file("file.txt", "keep");
    std::fs::create_dir(t.0.join("out")).unwrap();
    let mut shell = ShellCom::new().unwrap();
    let op = FileOp::LinkAs { items: vec![source], dest: t.path("out"), kind: flit_core::provider::LinkKind::Junction };
    let out = run(&mut shell, &op);
    assert!(out.error.is_some());
    assert!(out.items.is_empty());
    assert_eq!(std::fs::read_dir(t.0.join("out")).unwrap().count(), 0);
    let op = FileOp::LinkAs { items: vec![t.path("file.txt")], dest: t.path("out"), kind: flit_core::provider::LinkKind::Hard };
    let ctl = OpCtl::new(Some(Resolve::KeepBoth));
    ctl.cancel();
    let out = shell.file_op(&op, &Job::new(ctl, Box::new(|_| {}), Box::new(|_| {})));
    assert!(out.error.is_some());
    assert!(out.items.is_empty());
    assert_eq!(std::fs::read_dir(t.0.join("out")).unwrap().count(), 0);
}

#[test]
fn native_symbolic_links_point_to_files_and_directories_or_explain_missing_privileges() {
    let t = TempDir::new("w10-symbolic");
    t.file("file.txt", "content");
    std::fs::create_dir(t.0.join("folder")).unwrap();
    t.file("folder\\nested.txt", "nested");
    std::fs::create_dir(t.0.join("out")).unwrap();
    let mut shell = ShellCom::new().unwrap();
    for name in ["file.txt", "folder"] {
        let op = FileOp::LinkAs { items: vec![t.path(name)], dest: t.path("out"), kind: flit_core::provider::LinkKind::Symbolic };
        let out = run(&mut shell, &op);
        if let Some(error) = out.error {
            assert_eq!(error.code, windows::Win32::Foundation::ERROR_PRIVILEGE_NOT_HELD.0 as i64);
            assert!(error.message.contains(S::ErrorsEngineSymlinkPrivilege.en()));
            assert!(out.items.is_empty());
        } else {
            assert_eq!(out.items.len(), 1);
            let link = &out.items[0].1;
            assert!(matches!(crate::fs::link_info(link), Some(crate::fs::LinkInfo::Symbolic(_))));
            let file = if name == "folder" { link.join(b"nested.txt") } else { link.clone() };
            assert_eq!(std::fs::read_to_string(std_path(&file)).unwrap(), if name == "folder" { "nested" } else { "content" });
        }
    }
    assert!(!std::fs::read_dir(t.0.join("out")).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().contains("flit-partial")));
}

#[test]
fn native_link_conflicts_skip_keep_both_or_replace_without_changing_the_source() {
    let t = TempDir::new("w10-conflicts");
    let source = t.file("source.txt", "source");
    std::fs::create_dir(t.0.join("out")).unwrap();
    let destination = t.file("out\\Link to source.txt", "original");
    let mut shell = ShellCom::new().unwrap();
    let op = FileOp::LinkAs { items: vec![source.clone()], dest: t.path("out"), kind: flit_core::provider::LinkKind::Hard };
    let skipped = shell.file_op(&op, &Job::detached(Resolve::Skip));
    assert!(skipped.error.is_none() && skipped.items.is_empty());
    assert_eq!(std::fs::read_to_string(std_path(&destination)).unwrap(), "original");
    let kept = shell.file_op(&op, &Job::detached(Resolve::KeepBoth));
    assert!(kept.error.is_none());
    assert_eq!(names(&kept.items), ["Link to source (2).txt"]);
    assert_eq!(std::fs::read_to_string(std_path(&destination)).unwrap(), "original");
    let replaced = shell.file_op(&op, &Job::detached(Resolve::Replace));
    assert!(replaced.error.is_none());
    assert_eq!(replaced.items, [(source.clone(), destination.clone())]);
    assert_eq!(std::fs::read_to_string(std_path(&destination)).unwrap(), "source");
    assert_eq!(std::fs::read_to_string(std_path(&source)).unwrap(), "source");
    let ctl = OpCtl::new(None);
    let cancel = ctl.clone();
    let job = Job::new(ctl, Box::new(|_| {}), Box::new(move |_| cancel.cancel()));
    let cancelled = shell.file_op(&op, &job);
    assert!(cancelled.error.is_some() && cancelled.items.is_empty());
    assert_eq!(std::fs::read_to_string(std_path(&destination)).unwrap(), "source");
}

#[test]
fn native_link_menu_eligibility_checks_types_and_real_volume_ids() {
    let t = TempDir::new("w10-choices");
    let file = t.file("file.txt", "source");
    std::fs::create_dir(t.0.join("folder")).unwrap();
    std::fs::create_dir(t.0.join("out")).unwrap();
    let mut shell = ShellCom::new().unwrap();
    assert_eq!(shell.link_choices(Some(std::slice::from_ref(&file)), &t.path("out")).0, [true, true, false, true]);
    assert_eq!(shell.link_choices(Some(&[t.path("folder")]), &t.path("out")).0, [true, true, true, false]);
    assert_eq!(shell.link_choices(Some(&[file.clone(), t.path("folder")]), &t.path("out")).0, [true, true, false, false]);
    assert_eq!(shell.link_choices(Some(&[t.path("missing")]), &t.path("out")).0, [false; 4]);
    assert_eq!(shell.link_choices(Some(std::slice::from_ref(&file)), &file).0, [false; 4]);
    let exe = std::env::current_exe().unwrap();
    let other = TempDir::under(exe.parent().unwrap(), "w10-other-volume");
    if !crate::links::choices(std::slice::from_ref(&file), &other.path("")).0[3] {
        assert_eq!(shell.link_choices(Some(&[file]), &other.path("")).0, [true, true, false, false]);
        assert_eq!(shell.link_choices(Some(&[t.path("folder")]), &other.path("")).0, [true, true, false, false]);
    }
}

#[test]
fn links_to_drive_roots_keep_valid_names_and_folder_shortcut_replace_preserves_its_name() {
    let t = TempDir::new("w10-root");
    std::fs::create_dir(t.0.join("out")).unwrap();
    let root = FsPath::parse_bytes(t.path("").root_bytes()).unwrap();
    assert!(engine::link_stat(&root).is_some_and(|m| m.attrs & attr::DIR != 0));
    assert!(engine::stat(&root).is_none());
    let mut shell = ShellCom::new().unwrap();
    for kind in [flit_core::provider::LinkKind::Shortcut, flit_core::provider::LinkKind::Junction, flit_core::provider::LinkKind::Symbolic] {
        let op = if kind == flit_core::provider::LinkKind::Shortcut { FileOp::Link { items: vec![root.clone()], dest: t.path("out") } } else { FileOp::LinkAs { items: vec![root.clone()], dest: t.path("out"), kind } };
        let out = run(&mut shell, &op);
        if let Some(error) = out.error {
            assert_eq!(kind, flit_core::provider::LinkKind::Symbolic);
            assert_eq!(error.code, windows::Win32::Foundation::ERROR_PRIVILEGE_NOT_HELD.0 as i64);
        } else {
            assert_eq!(out.items.len(), 1);
            assert!(!out.items[0].1.file_name().iter().any(|c| *c == b':' || *c == b'\\'));
            if kind == flit_core::provider::LinkKind::Shortcut {
                let replaced = shell.file_op(&op, &Job::detached(Resolve::Replace));
                assert!(replaced.error.is_none());
                assert_eq!(replaced.items, out.items);
            } else {
                let deleted = run(&mut shell, &FileOp::Delete(vec![out.items[0].1.clone()]));
                assert!(deleted.error.is_none());
            }
        }
    }
    let source = t.file("source.txt", "source");
    let marker = t.file("out\\reserved.lnk", "preexisting marker");
    assert!(crate::links::create(flit_core::provider::LinkKind::Shortcut, &source, &marker).is_err());
    assert_eq!(std::fs::read_to_string(std_path(&marker)).unwrap(), "preexisting marker");
}

fn answering(answers: &[(Resolve, bool)]) -> (Job, Asked) {
    let ctl = OpCtl::new(None);
    let left = Mutex::new(answers.to_vec());
    let asked: Asked = Arc::default();
    let (seen, answer) = (asked.clone(), ctl.clone());
    let conflict = move |c: Conflict| {
        seen.lock().unwrap().push(c);
        let mut left = left.lock().unwrap();
        match left.is_empty() {
            true => answer.cancel(),
            false => {
                let (choice, all) = left.remove(0);
                answer.answer(choice, all);
            }
        }
    };
    (Job::new(ctl, Box::new(|_| {}), Box::new(conflict)), asked)
}

fn other_volume(tag: &str) -> Option<TempDir> {
    let other = TempDir::under(&Path::new(env!("CARGO_MANIFEST_DIR")).join(r"..\..\target"), tag);
    let temp = crate::test_temp();
    if temp.components().next() == other.0.components().next() {
        eprintln!("skipped: {} and {} share a volume", temp.display(), other.0.display());
        return None;
    }
    Some(other)
}

#[test]
fn copy_move_rename_new_folder_and_link_report_their_results() {
    let t = TempDir::new("basic");
    let mut sh = ShellCom::new().unwrap();
    let a = t.file("a.txt", "alpha");
    std::fs::create_dir(t.0.join("sub")).unwrap();

    let out = run(&mut sh, &FileOp::Copy { items: vec![a.clone()], dest: t.path("sub") });
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.items, vec![(a.clone(), t.path(r"sub/a.txt"))]);
    assert_eq!(std::fs::read_to_string(t.0.join(r"sub/a.txt")).unwrap(), "alpha");

    let out = run(&mut sh, &FileOp::Copy { items: vec![a.clone()], dest: t.path("") });
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.items.len(), 1);
    assert_ne!(out.items[0].1, a, "a copy into the same folder gets a new name");
    assert!(Path::new(&*out.items[0].1.display()).exists());

    let out = run(&mut sh, &FileOp::Rename { item: a.clone(), name: b"b.txt".to_vec() });
    assert_eq!((out.error.is_none(), out.items), (true, vec![(a.clone(), t.path("b.txt"))]));
    assert!(t.has("b.txt") && !t.has("a.txt"));

    let out = run(&mut sh, &FileOp::NewFolder { dir: t.path(""), name: b"New folder".to_vec() });
    assert_eq!(names(&out.items), ["New folder"]);
    let out = run(&mut sh, &FileOp::NewFolder { dir: t.path(""), name: b"New folder".to_vec() });
    assert_eq!(names(&out.items), ["New folder (2)"], "a taken name is renamed instead of failing");

    let out = run(&mut sh, &FileOp::Move { items: vec![t.path("b.txt")], dest: t.path("New folder") });
    assert_eq!(out.items, vec![(t.path("b.txt"), t.path(r"New folder\b.txt"))]);
    let out = run(&mut sh, &FileOp::MoveTo(vec![(t.path(r"New folder\b.txt"), t.path("a.txt"))]));
    assert_eq!(out.items, vec![(t.path(r"New folder\b.txt"), t.path("a.txt"))]);
    assert!(t.has("a.txt") && !t.has(r"New folder\b.txt"));

    let out = run(&mut sh, &FileOp::Link { items: vec![t.path("a.txt")], dest: t.path("sub") });
    assert_eq!(names(&out.items), ["Link to a.txt.lnk"]);
    let out = run(&mut sh, &FileOp::Link { items: vec![t.path("a.txt")], dest: t.path("sub") });
    assert_eq!(names(&out.items), ["Link to a.txt (2).lnk"]);
}

#[test]
fn new_files_come_from_templates_and_streams_attach_to_files() {
    let t = TempDir::new("newfile");
    let mut sh = ShellCom::new().unwrap();
    let source = t.file("source.docx", "template body");
    std::fs::File::options().write(true).open(t.0.join("source.docx")).unwrap().set_modified(std::time::SystemTime::UNIX_EPOCH).unwrap();
    let new = |name: &str, template| FileOp::NewFile { dir: t.path(""), name: name.as_bytes().to_vec(), template };
    let out = run(&mut sh, &new("New Text Document.txt", Template::Empty));
    assert_eq!((out.error.is_none(), names(&out.items)), (true, vec!["New Text Document.txt".to_owned()]));
    assert_eq!(std::fs::metadata(t.0.join("New Text Document.txt")).unwrap().len(), 0);
    let out = run(&mut sh, &new("New Text Document.txt", Template::Empty));
    assert_eq!(names(&out.items), ["New Text Document (2).txt"], "a taken name is renamed instead of overwritten");
    run(&mut sh, &new("New.zip", Template::Data(vec![0x50, 0x4B, 5, 6])));
    assert_eq!(std::fs::read(t.0.join("New.zip")).unwrap(), [0x50, 0x4B, 5, 6]);
    let out = run(&mut sh, &new("New.docx", Template::Copy(source.clone())));
    assert_eq!(out.items, vec![(t.path("New.docx"), t.path("New.docx"))]);
    assert_eq!(std::fs::read_to_string(t.0.join("New.docx")).unwrap(), "template body");
    let modified = std::fs::metadata(t.0.join("New.docx")).unwrap().modified().unwrap();
    assert!(modified.elapsed().unwrap() < std::time::Duration::from_secs(600), "a copied template is dated now");
    let taken = new("New.docx", Template::Empty);
    assert_eq!(direct(&taken), (Vec::new(), Some(taken.clone())));
    assert_eq!(std::fs::read_to_string(t.0.join("New.docx")).unwrap(), "template body");

    let a = t.file("a.txt", "main");
    let out = run(&mut sh, &FileOp::NewStream { item: a.clone(), name: b"meta".to_vec() });
    assert_eq!((out.error.is_none(), out.items), (true, vec![(a.clone(), a.clone())]));
    assert!(std::fs::metadata(format!("{}:meta", t.0.join("a.txt").display())).is_ok());
    assert_eq!(std::fs::read_to_string(t.0.join("a.txt")).unwrap(), "main");
    let again = run(&mut sh, &FileOp::NewStream { item: a, name: b"meta".to_vec() });
    assert!(again.items.is_empty() && again.error.unwrap().message.starts_with("Cannot create the stream"));

    let out = run(&mut sh, &FileOp::Link { items: vec![t.path("missing.txt")], dest: t.path("") });
    assert!(out.items.is_empty() && out.error.unwrap().message.ends_with("does not exist"));
}

#[test]
fn a_folder_icon_lands_in_desktop_ini_and_the_shell_draws_it() {
    use flit_core::ui::{IconKind, IconRequest};
    use std::os::windows::fs::MetadataExt;
    use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM};
    let t = TempDir::new("folder-icon");
    std::fs::create_dir(t.0.join("photos")).unwrap();
    let (folder, icon) = (t.path("photos"), FsPath::parse(r"C:\Windows\System32\shell32.dll").unwrap());
    let mut sh = ShellCom::new().unwrap();
    let out = run(&mut sh, &FileOp::FolderIcon { folder: folder.clone(), icon: Some(icon.clone()), index: 15 });
    assert_eq!((out.error.map(|e| e.message), out.items), (None, vec![(folder.clone(), icon)]));
    assert!(crate::shell::desktop_ini(&folder).unwrap().icon);
    let attrs = std::fs::metadata(t.0.join("photos")).unwrap().file_attributes();
    assert_ne!(attrs & (FILE_ATTRIBUTE_READONLY.0 | FILE_ATTRIBUTE_SYSTEM.0), 0, "Explorer reads desktop.ini only in read-only or system folders");
    let req = IconRequest { key: 1, kind: IconKind::CustomFolder, path: folder.clone(), size: 32, gen: 0, row: 0 };
    let custom = sh.icon(&req);
    assert!(custom.as_ref().is_some_and(|b| b.width > 0 && b.rgba.as_chunks::<4>().0.iter().any(|p| p[3] != 0)));
    let display = folder.display();
    let (letter, rest) = display.split_once(":\\").unwrap();
    let through_wsl = FsPath::parse(&format!(r"\\wsl.localhost\NoSuchDistro\mnt\{}\{rest}", letter.to_ascii_lowercase())).unwrap();
    let plain = sh.icon(&IconRequest { kind: IconKind::Folder, ..req.clone() });
    let via_wsl = sh.icon(&IconRequest { path: through_wsl, ..req.clone() });
    assert_ne!(custom.as_ref().map(|b| &b.rgba), plain.as_ref().map(|b| &b.rgba), "the custom icon differs from the plain folder");
    assert_eq!(via_wsl.map(|b| b.rgba), custom.map(|b| b.rgba), "a WSL path onto a Windows drive shows the Windows icon");
    let out = run(&mut sh, &FileOp::FolderIcon { folder: folder.clone(), icon: None, index: 0 });
    assert_eq!((out.error.map(|e| e.message), out.items), (None, vec![(folder.clone(), folder.clone())]));
    assert!(!crate::shell::desktop_ini(&folder).is_some_and(|d| d.icon), "restoring the default icon removes it from desktop.ini");
}

#[test]
fn unaddressable_names_are_refused_before_the_shell_sees_them() {
    let t = TempDir::new("refuse");
    let mut sh = ShellCom::new().unwrap();
    let a = t.file("a.txt", "x");
    let out = run(&mut sh, &FileOp::Rename { item: a.clone(), name: b"b.".to_vec() });
    assert!(out.error.is_some() && out.items.is_empty());
    let out = run(&mut sh, &FileOp::Copy { items: vec![t.path("trailing.")], dest: t.path("") });
    assert!(out.error.unwrap().message.contains("dot or a space"));
    assert!(t.has("a.txt"));
}

#[test]
fn trash_reports_the_recycled_item_and_restore_brings_it_back() {
    let t = TempDir::new("trash");
    let mut sh = ShellCom::new().unwrap();
    let a = t.file("victim.txt", "keep me");
    let out = run(&mut sh, &FileOp::Trash(vec![a.clone()]));
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.items.len(), 1);
    let (from, recycled) = out.items[0].clone();
    assert_eq!(from, a);
    assert!(!t.has("victim.txt"));
    if recycled == a {
        return;
    }
    let restored = run(&mut sh, &FileOp::Restore(vec![(recycled.clone(), a.clone())]));
    if !t.has("victim.txt") {
        let _ = std::fs::remove_file(&*recycled.display());
        let _ = std::fs::remove_file(info_file(&recycled));
        panic!("restore failed: {:?}", restored.error);
    }
    assert!(restored.error.is_none(), "{:?}", restored.error);
    assert_eq!(restored.items, vec![(recycled.clone(), a.clone())]);
    assert_eq!(std::fs::read_to_string(t.0.join("victim.txt")).unwrap(), "keep me");
    assert!(unsafe { recycled_items(std::slice::from_ref(&recycled)) }.unwrap()[0].is_none(), "the Recycle Bin no longer lists the item");
    assert!(!Path::new(&info_file(&recycled)).exists(), "the direct restore drops the $I file");
}

#[test]
fn restore_into_a_missing_folder_falls_back_to_the_recycle_bin_verb() {
    let t = TempDir::new("restore-gone");
    let mut sh = ShellCom::new().unwrap();
    std::fs::create_dir(t.0.join("sub")).unwrap();
    let a = t.file(r"sub\victim.txt", "keep me");
    let out = run(&mut sh, &FileOp::Trash(vec![a.clone()]));
    assert!(out.error.is_none(), "{:?}", out.error);
    let recycled = out.items[0].1.clone();
    if recycled == a {
        return;
    }
    std::fs::remove_dir(t.0.join("sub")).unwrap();
    let pair = (recycled.clone(), a.clone());
    assert_eq!(direct(&FileOp::Restore(vec![pair.clone()])), (Vec::new(), Some(FileOp::Restore(vec![pair.clone()]))));
    let restored = run(&mut sh, &FileOp::Restore(vec![pair.clone()]));
    let _ = std::fs::remove_file(info_file(&recycled));
    if !t.has(r"sub\victim.txt") {
        let _ = std::fs::remove_file(&*recycled.display());
        panic!("restore failed: {:?}", restored.error);
    }
    assert_eq!((restored.error.is_none(), restored.items), (true, vec![pair]));
}

#[test]
fn the_quiet_budget_counts_entries_and_bytes() {
    let t = TempDir::new("budget");
    std::fs::create_dir(t.0.join("few")).unwrap();
    (0..3).for_each(|i| drop(t.file(&format!(r"few\{i}"), "x")));
    let small_set = vec![t.file("a.txt", "a"), t.path("few")];
    let budget = || (QUIET_ENTRIES, QUIET_BYTES);
    assert!(small_set.iter().all(|p| small(p, false, &mut budget())));
    assert!(!small(&t.path("few"), true, &mut budget()), "folders are not plain files");
    assert!(quiet(&FileOp::Trash(small_set)) && quiet(&FileOp::NewFolder { dir: t.path(""), name: b"x".to_vec() }));
    std::fs::File::create(t.0.join("big")).unwrap().set_len(QUIET_BYTES + 1).unwrap();
    assert!(!quiet(&FileOp::Trash(vec![t.path("big")])));
    std::fs::create_dir(t.0.join("many")).unwrap();
    (0..QUIET_ENTRIES).for_each(|i| drop(t.file(&format!(r"many\{i}"), "")));
    assert!(!quiet(&FileOp::Copy { items: vec![t.path("many")], dest: t.path("few") }));
    assert!(!quiet(&FileOp::Trash(vec![t.path("missing")])));
}

#[test]
fn permanent_deletion_neither_recycles_nor_skips_the_windows_confirmation() {
    let t = TempDir::new("flags");
    let a = t.file("a.txt", "x");
    let delete = flags(&FileOp::Delete(vec![a.clone()]));
    assert_eq!(delete.0 & (FOF_ALLOWUNDO.0 | FOFX_RECYCLEONDELETE.0 | FOF_NOCONFIRMATION.0), 0);
    assert_ne!(flags(&FileOp::Trash(vec![a.clone()])).0 & FOFX_RECYCLEONDELETE.0, 0);
    assert_eq!(cancelled(&FileOp::Delete(vec![a])).to_string(), cancelled(&FileOp::EmptyBin).to_string());
}

#[test]
fn no_operation_silences_windows_confirmations_or_errors() {
    let t = TempDir::new("noflags");
    let a = t.file("a.txt", "x");
    for op in [FileOp::Trash(vec![a.clone()]), FileOp::Delete(vec![a.clone()]), FileOp::Copy { items: vec![a.clone()], dest: t.path("") }, FileOp::MoveTo(vec![(a.clone(), t.path("b.txt"))])] {
        assert_eq!(flags(&op).0 & (FOF_NOCONFIRMATION.0 | FOF_NOERRORUI.0), 0, "{op:?}");
    }
    assert_ne!(flags(&FileOp::Trash(vec![a])).0 & FOF_SILENT.0, 0, "Flit draws the progress of a trash operation itself");
}

#[test]
fn a_copy_short_of_space_asks_before_it_fails() {
    let t = TempDir::new("room");
    std::fs::create_dir(t.0.join("dst")).unwrap();
    let (job, asked) = answering(&[(Resolve::Skip, false)]);
    assert!(engine::Engine::new(&job).room(&t.path("dst"), u64::MAX), "copy anyway goes ahead");
    let seen = asked.lock().unwrap().clone();
    assert!(seen.len() == 1 && flit_core::limits::is_short_of_space(&seen[0]) && seen[0].from.size == u64::MAX);
    let (job, _) = answering(&[]);
    assert!(!engine::Engine::new(&job).room(&t.path("dst"), u64::MAX), "cancel stops the copy");
    let (job, asked) = answering(&[]);
    assert!(engine::Engine::new(&job).room(&t.path("dst"), 1) && asked.lock().unwrap().is_empty());
    assert!(engine::volume_file_system(&t.path("dst")).is_some_and(|fs| !fs.is_empty()));
}

#[test]
fn the_native_copy_applies_preflight_choices_to_nested_conflicts() {
    let t = TempDir::new("preflight");
    for dir in [r"src\tree", r"out\tree"] {
        std::fs::create_dir_all(t.0.join(dir)).unwrap();
    }
    t.file(r"src\tree\same.txt", "incoming");
    t.file(r"src\tree\new.txt", "new");
    t.file(r"out\tree\same.txt", "existing");
    let op = FileOp::Copy { items: vec![t.path(r"src\tree")], dest: t.path("out") };
    let ctl = OpCtl::default();
    let expected = [t.path(r"out\tree"), t.path(r"out\tree\same.txt")];
    let asked = Arc::new(Mutex::new(Vec::<Conflict>::new()));
    let shown = Arc::new(Mutex::new(Vec::<Conflict>::new()));
    let (on_ask, on_review, late, answer) = (asked.clone(), shown.clone(), ctl.clone(), ctl.clone());
    let job = Job::asking_with_conflicts(
        ctl,
        Box::new(|_| {}),
        Box::new(move |conflict| {
            on_ask.lock().unwrap().push(conflict);
            late.answer(Resolve::Skip, false);
        }),
        Box::new(|_| {}),
        Box::new(move |review| {
            assert_eq!(review.iter().map(|c| c.target.clone()).collect::<Vec<_>>(), expected);
            *on_review.lock().unwrap() = review;
            answer.answer_conflicts(vec![Resolve::Replace, Resolve::Skip]);
        }),
    );
    let out = engine::run(&op, &job);
    assert!(out.error.is_none() && out.rest.is_none(), "{:?}", out.error);
    let asked = asked.lock().unwrap();
    assert!(asked.is_empty(), "preview {:?}; repeated {:?}", shown.lock().unwrap(), *asked);
    assert_eq!(read(&t, r"out\tree\same.txt"), "existing");
    assert_eq!(read(&t, r"out\tree\new.txt"), "new");
}

#[test]
fn copy_speed_limit_paces_the_native_copy() {
    let t = TempDir::new("copy-speed");
    let input = t.file("source.txt", &"x".repeat(300_000));
    std::fs::create_dir(t.0.join("out")).unwrap();
    let job = Job::detached(Resolve::Skip);
    job.ctl().set_copy_limit(1);
    let began = std::time::Instant::now();
    let out = engine::run(&FileOp::Copy { items: vec![input], dest: t.path("out") }, &job);
    assert!(out.error.is_none() && out.rest.is_none());
    assert!(job.ctl().copy_limit_available());
    assert_eq!(std::fs::metadata(t.0.join(r"out\source.txt")).unwrap().len(), 300_000);
    assert!(began.elapsed() >= std::time::Duration::from_millis(175), "the copy finished before its bytes could be transferred at 1 MB/s");
}

#[test]
fn copies_trees_natively_and_names_duplicates_like_explorer() {
    let t = TempDir::new("tree");
    std::fs::create_dir_all(t.0.join(r"src\sub\deep")).unwrap();
    std::fs::create_dir(t.0.join("dst")).unwrap();
    t.file(r"src\a.txt", "a");
    t.file(r"src\sub\deep\c.txt", "c");
    let job = Job::detached(Resolve::Skip);
    let out = run_native(&FileOp::Copy { items: vec![t.path("src")], dest: t.path("dst") }, &job);
    assert!(out.error.is_none() && out.rest.is_none(), "{:?}", out.error);
    assert_eq!(out.items, vec![(t.path("src"), t.path(r"dst\src"))], "a new folder is one undo item");
    assert_eq!((read(&t, r"dst\src\a.txt"), read(&t, r"dst\src\sub\deep\c.txt")), ("a".into(), "c".into()));
    assert!(t.has(r"src\sub\deep\c.txt"));
    let p = job.progress();
    assert_eq!((p.total_items, p.items, p.total_bytes, p.bytes), (5, 5, 2, 2));

    let mut sh = ShellCom::new().unwrap();
    let a = t.path(r"src\a.txt");
    assert_eq!(names(&run(&mut sh, &FileOp::Copy { items: vec![a.clone()], dest: t.path("src") }).items), ["a - Copy.txt"]);
    assert_eq!(names(&run(&mut sh, &FileOp::Copy { items: vec![a], dest: t.path("src") }).items), ["a - Copy (2).txt"]);
    assert_eq!(names(&run(&mut sh, &FileOp::Copy { items: vec![t.path(r"src\sub")], dest: t.path("src") }).items), ["sub - Copy"]);

    let into_itself = run(&mut sh, &FileOp::Copy { items: vec![t.path("src")], dest: t.path(r"src\sub") });
    assert!(into_itself.items.is_empty() && into_itself.error.unwrap().message.contains("inside the source folder"));
    assert!(!t.has(r"src\sub\src"));

    let mut engine = engine::Engine::new(&job);
    assert!(engine.room(&t.path("dst"), 1) && !engine.room(&t.path("dst"), u64::MAX), "a copy larger than the free space is refused before it starts");
}

#[test]
fn conflicts_keep_both_replace_or_skip_and_never_touch_unchosen_items() {
    let t = TempDir::new("conflict");
    std::fs::create_dir_all(t.0.join("src")).unwrap();
    std::fs::create_dir_all(t.0.join("dst")).unwrap();
    let items: Vec<FsPath> = ["x.txt", "y.txt", "z.txt"].iter().map(|n| t.file(&format!(r"src\{n}"), "new")).collect();
    ["x.txt", "y.txt", "z.txt"].iter().for_each(|n| drop(t.file(&format!(r"dst\{n}"), "old!")));
    let (job, asked) = answering(&[(Resolve::KeepBoth, false), (Resolve::Replace, false), (Resolve::Skip, false)]);
    let out = run_native(&FileOp::Copy { items: items.clone(), dest: t.path("dst") }, &job);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.items, vec![(items[0].clone(), t.path(r"dst\x (2).txt")), (items[1].clone(), t.path(r"dst\y.txt"))]);
    assert_eq!([read(&t, r"dst\x.txt"), read(&t, r"dst\x (2).txt"), read(&t, r"dst\y.txt"), read(&t, r"dst\z.txt")], ["old!", "new", "new", "old!"]);
    let seen = asked.lock().unwrap().clone();
    assert_eq!(seen.len(), 3);
    assert_eq!((seen[0].source.clone(), seen[0].target.clone(), seen[0].from.size, seen[0].to.size), (items[0].clone(), t.path(r"dst\x.txt"), 3, 4));
    t.assert_no_stages("dst");

    let (job, asked) = answering(&[(Resolve::Skip, true)]);
    let out = run_native(&FileOp::Copy { items: items.clone(), dest: t.path("dst") }, &job);
    assert_eq!((out.items.len(), asked.lock().unwrap().len(), out.error.is_none()), (0, 1, true), "the answer applies to all remaining conflicts");

    let mut ro = std::fs::metadata(t.0.join(r"dst\z.txt")).unwrap().permissions();
    ro.set_readonly(true);
    std::fs::set_permissions(t.0.join(r"dst\z.txt"), ro).unwrap();
    let out = run_native(&FileOp::Copy { items: vec![items[2].clone()], dest: t.path("dst") }, &Job::detached(Resolve::Replace));
    assert_eq!((out.items.len(), read(&t, r"dst\z.txt")), (1, "new".into()), "{:?}", out.error);
}

#[test]
fn replace_older_and_skip_identical_decide_each_file_of_a_merged_folder() {
    let t = TempDir::new("older");
    std::fs::create_dir_all(t.0.join(r"src\f")).unwrap();
    std::fs::create_dir_all(t.0.join(r"dst\f")).unwrap();
    let at = |rel: &str, body: &str, hours: u64| {
        t.file(rel, body);
        let f = std::fs::File::options().write(true).open(t.0.join(rel)).unwrap();
        f.set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + hours * 3600)).unwrap();
    };
    at(r"src\f\newer", "new", 2);
    at(r"dst\f\newer", "old!", 1);
    at(r"src\f\older", "new", 1);
    at(r"dst\f\older", "old!", 2);
    at(r"src\f\same", "same", 1);
    at(r"dst\f\same", "same", 1);
    let copy = FileOp::Copy { items: vec![t.path(r"src\f")], dest: t.path("dst") };
    let (job, asked) = answering(&[(Resolve::ReplaceOlder, true)]);
    let out = run_native(&copy, &job);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(asked.lock().unwrap().len(), 1, "only the folder is asked about");
    assert_eq!([read(&t, r"dst\f\newer"), read(&t, r"dst\f\older"), read(&t, r"dst\f\same")], ["new", "old!", "same"]);

    at(r"dst\f\newer", "old!", 1);
    let (job, asked) = answering(&[(Resolve::SkipSame, true), (Resolve::KeepBoth, false), (Resolve::KeepBoth, false)]);
    let out = run_native(&copy, &job);
    assert!(out.error.is_none(), "{:?}", out.error);
    let targets: Vec<String> = asked.lock().unwrap().iter().map(|c| String::from_utf8_lossy(c.target.file_name()).into_owned()).collect();
    assert_eq!(targets, ["f", "newer", "older"], "the identical file is skipped without a question");
    assert!(t.has(r"dst\f\newer (2)") && t.has(r"dst\f\older (2)") && !t.has(r"dst\f\same (2)"));
}

#[test]
fn many_small_files_copy_in_parallel_and_still_ask_about_every_conflict_in_order() {
    let t = TempDir::new("quick");
    std::fs::create_dir_all(t.0.join(r"src\tree")).unwrap();
    std::fs::create_dir_all(t.0.join(r"dst\tree")).unwrap();
    let names: Vec<String> = (0..30).map(|k| format!("f{k:02}.txt")).collect();
    let items: Vec<FsPath> = names.iter().map(|n| t.file(&format!(r"src\{n}"), "new")).collect();
    names.iter().for_each(|n| drop(t.file(&format!(r"src\tree\{n}"), "new")));
    for k in [3, 11, 27] {
        drop(t.file(&format!(r"dst\{}", names[k]), "old!"));
        drop(t.file(&format!(r"dst\tree\{}", names[k]), "old!"));
    }
    let (job, asked) = answering(&[(Resolve::Skip, false), (Resolve::Replace, false), (Resolve::KeepBoth, false)]);
    let out = run_native(&FileOp::Copy { items: items.clone(), dest: t.path("dst") }, &job);
    assert!(out.error.is_none(), "{:?}", out.error);
    let targets: Vec<FsPath> = asked.lock().unwrap().iter().map(|c| c.target.clone()).collect();
    assert_eq!(targets, [3, 11, 27].map(|k| t.path(&format!(r"dst\{}", names[k]))));
    assert_eq!(out.items.len(), 29);
    assert_eq!([read(&t, r"dst\f03.txt"), read(&t, r"dst\f11.txt"), read(&t, r"dst\f27.txt"), read(&t, r"dst\f27 (2).txt"), read(&t, r"dst\f00.txt")], ["old!", "new", "old!", "new", "new"]);
    t.assert_no_stages("dst");

    let (job, asked) = answering(&[(Resolve::Replace, false), (Resolve::Skip, true)]);
    let out = run_native(&FileOp::Copy { items: vec![t.path(r"src\tree")], dest: t.path("dst") }, &job);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(asked.lock().unwrap().len(), 2, "the folder, then one file with Skip for all");
    assert_eq!(out.items.len(), 27);
    assert_eq!([read(&t, r"dst\tree\f03.txt"), read(&t, r"dst\tree\f00.txt"), read(&t, r"dst\tree\f29.txt")], ["old!", "new", "new"]);
}

#[test]
fn replacing_a_folder_merges_and_keeps_what_only_the_target_has() {
    let t = TempDir::new("merge");
    std::fs::create_dir_all(t.0.join(r"src\f")).unwrap();
    std::fs::create_dir_all(t.0.join(r"dst\f")).unwrap();
    std::fs::create_dir_all(t.0.join(r"dst\g")).unwrap();
    t.file(r"src\f\a", "new");
    t.file(r"src\f\b", "new");
    t.file(r"src\g", "file");
    t.file(r"dst\f\a", "old");
    t.file(r"dst\f\keep", "old");
    let (job, _) = answering(&[(Resolve::Replace, false), (Resolve::Replace, false), (Resolve::Replace, false)]);
    let out = run_native(&FileOp::Move { items: vec![t.path(r"src\f"), t.path(r"src\g")], dest: t.path("dst") }, &job);
    assert!(out.error.is_none(), "{:?}", out.error);
    let mut items = out.items;
    items.sort_by(|a, b| a.1.as_bytes().cmp(b.1.as_bytes()));
    assert_eq!(items, vec![(t.path(r"src\f\a"), t.path(r"dst\f\a")), (t.path(r"src\f\b"), t.path(r"dst\f\b")), (t.path(r"src\g"), t.path(r"dst\g (2)"))]);
    assert_eq!([read(&t, r"dst\f\a"), read(&t, r"dst\f\b"), read(&t, r"dst\f\keep"), read(&t, r"dst\g (2)")], ["new", "new", "old", "file"]);
    assert!(t.0.join(r"dst\g").is_dir(), "a folder is never replaced by a file");
    assert!(!t.has(r"src\f"), "a fully merged source folder is removed");
}

#[test]
fn moves_across_volumes_delete_a_source_only_after_its_copy() {
    let Some(other) = other_volume("xvol") else { return };
    let t = TempDir::new("xvol");
    std::fs::create_dir_all(t.0.join(r"m\sub")).unwrap();
    t.file(r"m\a.txt", "a");
    t.file(r"m\sub\b.txt", "b");
    let mut sh = ShellCom::new().unwrap();
    let out = run(&mut sh, &FileOp::Move { items: vec![t.path("m")], dest: other.path("") });
    assert_eq!((out.error.is_none(), out.items), (true, vec![(t.path("m"), other.path("m"))]));
    assert!(!t.has("m") && other.has(r"m\sub\b.txt"));

    let held = t.file("held.txt", "held");
    let lock = std::fs::OpenOptions::new().read(true).share_mode(1).open(t.0.join("held.txt")).unwrap();
    let out = run(&mut sh, &FileOp::Move { items: vec![held], dest: other.path("") });
    drop(lock);
    assert!(out.items.is_empty() && out.error.is_some());
    assert!(t.has("held.txt") && !other.has("held.txt"), "a source that cannot be deleted keeps no second copy");
}

#[test]
fn cancelling_leaves_the_remaining_sources_in_place() {
    let Some(other) = other_volume("cancel") else { return };
    let t = TempDir::new("cancel");
    let items: Vec<FsPath> = ["a", "b", "c"].iter().map(|n| t.file(n, n)).collect();
    other.file("b", "old");
    let (job, _) = answering(&[]);
    let out = run_native(&FileOp::Move { items: items.clone(), dest: other.path("") }, &job);
    assert_eq!(out.error.map(|e| e.message), Some(CANCELLED.into()));
    assert_eq!((out.items, out.rest), (vec![(items[0].clone(), other.path("a"))], None));
    assert!(!t.has("a") && t.has("b") && t.has("c") && !other.has("c"));
    assert_eq!(std::fs::read_to_string(other.0.join("b")).unwrap(), "old");
}

#[test]
fn cancelling_a_replacement_after_copy_starts_keeps_the_old_file_and_removes_the_stage() {
    let t = TempDir::new("cancel-replacement");
    std::fs::create_dir(t.0.join("out")).unwrap();
    let source = t.path("big");
    std::fs::File::create(t.0.join("big")).unwrap().set_len(8 << 20).unwrap();
    t.file(r"out\big", "old");
    for existing in [true, false] {
        if !existing {
            std::fs::remove_file(t.0.join(r"out\big")).unwrap();
        }
        let ctl = OpCtl::new(Some(Resolve::Replace));
        let cancel = ctl.clone();
        let job = Job::new(
            ctl,
            Box::new(move |progress| {
                if progress.bytes > 0 {
                    cancel.cancel();
                } else if progress.stage == Stage::Running {
                    std::thread::sleep(std::time::Duration::from_millis(40));
                }
            }),
            Box::new(|_| {}),
        );
        let out = run_native(&FileOp::Copy { items: vec![source.clone()], dest: t.path("out") }, &job);
        assert_eq!(out.error.map(|e| e.message), Some(CANCELLED.into()));
        assert!(job.progress().bytes > 0 && out.items.is_empty());
        assert_eq!(std::fs::metadata(t.0.join("big")).unwrap().len(), 8 << 20);
        if existing {
            assert_eq!(read(&t, r"out\big"), "old");
        } else {
            assert!(!t.has(r"out\big"));
        }
        t.assert_no_stages("out");
        assert_eq!(std::fs::read_dir(t.0.join("out")).unwrap().count(), usize::from(existing));
    }
}

#[test]
fn delete_clears_read_only_trees_and_reports_top_items() {
    let t = TempDir::new("delete");
    std::fs::create_dir_all(t.0.join(r"d\sub")).unwrap();
    let read_only = |rel: &str| {
        let mut p = std::fs::metadata(t.0.join(rel)).unwrap().permissions();
        p.set_readonly(true);
        std::fs::set_permissions(t.0.join(rel), p).unwrap();
    };
    t.file(r"d\sub\x", "x");
    t.file(r"d\ro.txt", "r");
    t.file("f.txt", "f");
    read_only(r"d\ro.txt");
    read_only("f.txt");
    let job = Job::detached(Resolve::Skip);
    let out = run_native(&FileOp::Delete(vec![t.path("d"), t.path("f.txt")]), &job);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.items, vec![(t.path("d"), t.path("d")), (t.path("f.txt"), t.path("f.txt"))]);
    assert!(!t.has("d") && !t.has("f.txt"));
    assert_eq!(job.progress().items, 5);
}

#[test]
fn flatten_moves_nested_files_up_asks_on_collisions_and_undoes() {
    let t = TempDir::new("flatten");
    std::fs::create_dir_all(t.0.join(r"root\a\b")).unwrap();
    std::fs::create_dir_all(t.0.join(r"root\c")).unwrap();
    t.file(r"root\top.txt", "root");
    t.file(r"root\a\one.txt", "1");
    t.file(r"root\a\b\two.txt", "2");
    t.file(r"root\c\top.txt", "c");
    let (job, asked) = answering(&[(Resolve::KeepBoth, false)]);
    let out = run_native(&FileOp::Flatten(vec![t.path("root")]), &job);
    assert!(out.error.is_none(), "{:?}", out.error);
    let mut moved = out.items.clone();
    moved.sort_by(|a, b| a.1.as_bytes().cmp(b.1.as_bytes()));
    assert_eq!(moved, vec![(t.path(r"root\a\one.txt"), t.path(r"root\one.txt")), (t.path(r"root\c\top.txt"), t.path(r"root\top (2).txt")), (t.path(r"root\a\b\two.txt"), t.path(r"root\two.txt"))]);
    assert_eq!(asked.lock().unwrap().len(), 1);
    assert!(!t.has(r"root\a") && !t.has(r"root\c") && read(&t, r"root\top.txt") == "root");

    let report = flit_core::provider::OpReport::new(FileOp::Flatten(vec![t.path("root")]), out.items);
    let Some(flit_core::undo::Step::Run(undo)) = flit_core::undo::inverse(&report) else { panic!("flatten is undoable") };
    let back = run_native(&undo, &Job::detached(Resolve::Skip));
    assert!(back.error.is_none(), "{:?}", back.error);
    assert_eq!([read(&t, r"root\a\one.txt"), read(&t, r"root\a\b\two.txt"), read(&t, r"root\c\top.txt")], ["1", "2", "c"]);
}

#[test]
fn archives_are_folders_for_listing_and_operations() {
    use flit_core::archive::{ArchiveOp, Compression, Format, Place};
    use flit_core::ListingBuilder;
    use flit_platform::Fs;
    let t = TempDir::new("archive");
    std::fs::create_dir_all(t.0.join(r"src\docs")).unwrap();
    t.file(r"src\docs\a.txt", "alpha");
    t.file(r"src\b.txt", "beta");
    let mut sh = ShellCom::new().unwrap();
    let zip = t.path("pack.zip");
    let options = Compression { format: Format::Zip, level: 6, ..Compression::default() };
    let made = run(&mut sh, &FileOp::Archive(ArchiveOp::Compress { items: vec![t.path(r"src\docs"), t.path(r"src\b.txt")], archive: zip.clone(), options }));
    assert_eq!(made.items, vec![(t.path(r"src\docs"), zip.clone())]);
    let mut go = |_: &ListingBuilder<'_>| true;
    let mut b = ListingBuilder::new(flit_core::sort::CaseMode::Sensitive, &mut go);
    crate::NtFs.read_dir(&zip.join(b"docs"), &mut b).unwrap();
    assert_eq!((b.listing.len(), b.listing.name(0), b.listing.entries[0].attrs & flit_core::listing::attr::ARCHIVED != 0), (1, &b"a.txt"[..], true));
    let copied = run(&mut sh, &FileOp::Copy { items: vec![zip.join(b"docs").join(b"a.txt")], dest: t.path("out") });
    assert!(copied.error.is_none(), "{:?}", copied.error);
    assert_eq!(read(&t, r"out\a.txt"), "alpha");
    let refused = run(&mut sh, &FileOp::Rename { item: zip.join(b"b.txt"), name: b"c.txt".to_vec() });
    assert_eq!(refused.error.map(|e| e.message), Some(flit_core::i18n::S::ErrorsArchiveInside.en().to_owned()));
    let here = run(&mut sh, &FileOp::Archive(ArchiveOp::Extract { archives: vec![zip.clone()], dest: None, place: Place::OwnFolder }));
    assert_eq!(here.items, vec![(zip.clone(), t.path("pack"))]);
    assert_eq!(read(&t, r"pack\docs\a.txt"), "alpha");
}

#[test]
fn archive_extraction_preserves_existing_directory_junctions() {
    use flit_core::archive::{ArchiveOp, Compression, Format, Place};
    let t = TempDir::new("archive-junction");
    for dir in ["docs", "out", "existing"] {
        std::fs::create_dir(t.0.join(dir)).unwrap();
    }
    t.file(r"docs\note.txt", "note");
    let mut sh = ShellCom::new().unwrap();
    let zip = t.path("docs.zip");
    let options = Compression { format: Format::Zip, ..Compression::default() };
    let made = run(&mut sh, &FileOp::Archive(ArchiveOp::Compress { items: vec![t.path("docs")], archive: zip.clone(), options }));
    assert!(made.error.is_none(), "{:?}", made.error);
    let link = t.path(r"out\docs");
    crate::links::create(flit_core::provider::LinkKind::Junction, &t.path("existing"), &link).unwrap();
    for place in [Place::Here, Place::OwnFolder] {
        let out = run(&mut sh, &FileOp::Archive(ArchiveOp::Extract { archives: vec![zip.clone()], dest: Some(t.path("out")), place }));
        assert!(out.error.is_some() && out.items.is_empty());
        assert!(matches!(crate::fs::link_info(&link), Some(crate::fs::LinkInfo::Junction(_))));
        assert_eq!(std::fs::read_dir(t.0.join("existing")).unwrap().count(), 0);
    }
}

#[test]
fn renames_refuse_taken_names_but_change_case() {
    let t = TempDir::new("rename");
    let a = t.file("a.txt", "a");
    t.file("b.txt", "b");
    let mut sh = ShellCom::new().unwrap();
    let taken = run(&mut sh, &FileOp::Rename { item: a.clone(), name: b"b.txt".to_vec() });
    assert!(taken.items.is_empty() && taken.error.unwrap().message.contains("already exists"));
    assert_eq!(read(&t, "b.txt"), "b");
    let cased = run(&mut sh, &FileOp::Rename { item: a.clone(), name: b"A.txt".to_vec() });
    assert_eq!(cased.items, vec![(a, t.path("A.txt"))]);
    let batch = run(&mut sh, &FileOp::MoveTo(vec![(t.path("A.txt"), t.path("Trip (1).txt")), (t.path("b.txt"), t.path("Trip (2).txt"))]));
    assert_eq!(names(&batch.items), ["Trip (1).txt", "Trip (2).txt"]);
}

#[test]
fn a_chain_of_renames_from_its_end_replaces_nothing() {
    let t = TempDir::new("chain");
    let files = ["DSC1.txt", "Trip (1).txt", "Trip (2).txt", "Trip (3).txt"].map(|name| t.path(name));
    for name in ["DSC1.txt", "Trip (1).txt", "Trip (2).txt"] {
        t.file(name, name);
    }
    let pairs = (0..3).rev().map(|k| (files[k].clone(), files[k + 1].clone())).collect();
    let out = ShellCom::new().unwrap().file_op(&FileOp::MoveTo(pairs), &Job::detached(Resolve::Replace));
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(["Trip (1).txt", "Trip (2).txt", "Trip (3).txt"].map(|name| read(&t, name)), ["DSC1.txt", "Trip (1).txt", "Trip (2).txt"]);
}

#[test]
fn devices_refuse_what_the_shell_cannot_do_on_them() {
    let phone = FsPath::device(b"Pixel 7").unwrap().join(b"DCIM");
    let job = Job::detached(flit_core::provider::Resolve::Skip);
    for op in [FileOp::NewFile { dir: phone.clone(), name: b"a.txt".to_vec(), template: Template::Empty }, FileOp::Link { items: vec![phone.clone()], dest: FsPath::parse(r"C:\").unwrap() }] {
        let out = device_op(&op, &job);
        assert_eq!(out.error.map(|e| e.message), Some(S::ErrorsFsDeviceUnsupported.en().to_owned()));
    }
}

type Failed = Arc<Mutex<Vec<Failure>>>;

fn recovering(answers: &[(Recover, bool)], fix: impl Fn(usize) + Send + Sync + 'static) -> (Job, Failed) {
    let ctl = OpCtl::new(None);
    let left = Mutex::new(answers.to_vec());
    let failed: Failed = Arc::default();
    let (seen, answer) = (failed.clone(), ctl.clone());
    let failure = move |f: Failure| {
        let k = {
            let mut seen = seen.lock().unwrap();
            seen.push(f);
            seen.len() - 1
        };
        fix(k);
        let mut left = left.lock().unwrap();
        match left.is_empty() {
            true => answer.cancel(),
            false => {
                let (choice, all) = left.remove(0);
                answer.answer_failure(choice, all);
            }
        }
    };
    (Job::asking(ctl, Box::new(|_| {}), Box::new(|_| {}), Box::new(failure)), failed)
}

fn locked(t: &TempDir, rel: &str) -> std::fs::File {
    std::fs::OpenOptions::new().read(true).share_mode(0).open(t.0.join(rel)).unwrap()
}

#[test]
fn a_failing_item_asks_to_retry_skip_or_skip_all_and_the_rest_carries_on() {
    let t = TempDir::new("failing");
    std::fs::create_dir_all(t.0.join("src")).unwrap();
    std::fs::create_dir_all(t.0.join("dst")).unwrap();
    let items: Vec<FsPath> = ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"].iter().map(|n| t.file(&format!(r"src\{n}"), n)).collect();
    let held = Arc::new(Mutex::new(["a.txt", "c.txt", "d.txt", "e.txt"].map(|n| Some(locked(&t, &format!(r"src\{n}"))))));
    let unlock = held.clone();
    let (job, failed) = recovering(&[(Recover::Retry, false), (Recover::Skip, false), (Recover::Skip, true)], move |k| {
        if k == 0 {
            unlock.lock().unwrap()[0] = None;
        }
    });
    let out = run_native(&FileOp::Copy { items: items.clone(), dest: t.path("dst") }, &job);
    drop(held);
    let seen = failed.lock().unwrap().clone();
    assert_eq!(seen.iter().map(|f| f.path.clone()).collect::<Vec<_>>(), [items[0].clone(), items[2].clone(), items[3].clone()], "e.txt is not asked about after Skip all");
    assert!(seen.iter().all(|f| !f.fatal && !f.error.message.is_empty() && !f.error.message.ends_with('\n')), "{seen:?}");
    assert_eq!(out.items, vec![(items[0].clone(), t.path(r"dst\a.txt")), (items[1].clone(), t.path(r"dst\b.txt"))], "Retry copies the item once its cause is gone");
    let summary = out.error.expect("skipped items are summed up at the end").message;
    assert!(summary.starts_with('3') && summary.contains("c.txt"), "{summary}");
    assert!(!t.has(r"dst\c.txt") && !t.has(r"dst\e.txt"));

    std::fs::create_dir_all(t.0.join(r"tree\sub")).unwrap();
    t.file(r"tree\sub\held.txt", "h");
    t.file(r"tree\free.txt", "f");
    let hold = locked(&t, r"tree\sub\held.txt");
    let (job, failed) = recovering(&[(Recover::Skip, false)], |_| {});
    let out = run_native(&FileOp::Delete(vec![t.path("tree")]), &job);
    drop(hold);
    assert_eq!(failed.lock().unwrap().iter().map(|f| f.path.clone()).collect::<Vec<_>>(), [t.path(r"tree\sub\held.txt")], "the folders around a skipped file are not asked about");
    assert!(out.items.is_empty() && t.has(r"tree\sub\held.txt") && !t.has(r"tree\free.txt"));

    let hold = Mutex::new(Some(locked(&t, r"tree\sub\held.txt")));
    let (job, _) = recovering(&[(Recover::Retry, false)], move |_| drop(hold.lock().unwrap().take()));
    let out = run_native(&FileOp::Delete(vec![t.path("tree")]), &job);
    assert!(out.error.is_none() && !t.has("tree"), "{:?}", out.error);
}

#[test]
fn quiet_jobs_collect_failures_and_report_them_at_the_end() {
    let t = TempDir::new("quiet-fail");
    std::fs::create_dir_all(t.0.join("dst")).unwrap();
    let items = vec![t.file("a.txt", "a"), t.file("b.txt", "b")];
    let held = [locked(&t, "a.txt"), locked(&t, "b.txt")];
    let out = run_native(&FileOp::Copy { items, dest: t.path("dst") }, &Job::detached(Resolve::Skip));
    drop(held);
    let e = out.error.expect("a summary").message;
    assert!(e.starts_with('2') && e.contains("a.txt"), "{e}");
}

#[test]
fn a_file_in_use_names_the_program_in_the_question_and_the_summary() {
    let t = TempDir::new("inuse");
    let f = t.file("held.txt", "h");
    let hold = locked(&t, "held.txt");
    let (job, failed) = recovering(&[(Recover::Skip, false)], |_| {});
    let out = run_native(&FileOp::Delete(vec![f.clone()]), &job);
    let quiet = run_native(&FileOp::Delete(vec![f]), &Job::detached(Resolve::Skip));
    drop(hold);
    let asked = failed.lock().unwrap()[0].error.message.clone();
    assert!(asked.contains(". It is open in "), "{asked}");
    assert!(out.error.unwrap().message.contains(". It is open in ") && quiet.error.unwrap().message.contains(". It is open in "));
    let missing = run_native(&FileOp::Delete(vec![t.path("nothing.txt")]), &Job::detached(Resolve::Skip));
    assert!(!missing.error.unwrap().message.contains("It is open in"), "other errors stay as they were");
}

fn raw_attributes(p: &FsPath) -> u32 {
    unsafe { GetFileAttributesW(PCWSTR(p.to_wide(true).as_ptr())) }
}

fn zone_of(p: &FsPath) -> Option<String> {
    std::fs::read_to_string(zone_stream(p)).ok()
}

#[test]
fn unblocking_a_read_only_download_removes_its_mark_and_keeps_it_read_only() {
    let t = TempDir::new("unblock");
    let file = t.file("setup.exe", "MZ");
    std::fs::write(zone_stream(&file), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
    let out = set_attributes(std::slice::from_ref(&file), attr::READONLY, 0, false);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert!(zone_of(&file).is_some(), "only ticking read-only keeps the mark");
    let out = set_attributes(std::slice::from_ref(&file), 0, 0, true);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(zone_of(&file), None);
    assert_ne!(raw_attributes(&file) & FILE_ATTRIBUTE_READONLY.0, 0);
    let out = set_attributes(std::slice::from_ref(&file), attr::HIDDEN, attr::READONLY, true);
    assert!(out.error.is_none(), "unblocking a file without a mark is harmless: {:?}", out.error);
    assert_eq!(raw_attributes(&file) & (FILE_ATTRIBUTE_READONLY.0 | FILE_ATTRIBUTE_HIDDEN.0), FILE_ATTRIBUTE_HIDDEN.0);
    assert_eq!(std::fs::read_to_string(t.0.join("setup.exe")).unwrap(), "MZ");
}

#[test]
fn attribute_changes_touch_only_read_only_and_hidden_and_stop_at_a_missing_item() {
    let archive = 0x20;
    assert_eq!(win_attributes(archive | FILE_ATTRIBUTE_HIDDEN.0, attr::READONLY, attr::HIDDEN), archive | FILE_ATTRIBUTE_READONLY.0);
    assert_eq!(win_attributes(FILE_ATTRIBUTE_HIDDEN.0, 0, attr::HIDDEN), FILE_ATTRIBUTE_NORMAL.0);
    assert_eq!(win_attributes(FILE_ATTRIBUTE_DIRECTORY.0 | archive, attr::HIDDEN, 0), archive | FILE_ATTRIBUTE_HIDDEN.0);
    let (pinned, unpinned) = (FILE_ATTRIBUTE_PINNED.0, FILE_ATTRIBUTE_UNPINNED.0);
    assert_eq!(win_attributes(archive | pinned, attr::HIDDEN, 0), archive | pinned | FILE_ATTRIBUTE_HIDDEN.0);
    assert_eq!(win_attributes(FILE_ATTRIBUTE_HIDDEN.0 | unpinned, 0, attr::HIDDEN), unpinned);
    let t = TempDir::new("attrs-missing");
    let a = t.file("a.txt", "a");
    let wide = a.to_wide(true);
    unsafe { SetFileAttributesW(PCWSTR(wide.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(archive | pinned)) }.unwrap();
    assert!(set_attributes(std::slice::from_ref(&a), attr::HIDDEN, 0, false).error.is_none());
    assert_eq!(unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) }, archive | pinned | FILE_ATTRIBUTE_HIDDEN.0, "a file kept on this device stays pinned");
    let out = set_attributes(&[a.clone(), t.path("gone.txt")], attr::HIDDEN, 0, false);
    assert_eq!(out.items, [(a.clone(), a)]);
    assert!(out.error.is_some());
}

#[implement(IEnumShellItems)]
struct FailedEnumeration;

impl IEnumShellItems_Impl for FailedEnumeration_Impl {
    fn Next(&self, _: u32, _: *mut Option<IShellItem>, _: *mut u32) -> windows_core::Result<()> {
        Err(windows::Win32::Foundation::E_FAIL.into())
    }

    fn Skip(&self, _: u32) -> windows_core::Result<()> {
        Err(windows::Win32::Foundation::E_NOTIMPL.into())
    }

    fn Reset(&self) -> windows_core::Result<()> {
        Err(windows::Win32::Foundation::E_NOTIMPL.into())
    }

    fn Clone(&self) -> windows_core::Result<IEnumShellItems> {
        Err(windows::Win32::Foundation::E_NOTIMPL.into())
    }
}

#[test]
fn enumeration_errors_are_not_end_of_list() {
    let items: IEnumShellItems = FailedEnumeration.into();
    assert_eq!(next_item(&items).unwrap_err().code(), windows::Win32::Foundation::E_FAIL);
}

#[test]
fn a_declined_restore_does_not_claim_the_file_that_occupies_the_name() {
    let t = TempDir::new("declined-restore");
    let original = t.file("original", "occupant");
    let recycled = t.file("recycled", "still in the bin");
    let pair = (recycled.clone(), original);
    assert!(!came_back(&pair));
    std::fs::remove_file(std_path(&recycled)).unwrap();
    assert!(came_back(&pair));
}
