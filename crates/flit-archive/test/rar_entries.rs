use super::rar::{packed, volume, Packed};
use super::*;
use crate::rar;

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

const RAR5_START: [u8; 8] = *b"Rar!\x1a\x07\x01\x00";
const FILE: u8 = 2;
const SERVICE: u8 = 3;

fn block5(body: &[u8]) -> Vec<u8> {
    let sized = [&[body.len() as u8][..], body].concat();
    [&crc32fast::hash(&sized).to_le_bytes()[..], &sized].concat()
}

fn entry5(kind: u8, name: &str, data: &[u8], size: u8, mode: u16, record: &[u8]) -> Vec<u8> {
    let mode = [mode as u8 | 0x80, (mode >> 7) as u8 | 0x80, (mode >> 14) as u8];
    let extra = if record.is_empty() { Vec::new() } else { [&[record.len() as u8][..], record].concat() };
    let mut body = vec![kind, 2 | u8::from(!extra.is_empty())];
    body.extend((!extra.is_empty()).then_some(extra.len() as u8));
    body.extend([data.len() as u8, 4, size]);
    body.extend(mode);
    body.extend(crc32fast::hash(data).to_le_bytes());
    body.extend([0, 1, name.len() as u8]);
    body.extend(name.as_bytes());
    body.extend(extra);
    [block5(&body), data.to_vec()].concat()
}

fn file5(name: &str, data: &[u8], size: u8, mode: u16, record: &[u8]) -> Vec<u8> {
    entry5(FILE, name, data, size, mode, record)
}

