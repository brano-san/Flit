use super::rar::{packed, volume, Packed};
use super::*;

const UNIX: u8 = 3;
const SPLIT_BEFORE: u16 = 0x01;
const SPLIT_AFTER: u16 = 0x02;
const ENCRYPTED_WITH_SALT: u16 = 0x404;
const SOLID: u16 = 0x08;
const VOLUME: u16 = 0x11;
const FIRST_VOLUME: u16 = 0x111;

fn unix<'a>(name: &'a str, data: &'a [u8], attr: u32) -> Packed<'a> {
    Packed { host: UNIX, attr, ..packed(name, data) }
}

struct Redirect<'a> {
    name: &'a str,
    kind: u8,
    target: &'a str,
    size: u8,
}

const UNIX_SYMLINK: u8 = 1;
const HARD_LINK: u8 = 4;
const FILE_COPY: u8 = 5;

fn raw_rar5(files: &[(&str, &[u8])], redirects: &[Redirect<'_>], last: &[(&str, &[u8])]) -> Vec<u8> {
    let block = |body: &[u8]| {
        let sized = [&[body.len() as u8][..], body].concat();
        [&crc32fast::hash(&sized).to_le_bytes()[..], &sized].concat()
    };
    let file = |name: &str, data: &[u8], size: u8, mode: u16, redirect: &[u8]| {
        let mode = [mode as u8 | 0x80, (mode >> 7) as u8 | 0x80, (mode >> 14) as u8];
        let extra = if redirect.is_empty() { Vec::new() } else { [&[redirect.len() as u8][..], redirect].concat() };
        let mut body = vec![2, 2 | u8::from(!extra.is_empty())];
        body.extend((!extra.is_empty()).then_some(extra.len() as u8));
        body.extend([data.len() as u8, 4, size]);
        body.extend(mode);
        body.extend(crc32fast::hash(data).to_le_bytes());
        body.extend([0, 1, name.len() as u8]);
        body.extend(name.as_bytes());
        body.extend(extra);
        [block(&body), data.to_vec()].concat()
    };
    let plain = |files: &[(&str, &[u8])]| files.iter().flat_map(|(name, data)| file(name, data, data.len() as u8, 0o100644, &[])).collect::<Vec<_>>();
    let mut out = b"Rar!\x1a\x07\x01\x00".to_vec();
    out.extend(block(&[1, 0, 0]));
    out.extend(plain(files));
    for r in redirects {
        let mode = if r.kind == UNIX_SYMLINK { 0o120777 } else { 0o100644 };
        out.extend(file(r.name, b"", r.size, mode, &[&[5, r.kind, 0, r.target.len() as u8][..], r.target.as_bytes()].concat()));
    }
    out.extend(plain(last));
    out.extend(block(&[5, 0, 0]));
    out
}

fn volume_folder(t: &Temp) -> FsPath {
    let levels = if cfg!(windows) { 11 } else { 1 };
    let folder = (0..levels).fold(t.fs(""), |folder, _| folder.join("volumes".repeat(28).as_bytes()));
    fs::create_dir_all(std_path(&folder)).unwrap();
    folder
}

fn split_set(folder: &FsPath) {
    let whole = b"the first file spans both volumes";
    let (head, tail) = whole.split_at(15);
    let first = Packed { flags: SPLIT_AFTER, size: whole.len() as u32, ..packed("a.txt", head) };
    let rest = Packed { flags: SPLIT_BEFORE, size: whole.len() as u32, crc: crc32fast::hash(whole), ..packed("a.txt", tail) };
    fs::write(std_path(&folder.join(b"x.part1.rar")), volume(FIRST_VOLUME, &[first], true)).unwrap();
    fs::write(std_path(&folder.join(b"x.part2.rar")), volume(VOLUME, &[rest, packed("b.txt", b"second"), packed("c.txt", b"third!")], false)).unwrap();
}

#[test]
fn files_after_a_split_file_keep_their_own_content_when_volumes_are_skipped() {
    let t = Temp::new("volumes");
    let folder = volume_folder(&t);
    split_set(&folder);
    let archive = folder.join(b"x.part1.rar");
    assert_eq!(names(&archive).unwrap().into_iter().map(|(n, ..)| n).collect::<Vec<_>>(), ["a.txt", "b.txt", "c.txt"]);
    for (name, content) in [("a.txt", &b"the first file spans both volumes"[..]), ("b.txt", b"second"), ("c.txt", b"third!")] {
        let out = run(FileOp::Copy { items: vec![archive.join(name.as_bytes())], dest: t.fs(&format!("only-{name}")) }, Resolve::Replace);
        assert!(out.error.is_none(), "{name}: {:?}", out.error);
        assert_eq!(t.read(&format!("only-{name}/{name}")), content, "{name}");
    }
    t.write("kept/a.txt", b"mine");
    let out = run(FileOp::Archive(ArchiveOp::Extract { archives: vec![archive], dest: Some(t.fs("kept")), place: Place::Here }), Resolve::Skip);
    assert!(out.error.is_some_and(|e| e.message.contains("a.txt")));
    assert_eq!((t.read("kept/a.txt"), t.read("kept/b.txt"), t.read("kept/c.txt")), (b"mine".to_vec(), b"second".to_vec(), b"third!".to_vec()));
    let out = extract(&folder.join(b"x.part2.rar"), &t.fs("second"), Place::Here);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert!(!t.path("second/a.txt").exists());
    assert_eq!((t.read("second/b.txt"), t.read("second/c.txt")), (b"second".to_vec(), b"third!".to_vec()));
}

#[cfg(unix)]
#[test]
fn unrar_gets_a_path_as_long_as_the_volume_name_it_reads() {
    let t = Temp::new("rar-path");
    t.write("x.rar", b"x");
    let path = index::rar_path(&t.path("x.rar"));
    assert!(path.as_os_str().len() > 2048);
    assert_eq!(fs::read(&path).unwrap(), b"x");
    for kept in [PathBuf::from("x.rar"), PathBuf::from(format!("/{}x.rar", "long/".repeat(600)))] {
        assert_eq!(index::rar_path(&kept).as_os_str(), kept.as_os_str());
    }
}

#[test]
fn a_wrong_password_for_an_old_rar_is_not_reported_as_damage() {
    let t = Temp::new("rar-password");
    let secret = Packed { flags: ENCRYPTED_WITH_SALT, size: 10, crc: 1, salt: b"saltsalt", ..packed("secret.txt", &[7; 16]) };
    t.write("old.rar", &volume(0, &[secret], false));
    let archive = t.fs("old.rar");
    assert_eq!(extract(&archive, &t.fs("none"), Place::Here).error.map(|e| e.kind), Some(PlatformErrorKind::PasswordNeeded));
    archive::set_password(&archive, Some(Secret("wrong".into())));
    let error = extract(&archive, &t.fs("wrong"), Place::Here).error.unwrap();
    archive::set_password(&archive, None);
    assert_eq!((error.kind, error.code), (PlatformErrorKind::WrongPassword, PASSWORD_CODE));
    assert!(!t.path("wrong/secret.txt").exists());
}

#[test]
fn a_wrong_password_is_recognised_when_a_solid_rar_unpacks_the_files_before_the_chosen_one() {
    let t = Temp::new("rar-solid");
    let secret = |name| Packed { flags: ENCRYPTED_WITH_SALT, size: 10, crc: 1, salt: b"saltsalt", ..packed(name, &[7; 16]) };
    let damaged = Packed { crc: 1, ..packed("first.txt", b"damaged") };
    t.write("secret.rar", &volume(SOLID, &[secret("first.txt"), secret("second.txt")], false));
    t.write("damaged.rar", &volume(SOLID, &[damaged, secret("second.txt")], false));
    let copy = |name: &str| {
        let archive = t.fs(name);
        archive::set_password(&archive, Some(Secret("wrong".into())));
        let out = run(FileOp::Copy { items: vec![archive.join(b"second.txt")], dest: t.fs("out") }, Resolve::Replace);
        archive::set_password(&archive, None);
        assert!(!t.path("out/second.txt").exists());
        out.error.unwrap().kind
    };
    assert_eq!(copy("secret.rar"), PlatformErrorKind::WrongPassword);
    assert_ne!(copy("damaged.rar"), PlatformErrorKind::WrongPassword);
}

#[test]
fn windows_attributes_are_not_taken_for_unix_links() {
    const INTEGRITY_NOT_INDEXED_ARCHIVE: u32 = 0xA020;
    const INTEGRITY_REPARSE_ARCHIVE: u32 = 0x8420;
    let t = Temp::new("rar-windows-attributes");
    let entries = [Packed { attr: INTEGRITY_NOT_INDEXED_ARCHIVE, ..packed("file.txt", b"content") }, Packed { attr: INTEGRITY_REPARSE_ARCHIVE, ..packed("link", b"") }, unix("group.txt", b"group", 0o102755)];
    t.write("old.rar", &volume(0, &entries, false));
    let index = index::open(&t.fs("old.rar"), 0).unwrap();
    assert_eq!((index.items.iter().map(|i| i.path.as_str()).collect::<Vec<_>>(), &index.links), (vec!["file.txt", "group.txt"], &vec!["link".to_owned()]));
    assert!(extract(&t.fs("old.rar"), &t.fs("out"), Place::Here).error.is_some_and(|e| e.message.contains("link")));
    assert_eq!(t.read("out/file.txt"), b"content");
}

#[test]
fn read_only_and_marked_files_leave_a_rar_with_their_content() {
    let t = Temp::new("rar-attributes");
    let read_only = Packed { attr: 0x21, ..packed("a.txt", b"read only") };
    let entries = [read_only, unix("b.txt", b"set group", 0o102755), unix("c.txt", b"unix read only", 0o100444), packed("d.txt", b"last"), Packed { attr: 0x23, ..packed("e.txt", b"hidden") }];
    t.write("old.rar", &volume(0, &entries, false));
    let zone = b"[ZoneTransfer]\r\nZoneId=3\r\n";
    #[cfg(windows)]
    zone::mark(&t.path("old.rar"), zone);
    let marked = zone::read(&t.path("old.rar")).is_some();
    let out = extract(&t.fs("old.rar"), &t.fs("out"), Place::Here);
    assert!(out.error.is_none(), "{:?}", out.error);
    for (name, content) in [("a.txt", &b"read only"[..]), ("b.txt", b"set group"), ("c.txt", b"unix read only"), ("d.txt", b"last"), ("e.txt", b"hidden")] {
        assert_eq!(t.read(&format!("out/{name}")), content);
        assert_eq!(zone::read(&t.path("out").join(name)), marked.then(|| zone.to_vec()), "{name}");
        assert!(fs::metadata(t.path("out").join(name)).unwrap().modified().unwrap() < std::time::SystemTime::now() - std::time::Duration::from_secs(86_400), "{name}");
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(t.path("out").join(name)).unwrap().permissions()) & 0o7000, 0, "{name}");
    }
    for name in ["a.txt", "e.txt"] {
        assert!(fs::metadata(t.path("out").join(name)).unwrap().permissions().readonly());
    }
}

#[test]
fn unix_links_in_an_old_rar_are_reported_and_the_rest_is_extracted() {
    let t = Temp::new("rar-links");
    t.write("outside.txt", b"outside");
    t.write("old.rar", &volume(0, &[unix("missing", b"nowhere", 0o120777), unix("escape", b"../outside.txt", 0o120777), packed("last.txt", b"last")], false));
    assert_eq!(names(&t.fs("old.rar")).unwrap().into_iter().map(|(n, ..)| n).collect::<Vec<_>>(), ["last.txt"]);
    let out = extract(&t.fs("old.rar"), &t.fs("out"), Place::Here);
    assert!(out.error.is_some_and(|e| e.message.contains("missing, escape")));
    assert_eq!(fs::read_dir(t.path("out")).unwrap().count(), 1);
    assert_eq!((t.read("out/last.txt"), t.read("outside.txt")), (b"last".to_vec(), b"outside".to_vec()));
}

#[test]
fn links_and_references_in_a_new_rar_are_reported_and_the_rest_is_extracted() {
    let t = Temp::new("rar5-links");
    let folder = format!("flit-cwd-{}", std::process::id());
    let working = Temp(PathBuf::from(&folder));
    working.write("own.txt", b"mine!");
    stamp(&working.path("own.txt"));
    let cwd = &format!("{folder}/own.txt");
    let before = fs::metadata(cwd).unwrap();
    let redirects = [
        Redirect { name: "symbolic", kind: UNIX_SYMLINK, target: "first.txt", size: 0 },
        Redirect { name: "hard", kind: HARD_LINK, target: "first.txt", size: 0 },
        Redirect { name: "hard-sized", kind: HARD_LINK, target: "first.txt", size: 5 },
        Redirect { name: "hard-foreign", kind: HARD_LINK, target: cwd, size: 0 },
        Redirect { name: "copy", kind: FILE_COPY, target: "first.txt", size: 5 },
        Redirect { name: "copy-foreign", kind: FILE_COPY, target: cwd, size: 5 },
        Redirect { name: "hidden-symbolic", kind: UNIX_SYMLINK, target: cwd, size: 5 },
    ];
    t.write("new.rar", &raw_rar5(&[("first.txt", b"first")], &redirects, &[("last.txt", b"last")]));
    let out = extract(&t.fs("new.rar"), &t.fs("out"), Place::Here);
    let message = out.error.expect("the links are reported").message;
    for name in redirects.iter().map(|r| r.name) {
        assert!(message.contains(name), "{name}: {message}");
        assert!(fs::symlink_metadata(t.path("out").join(name)).is_err(), "{name}");
    }
    assert_eq!((t.read("out/first.txt"), t.read("out/last.txt")), (b"first".to_vec(), b"last".to_vec()));
    assert_eq!(fs::read_dir(t.path("out")).unwrap().count(), 2);
    let after = fs::metadata(cwd).unwrap();
    assert_eq!((after.modified().unwrap(), after.permissions()), (before.modified().unwrap(), before.permissions()));
}

#[test]
fn an_empty_file_in_a_rar_is_not_a_reference() {
    let t = Temp::new("rar-empty");
    t.write("old.rar", &raw_rar(&[("empty.txt", b"", false)]));
    assert!(extract(&t.fs("old.rar"), &t.fs("out"), Place::Here).error.is_none());
    assert_eq!(fs::metadata(t.path("out/empty.txt")).unwrap().len(), 0);
}