fn raw_rar5(files: &[(&str, &[u8])], redirects: &[Redirect<'_>], last: &[(&str, &[u8])]) -> Vec<u8> {
    let plain = |files: &[(&str, &[u8])]| files.iter().flat_map(|(name, data)| file5(name, data, data.len() as u8, 0o100644, &[])).collect::<Vec<_>>();
    let mut out = RAR5_START.to_vec();
    out.extend(block5(&[1, 0, 0]));
    out.extend(plain(files));
    for r in redirects {
        let mode = if r.kind == UNIX_SYMLINK { 0o120777 } else { 0o100644 };
        out.extend(file5(r.name, b"", r.size, mode, &[&[5, r.kind, 0, r.target.len() as u8][..], r.target.as_bytes()].concat()));
    }
    out.extend(plain(last));
    out.extend(block5(&[5, 0, 0]));
    out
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
    let folder = t.fs("");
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

#[test]
fn a_missing_volume_is_an_error() {
    let t = Temp::new("missing-volume");
    split_set(&t.fs(""));
    fs::remove_file(t.path("x.part2.rar")).unwrap();
    assert!(names(&t.fs("x.part1.rar")).is_err());
}

#[test]
fn passwords_with_any_letters_open_rar_files_and_hidden_names() {
    let t = Temp::new("rar-letters");
    for (name, data, hidden) in [("data.rar", &include_bytes!("fixtures/password.rar")[..], false), ("names.rar", include_bytes!("fixtures/password-names.rar"), true)] {
        t.write(name, data);
        let archive = t.fs(name);
        let attempt = |password: Option<&str>, dest: &str| {
            archive::set_password(&archive, password.map(|p| Secret(p.into())));
            let out = extract(&archive, &t.fs(dest), Place::Here);
            archive::set_password(&archive, None);
            out.error.unwrap()
        };
        assert_eq!(names(&archive).is_err(), hidden, "{name}");
        assert_eq!(attempt(None, "none").kind, PlatformErrorKind::PasswordNeeded, "{name}");
        assert_eq!(attempt(Some("пароль"), "wrong").kind, PlatformErrorKind::WrongPassword, "{name}");
        assert_eq!(attempt(Some(&"я".repeat(2000)), "wrong").kind, PlatformErrorKind::WrongPassword, "{name}");
        assert!(!t.path("none/first.txt").exists() && !t.path("wrong/first.txt").exists());
        let skipped = attempt(Some("пароль €😀"), name.trim_end_matches(".rar"));
        assert!(skipped.message.contains("Skipped 1 items: copy.txt"), "{name}: {skipped:?}");
        assert_eq!(t.read(&format!("{}/first.txt", name.trim_end_matches(".rar"))), b"the first secret");
        assert_eq!(t.read(&format!("{}/docs/секрет.txt", name.trim_end_matches(".rar"))), b"the second secret is longer");
    }
}

#[test]
fn a_big_rar_entry_reports_progress_and_stops_in_the_middle() {
    use flit_core::provider::OpCtl;
    let t = Temp::new("rar-cancel");
    let big = vec![7u8; 24 << 20];
    t.write("big.rar", &volume(0, &[packed("big.bin", &big), packed("last.txt", b"last")], false));
    let ctl = OpCtl::new(Some(Resolve::Replace));
    let stop = ctl.clone();
    let job = Job::new(
        ctl,
        Box::new(move |p| {
            if p.bytes > 0 {
                stop.cancel();
            } else {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }),
        Box::new(|_| {}),
    );
    let out = file_op(&FileOp::Archive(ArchiveOp::Extract { archives: vec![t.fs("big.rar")], dest: Some(t.fs("out")), place: Place::Here }), &job, &env()).unwrap();
    assert_eq!(out.error.map(|e| e.kind), Some(PlatformErrorKind::Cancelled));
    assert!((1..big.len() as u64).contains(&job.progress().bytes), "{}", job.progress().bytes);
    assert_eq!(fs::read_dir(t.path("out")).unwrap().count(), 0);
    let job = Job::detached(Resolve::Replace);
    let out = file_op(&FileOp::Archive(ArchiveOp::Extract { archives: vec![t.fs("big.rar")], dest: Some(t.fs("out")), place: Place::Here }), &job, &env()).unwrap();
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!((job.progress().bytes, job.progress().items), (big.len() as u64 + 4, 2));
    assert!(t.read("out/big.bin") == big);
}

#[test]
fn unpacking_the_files_before_the_chosen_one_in_a_solid_rar_can_be_stopped() {
    let t = Temp::new("rar-solid-skip");
    t.write("solid.rar", &volume(SOLID, &[packed("first.txt", b"first"), packed("last.txt", b"last")], false));
    let mut archive = rar::Rar::open(&t.path("solid.rar"), None, rar::Mode::Process).unwrap();
    assert_eq!(archive.next().unwrap().unwrap().name, "first.txt");
    let mut asked = 0;
    let stopped = archive.skip(&mut || {
        asked += 1;
        false
    });
    assert!(stopped.is_err());
    assert_eq!(asked, 1);
}

#[test]
fn a_file_whose_checksum_is_zero_is_not_a_reference() {
    let t = Temp::new("rar-zero-checksum");
    let data = [0x9D, 0x0A, 0xD9, 0x6D];
    assert_eq!(crc32fast::hash(&data), 0);
    t.write("old.rar", &raw_rar(&[("zero.bin", &data, false)]));
    let out = extract(&t.fs("old.rar"), &t.fs("out"), Place::Here);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(t.read("out/zero.bin"), data);
}

#[test]
fn ntfs_streams_in_a_rar_stay_apart_from_the_file_content() {
    let t = Temp::new("rar-streams");
    let stream = [&[7][..], b":extra"].concat();
    let archive = [&RAR5_START[..], &block5(&[1, 0, 0]), &file5("note.txt", b"note", 4, 0o100644, &[]), &entry5(SERVICE, "STM", b"stream", 6, 0, &stream), &block5(&[5, 0, 0])].concat();
    t.write("new.rar", &archive);
    assert_eq!(read_member(&t.path("new.rar"), "note.txt", 100).unwrap(), b"note");
    let job = Job::detached(Resolve::Replace);
    let out = file_op(&FileOp::Archive(ArchiveOp::Extract { archives: vec![t.fs("new.rar")], dest: Some(t.fs("out")), place: Place::Here }), &job, &env()).unwrap();
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!((t.read("out/note.txt"), job.progress().bytes), (b"note".to_vec(), 4));
    #[cfg(windows)]
    assert_eq!(t.read("out/note.txt:extra"), b"stream");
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
