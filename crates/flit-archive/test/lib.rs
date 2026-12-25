use super::*;
use flit_core::archive::{Compression, Encoding, Format, Place, Secret};
use flit_core::provider::Resolve;
use flit_core::sort::CaseMode;
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

static NEXT: AtomicU32 = AtomicU32::new(0);

thread_local! {
    pub(super) static DIRECTORY_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

struct Temp(PathBuf);

impl Temp {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("flit-archive-test-{}-{}-{tag}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn path(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }
    fn fs(&self, rel: &str) -> FsPath {
        let p = if rel.is_empty() { self.0.clone() } else { self.0.join(rel) };
        FsPath::parse(p.to_str().unwrap()).unwrap()
    }
    fn write(&self, rel: &str, data: &[u8]) {
        let p = self.path(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, data).unwrap();
    }
    fn read(&self, rel: &str) -> Vec<u8> {
        fs::read(self.path(rel)).unwrap_or_default()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn unlimited(_: &Path) -> Option<u64> {
    Some(u64::MAX)
}

fn env() -> Env<'static> {
    Env { utc_offset: 0, free_space: &unlimited }
}

fn run(op: FileOp, policy: Resolve) -> OpOutcome {
    file_op(&op, &Job::detached(policy), &env()).expect("an archive operation")
}

fn names(dir: &FsPath) -> Result<Vec<(String, u64, bool)>, FsError> {
    let mut go = |_: &ListingBuilder<'_>| true;
    let mut b = ListingBuilder::new(CaseMode::Sensitive, &mut go);
    read_dir(dir, &mut b, 0).expect("an archive path")?;
    let l = &b.listing;
    let mut v: Vec<_> = (0..l.len() as u32).map(|i| (String::from_utf8_lossy(l.name(i)).into_owned(), l.entries[i as usize].size, l.entries[i as usize].is_dir())).collect();
    v.sort();
    Ok(v)
}

fn sample(t: &Temp) -> Vec<FsPath> {
    t.write("src/Документы/отчёт.txt", "квартальный отчёт".as_bytes());
    t.write("src/Документы/deep/data.bin", &(0..50_000u32).flat_map(|i| (i % 251).to_le_bytes()).collect::<Vec<_>>());
    t.write("src/readme.md", b"hello archive");
    fs::create_dir_all(t.path("src/empty")).unwrap();
    vec![t.fs("src/Документы"), t.fs("src/readme.md"), t.fs("src/empty")]
}

fn compress(items: Vec<FsPath>, archive: FsPath, format: Format, password: Option<&str>) {
    let options = Compression { format, level: format.default_level(), password: password.map(|p| Secret(p.into())), encrypt_names: password.is_some(), ..Compression::default() };
    let out = run(FileOp::Archive(ArchiveOp::Compress { items, archive: archive.clone(), options }), Resolve::Replace);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.items.len(), 1);
}

fn extract(archive: &FsPath, dest: &FsPath, place: Place) -> OpOutcome {
    run(FileOp::Archive(ArchiveOp::Extract { archives: vec![archive.clone()], dest: Some(dest.clone()), place }), Resolve::Replace)
}

fn roundtrip(format: Format, ext: &str) {
    let t = Temp::new(ext);
    let items = sample(&t);
    let archive = t.fs(&format!("a.{ext}"));
    compress(items, archive.clone(), format, None);
    let root = names(&archive).unwrap();
    assert_eq!(root.iter().map(|(n, ..)| n.as_str()).collect::<Vec<_>>(), ["empty", "readme.md", "Документы"]);
    assert!(root[2].2 && root[2].1 == 200_000 + "квартальный отчёт".len() as u64);
    let deep = names(&archive.join("Документы".as_bytes()).join(b"deep")).unwrap();
    assert_eq!(deep, vec![("data.bin".to_owned(), 200_000, false)]);
    let out = extract(&archive, &t.fs("out"), Place::OwnFolder);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.items, vec![(archive.clone(), t.fs("out/a"))]);
    assert_eq!(t.read("out/a/Документы/отчёт.txt"), "квартальный отчёт".as_bytes());
    assert_eq!(t.read("out/a/Документы/deep/data.bin"), t.read("src/Документы/deep/data.bin"));
    assert!(t.path("out/a/empty").is_dir());
}

#[test]
fn tar_copy_reports_a_missing_selection_after_truncation_during_a_conflict() {
    use flit_core::provider::OpCtl;
    for choice in [Resolve::Replace, Resolve::KeepBoth] {
        let t = Temp::new("shortened");
        let path = t.path("sample.tar");
        let mut tar = tar::Builder::new(fs::File::create(&path).unwrap());
        for (name, data) in [("first", b"first".to_vec()), ("middle", vec![7; 1 << 20]), ("last", b"lastfile".to_vec())] {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            tar.append_data(&mut header, name, data.as_slice()).unwrap();
        }
        drop(tar.into_inner().unwrap());
        t.write("out/first", b"old");
        let first = t.fs("sample.tar/first");
        let op = FileOp::Copy { items: vec![first.clone(), t.fs("sample.tar/last")], dest: t.fs("out") };
        let ctl = OpCtl::default();
        let answer = ctl.clone();
        let job = Job::new(
            ctl,
            Box::new(|_| {}),
            Box::new(move |conflict| {
                assert_eq!(conflict.source.file_name(), b"first");
                fs::OpenOptions::new().write(true).open(&path).unwrap().set_len(16384).unwrap();
                answer.answer(choice, false);
            }),
        );
        let out = file_op(&op, &job, &env()).unwrap();
        assert_eq!((job.progress().items, job.progress().total_items), (1, 2));
        assert!(!t.path("out/last").exists());
        if choice == Resolve::Replace {
            assert_eq!(t.read("out/first"), b"first");
            assert!(out.items.is_empty());
        } else {
            assert_eq!(t.read("out/first"), b"old");
            assert_eq!(t.read("out/first (2)"), b"first");
            assert_eq!(out.items, [(first, t.fs("out/first (2)"))]);
        }
        assert!(out.error.is_some(), "missing final selection was reported as a successful copy");
    }
}

#[test]
fn empty_tar_extraction_succeeds_without_waiting_for_a_first_entry() {
    let t = Temp::new("empty-tar");
    t.write("empty.tar", &[0; 1024]);
    let out = extract(&t.fs("empty.tar"), &t.fs("out"), Place::Here);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert!(out.items.is_empty());
    assert_eq!(fs::read_dir(t.path("out")).unwrap().count(), 0);
}

#[test]
fn zip_7z_and_tar_round_trip_through_folders() {
    roundtrip(Format::Zip, "zip");
    roundtrip(Format::SevenZ, "7z");
    roundtrip(Format::Tar, "tar");
    roundtrip(Format::TarGz, "tar.gz");
}

#[test]
fn gzip_holds_one_file_and_several_become_tar_gz() {
    let t = Temp::new("gz");
    t.write("big.log", &b"line of text\n".repeat(10_000));
    compress(vec![t.fs("big.log")], t.fs("big.log.gz"), Format::Gz, None);
    assert_eq!(names(&t.fs("big.log.gz")).unwrap(), vec![("big.log".to_owned(), 130_000, false)]);
    let out = extract(&t.fs("big.log.gz"), &t.fs("out"), Place::Here);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(t.read("out/big.log"), t.read("big.log"));
    let items = sample(&t);
    compress(items, t.fs("many.gz"), Format::Gz, None);
    assert_eq!(names(&t.fs("many.gz")).unwrap().len(), 3);
}

#[test]
fn passwords_protect_zip_and_7z() {
    for (format, ext) in [(Format::Zip, "zip"), (Format::SevenZ, "7z")] {
        let t = Temp::new(ext);
        let items = sample(&t);
        let archive = t.fs(&format!("secret.{ext}"));
        compress(items, archive.clone(), format, Some("correct horse"));
        if format == Format::SevenZ {
            assert_eq!(names(&archive).unwrap_err().code, PASSWORD_CODE);
        }
        let out = extract(&archive, &t.fs("none"), Place::Here);
        assert_eq!(out.error.map(|e| e.code), Some(PASSWORD_CODE));
        archive::set_password(&archive, Some(Secret("wrong".into())));
        let out = extract(&archive, &t.fs("wrong"), Place::Here);
        assert_eq!(out.error.map(|e| e.message), Some(flit_core::i18n::S::ErrorsArchiveWrongPassword.en().to_owned()), "{ext}");
        archive::set_password(&archive, Some(Secret("correct horse".into())));
        assert_eq!(names(&archive).unwrap().len(), 3);
        let out = extract(&archive, &t.fs("ok"), Place::Here);
        assert!(out.error.is_none(), "{:?}", out.error);
        assert_eq!(t.read("ok/readme.md"), b"hello archive");
    }
}

#[test]
fn a_wrong_password_for_a_7z_with_visible_names_is_not_reported_as_damage() {
    let t = Temp::new("visible");
    let items = sample(&t);
    let archive = t.fs("a.7z");
    let options = Compression { format: Format::SevenZ, level: 1, password: Some(Secret("correct horse".into())), encrypt_names: false, ..Compression::default() };
    assert!(run(FileOp::Archive(ArchiveOp::Compress { items, archive: archive.clone(), options }), Resolve::Replace).error.is_none());
    assert_eq!(names(&archive).unwrap().len(), 3);
    let copy = || run(FileOp::Copy { items: vec![archive.join(b"readme.md")], dest: t.fs("one") }, Resolve::Replace).error;
    let kinds = || (extract(&archive, &t.fs("all"), Place::Here).error.map(|e| (e.code, e.kind)), copy().map(|e| (e.code, e.kind)));
    let needed = Some((PASSWORD_CODE, PlatformErrorKind::PasswordNeeded));
    assert_eq!(kinds(), (needed, needed));
    archive::set_password(&archive, Some(Secret("wrong".into())));
    let wrong = Some((PASSWORD_CODE, PlatformErrorKind::WrongPassword));
    assert_eq!(kinds(), (wrong, wrong));
    archive::set_password(&archive, Some(Secret("correct horse".into())));
    assert_eq!(kinds(), (None, None));
    assert_eq!((t.read("all/readme.md"), t.read("one/readme.md")), (b"hello archive".to_vec(), b"hello archive".to_vec()));
}

pub fn raw_zip(entries: &[(&[u8], &[u8], u16)]) -> Vec<u8> {
    let (mut out, mut cd) = (Vec::new(), Vec::new());
    for &(name, data, flags) in entries {
        let crc = crc32fast::hash(data);
        let at = out.len() as u32;
        let common = |v: &mut Vec<u8>| {
            v.extend_from_slice(&20u16.to_le_bytes());
            v.extend_from_slice(&flags.to_le_bytes());
            v.extend_from_slice(&[0, 0, 0, 0, 0x21, 0x58]);
            v.extend_from_slice(&crc.to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&(name.len() as u16).to_le_bytes());
            v.extend_from_slice(&0u16.to_le_bytes());
        };
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        common(&mut out);
        out.extend_from_slice(name);
        out.extend_from_slice(data);
        cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        common(&mut cd);
        cd.extend_from_slice(&[0; 6]);
        cd.extend_from_slice(&0x20u32.to_le_bytes());
        cd.extend_from_slice(&at.to_le_bytes());
        cd.extend_from_slice(name);
    }
    let cd_at = out.len() as u32;
    out.extend_from_slice(&cd);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(cd.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd_at.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[test]
fn incomplete_zip_directory_fields_are_not_accepted_as_valid_entries() {
    let t = Temp::new("short-fields");
    for (name, field) in [("extra.zip", 30), ("comment.zip", 32)] {
        let mut zip = raw_zip(&[(b"note", b"one", 0)]);
        let cd = zip.windows(4).position(|w| w == 0x0201_4b50u32.to_le_bytes()).unwrap();
        zip[cd + field..cd + field + 2].copy_from_slice(&1u16.to_le_bytes());
        t.write(name, &zip);
        assert!(names(&t.fs(name)).is_err(), "{name}");
    }
}

#[test]
fn short_archive_content_never_replaces_an_existing_file() {
    let t = Temp::new("short-data");
    let mut zip = raw_zip(&[(b"note", b"new", 0)]);
    let cd = zip.windows(4).position(|w| w == 0x0201_4b50u32.to_le_bytes()).unwrap();
    zip[cd + 24..cd + 28].copy_from_slice(&4u32.to_le_bytes());
    t.write("short.zip", &zip);
    t.write("out/note", b"old");
    let result = extract(&t.fs("short.zip"), &t.fs("out"), Place::Here);
    assert_eq!(t.read("out/note"), b"old");
    assert!(result.error.is_some());
    assert_eq!(fs::read_dir(t.path("out")).unwrap().count(), 1);
}

#[test]
fn zip_listing_handles_entries_separated_by_a_full_zip_comment() {
    let t = Temp::new("large-zip-comment");
    let mut zip = raw_zip(&[(b"Photos/one", b"xy", 0), (b"photos/two", b"z", 0)]);
    let eocd = zip.len() - 22;
    let cd = u32::from_le_bytes(zip[eocd + 16..eocd + 20].try_into().unwrap()) as usize;
    let comment_len = u16::MAX;
    zip[cd + 32..cd + 34].copy_from_slice(&comment_len.to_le_bytes());
    let cd_len = (eocd - cd) as u32 + u32::from(comment_len);
    zip[eocd + 12..eocd + 16].copy_from_slice(&cd_len.to_le_bytes());
    let comment_at = cd + 46 + b"Photos/one".len();
    zip.splice(comment_at..comment_at, std::iter::repeat_n(b'x', usize::from(comment_len)));
    t.write("comments.zip", &zip);
    assert_eq!(names(&t.fs("comments.zip")).unwrap(), [("Photos".to_owned(), 3, true)]);
    assert_eq!(names(&t.fs("comments.zip/photos")).unwrap(), [("one".to_owned(), 2, false), ("two".to_owned(), 1, false)]);
}

#[test]
fn hostile_names_never_leave_the_target() {
    let t = Temp::new("slip");
    let bad: [&[u8]; 9] = [b"../evil.txt", b"..\\evil2.txt", b"/abs.txt", b"C:/Windows/evil.dll", b"\\\\server\\share\\x", b"ok/file.txt:stream", b"ok/CON", b"ok/trailing. ", b"ok/link"];
    let mut entries: Vec<(&[u8], &[u8], u16)> = bad.iter().map(|n| (*n, &b"pwned"[..], 0)).collect();
    entries.push((b"ok/fine.txt", b"fine", 0));
    t.write("evil.zip", &raw_zip(&entries));
    let listed = names(&t.fs("evil.zip/ok")).unwrap();
    let unix_only: &[&str] = if cfg!(windows) { &[] } else { &["CON", "file.txt:stream", "trailing. "] };
    let mut want = [&["fine.txt", "link"][..], unix_only].concat();
    want.sort();
    let mut got: Vec<&str> = listed.iter().map(|(n, ..)| n.as_str()).collect();
    got.sort();
    assert_eq!(got, want);
    let out = extract(&t.fs("evil.zip"), &t.fs("x/target"), Place::Here);
    assert!(out.error.as_ref().is_some_and(|e| e.message.contains("unsafe names")), "{:?}", out.error);
    assert_eq!(t.read("x/target/ok/fine.txt"), b"fine");
    assert!(!t.path("x/evil.txt").exists() && !t.path("evil.txt").exists() && !t.path("x/evil2.txt").exists());
    let mut all = Vec::new();
    let mut stack = vec![t.path("x")];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(d).unwrap().flatten() {
            if e.path().is_dir() {
                stack.push(e.path());
            } else {
                all.push(e.path());
            }
        }
    }
    assert_eq!(all.len(), if cfg!(windows) { 2 } else { 6 }, "Linux also extracts C:/Windows/evil.dll as a folder named C: {all:?}");
}

#[test]
fn extraction_keeps_preexisting_staging_files_on_a_name_collision() {
    let t = Temp::new("occupied");
    t.write("data.zip", &raw_zip(&[(b"note", b"new", 0)]));
    t.write("data.rar", &raw_rar(&[("note", b"new", false)]));
    t.write("extra", b"more");
    t.write("out/data.zip", &raw_zip(&[(b"note", b"old", 0)]));
    t.write("out/note", b"old");
    let first = extract::next_part() + 1;
    let occupied: Vec<_> = (first..first + 32).map(|id| format!("out/~{}-{id}.flit-part", std::process::id())).collect();
    for path in &occupied {
        t.write(path, b"busy");
    }
    let zip = extract(&t.fs("data.zip"), &t.fs("out"), Place::Here);
    let rar = extract(&t.fs("data.rar"), &t.fs("out"), Place::Here);
    let _ = run(FileOp::Copy { items: vec![t.fs("extra")], dest: t.fs("out/data.zip") }, Resolve::Replace);
    assert_eq!(occupied.iter().filter(|path| fs::read(t.path(path)).is_ok_and(|data| data == b"busy")).count(), occupied.len());
    for path in occupied {
        assert_eq!(t.read(&path), b"busy");
    }
    assert_eq!(t.read("out/note"), if zip.error.is_some() && rar.error.is_some() { b"old" } else { b"new" });
}

#[test]
fn nested_extraction_checks_each_directory_once() {
    let t = Temp::new("prefix");
    let mut checks = Vec::new();
    for (depth, step) in [(8, 1), (32, 1), (64, 1), (16, 4)] {
        let paths: Vec<_> = (step..=depth).step_by(step).map(|i| "d/".repeat(i)).collect();
        let entries: Vec<_> = paths.iter().map(|name| (name.as_bytes(), b"".as_slice(), 0)).collect();
        let name = format!("nested-{depth}.zip");
        let dest = format!("out-{depth}");
        t.write(&name, &raw_zip(&entries));
        fs::create_dir(t.path(&dest)).unwrap();
        let (archive, dir) = (t.fs(&name), t.fs(&dest));
        DIRECTORY_CHECKS.set(0);
        let result = extract(&archive, &dir, Place::Here);
        assert!(result.error.is_none(), "{:?}", result.error);
        checks.push(DIRECTORY_CHECKS.get());
        assert!(t.path(&dest).join("d/".repeat(depth)).is_dir());
    }
    assert_eq!(checks, [8, 32, 64, 16]);
}

#[test]
fn extraction_keeps_directory_links_intact_and_skips_their_contents() {
    let t = Temp::new("linked-directory");
    t.write("data.zip", &raw_zip(&[(b"sub/folder/note", b"new", 0)]));
    t.write("out/existing/folder/note", b"old");
    #[cfg(unix)]
    std::os::unix::fs::symlink(t.path("out/existing"), t.path("out/sub")).unwrap();
    #[cfg(windows)]
    if let Err(e) = std::os::windows::fs::symlink_dir(t.path("out/existing"), t.path("out/sub")) {
        if e.raw_os_error() == Some(1314) {
            return;
        }
        panic!("{e}");
    }
    let out = extract(&t.fs("data.zip"), &t.fs("out"), Place::Here);
    assert_eq!(t.read("out/existing/folder/note"), b"old");
    assert!(out.error.is_some());
    assert!(t.path("out/sub").is_symlink());
    t.write("sub.zip", &raw_zip(&[(b"folder/note", b"new", 0)]));
    let out = extract(&t.fs("sub.zip"), &t.fs("out"), Place::OwnFolder);
    assert_eq!(t.read("out/existing/folder/note"), b"old");
    assert!(out.error.is_some());
}

#[test]
#[cfg(windows)]
fn automatic_folders_accept_long_windows_unicode_stems() {
    let t = Temp::new("unicode-stem");
    let data = raw_zip(&[(b"a", b"one", 0), (b"b", b"two", 0)]);
    for len in [127, 128] {
        let stem = "я".repeat(len);
        let name = format!("{stem}.zip");
        t.write(&name, &data);
        for (dir, place) in [("own", Place::OwnFolder), ("smart", Place::Smart)] {
            let result = extract(&t.fs(&name), &t.fs(dir), place);
            assert!(result.error.is_none(), "{dir} {len}: {:?}", result.error);
            assert_eq!(t.read(&format!("{dir}/{stem}/a")), b"one");
            assert_eq!(t.read(&format!("{dir}/{stem}/b")), b"two");
        }
    }
}

#[test]
fn an_automatic_extraction_folder_must_be_a_child_of_the_destination() {
    let t = Temp::new("automatic");
    t.write("...zip", &raw_zip(&[(b"note", b"new", 0)]));
    fs::create_dir_all(t.path("out")).unwrap();
    let out = extract(&t.fs("...zip"), &t.fs("out"), Place::OwnFolder);
    assert!(out.error.is_some());
    assert!(!t.path("note").exists());
}

#[test]
fn decompression_bombs_and_full_disks_are_refused() {
    let t = Temp::new("bomb");
    let mut zip = raw_zip(&[(b"huge.bin", b"tiny", 0)]);
    let cd = zip.windows(4).position(|w| w == 0x0201_4b50u32.to_le_bytes()).unwrap();
    zip[cd + 24..cd + 28].copy_from_slice(&0xF000_0000u32.to_le_bytes());
    t.write("bomb.zip", &zip);
    let out = extract(&t.fs("bomb.zip"), &t.fs("out"), Place::Here);
    assert!(out.error.as_ref().is_some_and(|e| e.message.contains("decompression bomb")), "{:?}", out.error);
    assert!(!t.path("out/huge.bin").exists());
    let small = |_: &Path| Some(1000u64);
    t.write("data.txt", &vec![b'a'; 5000]);
    compress(vec![t.fs("data.txt")], t.fs("data.zip"), Format::Zip, None);
    let tight = Env { utc_offset: 0, free_space: &small };
    let op = FileOp::Archive(ArchiveOp::Extract { archives: vec![t.fs("data.zip")], dest: Some(t.fs("full")), place: Place::Here });
    let out = file_op(&op, &Job::detached(Resolve::Replace), &tight).unwrap();
    assert!(out.error.as_ref().is_some_and(|e| e.message.contains("Not enough free space")), "{:?}", out.error);
    compress(vec![t.fs("data.txt")], t.fs("data.txt.gz"), Format::Gz, None);
    let op = FileOp::Archive(ArchiveOp::Extract { archives: vec![t.fs("data.txt.gz")], dest: Some(t.fs("gz")), place: Place::Here });
    let out = file_op(&op, &Job::detached(Resolve::Replace), &tight).unwrap();
    assert!(out.error.as_ref().is_some_and(|e| e.message.contains("Not enough free space")), "{:?}", out.error);
    assert!(!t.path("gz/data.txt").exists());
}

#[test]
fn legacy_names_are_decoded_and_can_be_switched() {
    let t = Temp::new("cp866");
    let dos = |s: &str| encoding_rs::IBM866.encode(s).0.into_owned();
    let (a, b) = (dos("Отчёт за квартал.txt"), dos("Фото/лето.jpg"));
    t.write("old.zip", &raw_zip(&[(&a, b"1", 0), (&b, b"22", 0), ("Новый.txt".as_bytes(), b"3", 0x800)]));
    let zip = t.fs("old.zip");
    assert_eq!(names(&zip).unwrap().iter().map(|(n, ..)| n.as_str()).collect::<Vec<_>>(), ["Новый.txt", "Отчёт за квартал.txt", "Фото"]);
    assert_eq!(archive::detected_encoding(&zip), Some(Encoding::Cp866));
    archive::choose_encoding(&zip, Some(Encoding::Cp437));
    assert!(names(&zip).unwrap().iter().any(|(n, ..)| n.starts_with("ÄΓτ")));
    archive::choose_encoding(&zip, None);
    let out = extract(&zip, &t.fs("out"), Place::Here);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(t.read("out/Фото/лето.jpg"), b"22");
}

#[test]
fn files_are_added_to_zips_and_copied_out_of_them() {
    let t = Temp::new("add");
    let items = sample(&t);
    let zip = t.fs("a.zip");
    compress(items, zip.clone(), Format::Zip, None);
    t.write("new/note.txt", b"added");
    let dest = zip.join("Документы".as_bytes());
    let out = run(FileOp::Copy { items: vec![t.fs("new/note.txt")], dest: dest.clone() }, Resolve::Replace);
    assert!(out.error.is_none() && out.items.is_empty(), "{:?}", out.error);
    assert!(names(&dest).unwrap().iter().any(|(n, s, _)| n == "note.txt" && *s == 5));
    t.write("new/note.txt", b"replaced!");
    run(FileOp::Copy { items: vec![t.fs("new/note.txt")], dest: dest.clone() }, Resolve::Replace);
    run(FileOp::Copy { items: vec![t.fs("new/note.txt")], dest: dest.clone() }, Resolve::KeepBoth);
    let listed = names(&dest).unwrap();
    assert!(listed.contains(&("note.txt".to_owned(), 9, false)) && listed.contains(&("note (2).txt".to_owned(), 9, false)), "{listed:?}");
    let picks = vec![dest.join(b"note.txt"), dest.join(b"deep")];
    let out = run(FileOp::Copy { items: picks.clone(), dest: t.fs("copied") }, Resolve::Replace);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.items.len(), 2);
    assert!(out.items.contains(&(picks[0].clone(), t.fs("copied/note.txt"))) && out.items.contains(&(picks[1].clone(), t.fs("copied/deep"))), "{:?}", out.items);
    assert_eq!(t.read("copied/note.txt"), b"replaced!");
    assert_eq!(t.read("copied/deep/data.bin").len(), 200_000);
    let again = run(FileOp::Copy { items: vec![picks[0].clone()], dest: t.fs("copied") }, Resolve::KeepBoth);
    assert_eq!(again.items, vec![(picks[0].clone(), t.fs("copied/note (2).txt"))]);
    let refused = run(FileOp::Trash(vec![picks[0].clone()]), Resolve::Replace);
    assert_eq!(refused.error.map(|e| e.message), Some(flit_core::i18n::S::ErrorsArchiveInside.en().to_owned()));
    assert!(file_op(&FileOp::Trash(vec![zip.clone()]), &Job::detached(Resolve::Replace), &env()).is_none());
}

#[test]
fn smart_extraction_avoids_double_folders() {
    let t = Temp::new("smart");
    t.write("one/inner/a.txt", b"a");
    compress(vec![t.fs("one")], t.fs("one.zip"), Format::Zip, None);
    t.write("two/x.txt", b"x");
    t.write("two/y.txt", b"y");
    compress(vec![t.fs("two/x.txt"), t.fs("two/y.txt")], t.fs("two.zip"), Format::Zip, None);
    let smart = |a: &str| run(FileOp::Archive(ArchiveOp::Extract { archives: vec![t.fs(a)], dest: Some(t.fs("out")), place: Place::Smart }), Resolve::Replace);
    assert_eq!(smart("one.zip").items, vec![(t.fs("one.zip"), t.fs("out/one"))]);
    assert_eq!(smart("two.zip").items, vec![(t.fs("two.zip"), t.fs("out/two"))]);
    assert_eq!(t.read("out/one/inner/a.txt"), b"a");
    assert_eq!(t.read("out/two/y.txt"), b"y");
}

#[test]
fn volumes_split_the_archive_into_parts() {
    let t = Temp::new("vol");
    let noise: Vec<u8> = (0..300_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    t.write("noise.bin", &noise);
    let options = Compression { format: Format::Zip, level: 0, volume: 100_000, ..Compression::default() };
    let out = run(FileOp::Archive(ArchiveOp::Compress { items: vec![t.fs("noise.bin")], archive: t.fs("n.zip"), options }), Resolve::Replace);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.items.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>(), vec![t.fs("n.zip.001"), t.fs("n.zip.002"), t.fs("n.zip.003"), t.fs("n.zip.004")]);
    let joined: Vec<u8> = (1..=4).flat_map(|k| t.read(&format!("n.zip.{k:03}"))).collect();
    t.write("joined.zip", &joined);
    let mut z = zip::ZipArchive::new(fs::File::open(t.path("joined.zip")).unwrap()).unwrap();
    let mut back = Vec::new();
    z.by_index(0).unwrap().read_to_end(&mut back).unwrap();
    assert_eq!(back, noise);
}

#[path = "rar.rs"]
mod rar;
pub use rar::raw_rar;

fn zstd(data: &[u8]) -> Vec<u8> {
    ruzstd::encoding::compress_to_vec(data, ruzstd::encoding::CompressionLevel::Fastest)
}

#[test]
fn zstandard_archives_are_listed_and_extracted() {
    let t = Temp::new("zst");
    let items = sample(&t);
    compress(items, t.fs("plain.tar"), Format::Tar, None);
    let tar = t.read("plain.tar");
    let mut packed = zstd(&tar[..tar.len() / 3]);
    packed.extend_from_slice(&[0x5a, 0x2a, 0x4d, 0x18, 2, 0, 0, 0, 7, 7]);
    packed.extend_from_slice(&zstd(&tar[tar.len() / 3..]));
    for name in ["a.tar.zst", "b.tzst", "c.zst"] {
        t.write(name, &packed);
        let archive = t.fs(name);
        assert_eq!(names(&archive).unwrap().iter().map(|(n, ..)| n.as_str()).collect::<Vec<_>>(), ["empty", "readme.md", "Документы"], "{name}");
        let out = extract(&archive, &t.fs(&format!("out-{name}")), Place::Here);
        assert!(out.error.is_none(), "{:?}", out.error);
        assert_eq!(t.read(&format!("out-{name}/Документы/deep/data.bin")), t.read("src/Документы/deep/data.bin"));
    }
    t.write("big.log", &b"line of text\n".repeat(10_000));
    t.write("big.log.zst", &zstd(&t.read("big.log")));
    assert_eq!(names(&t.fs("big.log.zst")).unwrap(), vec![("big.log".to_owned(), 130_000, false)]);
    let out = extract(&t.fs("big.log.zst"), &t.fs("single"), Place::Here);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(t.read("single/big.log"), t.read("big.log"));
    let mut sized = vec![0x28, 0xb5, 0x2f, 0xfd, 0xa0];
    sized.extend_from_slice(&0x1234_5678u32.to_le_bytes());
    assert_eq!(crate::zstd::content_size(&sized), Some(0x1234_5678));
    assert_eq!(crate::zstd::content_size(&[0x28, 0xb5, 0x2f, 0xfd, 0x20, 0x7f]), Some(0x7f));
    assert_eq!(crate::zstd::content_size(&[0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x00]), None);
    assert_eq!(crate::zstd::content_size(&[0x28, 0xb5, 0x2f, 0xfd, 0xe0]), None);
    t.write("broken.tar.zst", &packed[..packed.len() / 2]);
    let out = extract(&t.fs("broken.tar.zst"), &t.fs("broken"), Place::Here);
    assert!(out.error.is_some());
}

#[test]
fn rar_archives_are_listed_and_extracted() {
    let t = Temp::new("rar");
    t.write("old.rar", &raw_rar(&[("docs", b"", true), ("docs\\a.txt", b"alpha", false), ("b.txt", b"beta!", false)]));
    let rar = t.fs("old.rar");
    assert_eq!(names(&rar).unwrap(), vec![("b.txt".to_owned(), 5, false), ("docs".to_owned(), 5, true)]);
    assert_eq!(names(&rar.join(b"docs")).unwrap(), vec![("a.txt".to_owned(), 5, false)]);
    let out = extract(&rar, &t.fs("out"), Place::Here);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(t.read("out/docs/a.txt"), b"alpha");
    assert_eq!(t.read("out/b.txt"), b"beta!");
}

#[test]
fn opening_an_entry_extracts_it_alone_to_a_fresh_temporary_folder() {
    let t = Temp::new("open");
    let items = sample(&t);
    let archive = t.fs("a.zip");
    compress(items, archive.clone(), Format::Zip, None);
    let item = archive.join("Документы".as_bytes()).join("отчёт.txt".as_bytes());
    let first = run(FileOp::Archive(ArchiveOp::Open { item: item.clone() }), Resolve::Skip);
    let second = run(FileOp::Archive(ArchiveOp::Open { item: item.clone() }), Resolve::Skip);
    assert!(first.error.is_none() && second.error.is_none(), "{:?}", first.error);
    let (from, to) = first.items[0].clone();
    assert_eq!((from, first.items.len()), (item, 1));
    assert_ne!(to, second.items[0].1);
    let opened = std_path(&to);
    assert_eq!(fs::read(&opened).unwrap(), "квартальный отчёт".as_bytes());
    assert_eq!(fs::read_dir(opened.parent().unwrap()).unwrap().count(), 1);
    for (_, to) in first.items.iter().chain(&second.items) {
        let _ = fs::remove_dir_all(std_path(to).parent().unwrap());
    }
    let outside = run(FileOp::Archive(ArchiveOp::Open { item: archive }), Resolve::Skip);
    assert!(outside.error.is_some());
}

#[test]
fn zone_ids_are_read_from_ansi_or_utf16_streams() {
    assert_eq!(zone::zone_id(b"[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://example.com/a.zip\r\n"), Some(3));
    let wide: Vec<u8> = [0xFF, 0xFE].into_iter().chain("[ZoneTransfer]\r\nzoneid = 4\r\n".encode_utf16().flat_map(u16::to_le_bytes)).collect();
    assert_eq!(zone::zone_id(&wide), Some(4));
    assert_eq!(zone::zone_id(b"[ZoneTransfer]\r\nHostUrl=https://example.com/\r\n"), None);
    assert_eq!(zone::zone_id(b"ZoneId=internet"), None);
    assert_eq!(zone::zone_id(b""), None);
}

#[cfg(windows)]
#[test]
fn extracted_and_opened_files_inherit_the_mark_of_the_web() {
    let t = Temp::new("motw");
    let items = sample(&t);
    for rel in ["src/readme.md", "src/Документы/отчёт.txt", "src/Документы/deep/data.bin"] {
        stamp(&t.path(rel));
    }
    let modified = |rel: &str| fs::metadata(t.path(rel)).unwrap().modified().unwrap();
    let zone = b"[ZoneTransfer]\r\nZoneId=3\r\nReferrerUrl=https://example.com/files\r\nHostUrl=https://example.com/files/a.zip\r\n";
    let mark = |rel: &str| fs::read(format!("{}:Zone.Identifier", t.path(rel).display())).ok();
    let set_mark = |rel: &str| fs::write(format!("{}:Zone.Identifier", t.path(rel).display()), zone).is_ok();
    t.write("old.rar", &raw_rar(&[("docs", b"", true), ("docs\\a.txt", b"alpha", false), ("b.txt", b"beta!", false)]));
    let plain = extract(&t.fs("old.rar"), &t.fs("plain"), Place::Here);
    assert!(plain.error.is_none(), "{:?}", plain.error);
    assert_eq!(mark("plain/docs/a.txt"), None, "an archive without a mark leaves none");
    if !set_mark("old.rar") {
        return;
    }
    let rar = extract(&t.fs("old.rar"), &t.fs("rar"), Place::Here);
    assert!(rar.error.is_none(), "{:?}", rar.error);
    assert_eq!((mark("rar/docs/a.txt"), mark("rar/b.txt")), (Some(zone.to_vec()), Some(zone.to_vec())));
    assert_eq!(mark("rar/docs"), None, "folders stay unmarked like in Explorer");
    assert_eq!((modified("rar/docs/a.txt"), modified("rar/b.txt")), (modified("plain/docs/a.txt"), modified("plain/b.txt")));
    for (format, ext) in [(Format::Zip, "zip"), (Format::SevenZ, "7z"), (Format::Tar, "tar")] {
        let name = format!("a.{ext}");
        compress(items.clone(), t.fs(&name), format, None);
        assert!(set_mark(&name));
        let out = extract(&t.fs(&name), &t.fs(&format!("out-{ext}")), Place::OwnFolder);
        assert!(out.error.is_none(), "{ext}: {:?}", out.error);
        for rel in ["a/readme.md", "a/Документы/отчёт.txt", "a/Документы/deep/data.bin"] {
            assert_eq!(mark(&format!("out-{ext}/{rel}")), Some(zone.to_vec()), "{ext}: {rel}");
            assert_eq!(modified(&format!("out-{ext}/{rel}")), modified(&rel.replacen('a', "src", 1)), "{ext}: {rel}");
        }
        let opened = run(FileOp::Archive(ArchiveOp::Open { item: t.fs(&name).join(b"readme.md") }), Resolve::Skip);
        let (_, temp) = opened.items.first().cloned().expect("an opened entry");
        let marked = fs::read(format!("{}:Zone.Identifier", std_path(&temp).display())).ok();
        let _ = fs::remove_dir_all(std_path(&temp).parent().unwrap());
        assert_eq!(marked, Some(zone.to_vec()), "{ext}: a member opened through a temporary file keeps the mark");
    }
}

#[cfg(windows)]
#[test]
fn unreadable_files_are_skipped_on_request() {
    use std::os::windows::fs::OpenOptionsExt;
    let t = Temp::new("locked");
    t.write("dir/free.txt", b"free");
    t.write("dir/locked.txt", b"locked");
    let _hold = fs::OpenOptions::new().read(true).share_mode(0).open(t.path("dir/locked.txt")).unwrap();
    for (format, ext) in [(Format::Zip, "zip"), (Format::SevenZ, "7z"), (Format::Tar, "tar")] {
        let archive = t.fs(&format!("d.{ext}"));
        let options = Compression { format, level: 1, ..Compression::default() };
        let out = run(FileOp::Archive(ArchiveOp::Compress { items: vec![t.fs("dir")], archive: archive.clone(), options }), Resolve::Skip);
        assert!(out.error.is_none(), "{ext}: {:?}", out.error);
        let listed = names(&archive.join(b"dir")).unwrap();
        assert_eq!(listed.iter().map(|(n, ..)| n.as_str()).collect::<Vec<_>>(), ["free.txt"], "{ext}");
    }
}

#[test]
fn os_error_codes_map_on_this_system() {
    let missing = std::fs::File::open(std::env::temp_dir().join("flit-archive-no-such-file")).unwrap_err();
    assert_eq!(fs_error(io_error(missing)).kind, FsErrorKind::NotFound);
    assert_eq!(fs_error(PlatformError::new(PASSWORD_CODE, "x")).kind, FsErrorKind::AccessDenied);
    assert_eq!(fs_error(PlatformError::new(-1, "x")).kind, FsErrorKind::Other);
    #[cfg(unix)]
    assert_eq!(fs_error(PlatformError::new(13, "x")).kind, FsErrorKind::AccessDenied);
    #[cfg(windows)]
    assert_eq!(fs_error(PlatformError::new(5, "x")).kind, FsErrorKind::AccessDenied);
}

#[cfg(unix)]
#[test]
fn std_path_keeps_non_utf8_bytes() {
    use std::os::unix::ffi::OsStrExt;
    let p = FsPath::parse_bytes(b"/tmp/caf\xe9").unwrap();
    assert_eq!(std_path(&p).as_os_str().as_bytes(), b"/tmp/caf\xe9");
}

fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0u16, |mut crc, &b| {
        crc ^= b as u16;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xA001 } else { crc >> 1 };
        }
        crc
    })
}

fn lh0(name: impl AsRef<[u8]>, data: &[u8], crc: u16) -> Vec<u8> {
    let name = name.as_ref();
    let mut h = b"-lh0-".to_vec();
    h.extend((data.len() as u32).to_le_bytes());
    h.extend((data.len() as u32).to_le_bytes());
    h.extend(0x5A21_6000u32.to_le_bytes());
    h.extend([0x20, 0, name.len() as u8]);
    h.extend(name);
    h.extend(crc.to_le_bytes());
    let sum = h.iter().fold(0u8, |s, &b| s.wrapping_add(b));
    let mut out = vec![h.len() as u8, sum];
    out.extend(h);
    out.extend(data);
    out
}

#[test]
fn lzh_lists_as_a_folder_and_extracts_with_a_crc_check() {
    let t = Temp::new("lzh");
    let mut lzh = lh0("docs\\note.txt", b"stored in lha", crc16(b"stored in lha"));
    lzh.extend(lh0("top.bin", b"0123456789", crc16(b"0123456789")));
    lzh.push(0);
    t.write("a.lzh", &lzh);
    assert_eq!(flit_core::archive::browsable(b"a.lzh"), Some(Format::Lzh));
    assert_eq!(names(&t.fs("a.lzh")).unwrap(), vec![("docs".to_owned(), 13, true), ("top.bin".to_owned(), 10, false)]);
    let out = extract(&t.fs("a.lzh"), &t.fs("out"), Place::Here);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(t.read("out/docs/note.txt"), b"stored in lha");
    assert_eq!(t.read("out/top.bin"), b"0123456789");
    let mut bad = lh0("bad.txt", b"payload", crc16(b"payload") ^ 1);
    bad.push(0);
    t.write("bad.lzh", &bad);
    assert!(extract(&t.fs("bad.lzh"), &t.fs("bad"), Place::Here).error.is_some());
}

#[test]
fn seven_z_word_size_changes_the_stream_and_still_extracts() {
    let t = Temp::new("word");
    let mut seed = 7u64;
    let text: Vec<u8> = (0..60_000)
        .flat_map(|_| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            format!("word{} ", (seed >> 33) % 300).into_bytes()
        })
        .collect();
    t.write("src/text.txt", &text);
    let mut sizes = Vec::new();
    for word in [8, 273] {
        let archive = t.fs(&format!("w{word}.7z"));
        let options = Compression { format: Format::SevenZ, level: 9, word, threads: 1, ..Compression::default() };
        let out = run(FileOp::Archive(ArchiveOp::Compress { items: vec![t.fs("src/text.txt")], archive: archive.clone(), options }), Resolve::Replace);
        assert!(out.error.is_none(), "{:?}", out.error);
        assert!(extract(&archive, &t.fs(&format!("out{word}")), Place::Here).error.is_none());
        assert_eq!(t.read(&format!("out{word}/text.txt")), t.read("src/text.txt"));
        sizes.push(fs::metadata(t.path(&format!("w{word}.7z"))).unwrap().len());
    }
    assert_ne!(sizes[0], sizes[1]);
}

#[test]
fn package_formats_browse_like_zip_and_documents_open_as_folder_only() {
    for name in ["app.jar", "app.apk", "app.msix", "app.appx", "lib.nupkg", "ext.vsix", "x.LHA"] {
        assert!(flit_core::archive::browsable(name.as_bytes()).is_some(), "{name}");
    }
    for name in ["a.docx", "b.epub", "c.odt"] {
        assert!(flit_core::archive::browsable(name.as_bytes()).is_none(), "{name}");
        assert_eq!(flit_core::archive::format_of(name.as_bytes()), Some(Format::Zip), "{name}");
    }
}
#[test]
fn large_files_split_into_parallel_chunks_extract_intact() {
    let t = Temp::new("pzip");
    let words: Vec<u8> = (0..3_500_000u32).map(|i| b"abcdefgh ijk lmnop"[(i.wrapping_mul(2_654_435_761) >> 28) as usize]).collect();
    t.write("src/big.txt", &words);
    t.write("src/exact.bin", &vec![7u8; 1 << 20]);
    t.write("src/empty.txt", b"");
    for level in [0, 6] {
        let archive = t.fs(&format!("l{level}.zip"));
        let options = Compression { format: Format::Zip, level, threads: 4, ..Compression::default() };
        let out = run(FileOp::Archive(ArchiveOp::Compress { items: vec![t.fs("src")], archive: archive.clone(), options }), Resolve::Replace);
        assert!(out.error.is_none(), "{:?}", out.error);
        let mut z = zip::ZipArchive::new(fs::File::open(t.path(&format!("l{level}.zip"))).unwrap()).unwrap();
        let mut got = Vec::new();
        z.by_name("src/big.txt").unwrap().read_to_end(&mut got).unwrap();
        assert_eq!(got, words);
        let out = extract(&archive, &t.fs(&format!("out{level}")), Place::Here);
        assert!(out.error.is_none(), "{:?}", out.error);
        assert_eq!(t.read(&format!("out{level}/src/exact.bin")), vec![7u8; 1 << 20]);
        assert!(t.path(&format!("out{level}/src/empty.txt")).is_file());
    }
}

#[test]
fn gzip_and_tar_gz_compress_in_parallel_chunks_and_extract_intact() {
    let t = Temp::new("pgz");
    let words: Vec<u8> = (0..3_500_000u32).map(|i| b"abcdefgh ijk lmnop"[(i.wrapping_mul(2_654_435_761) >> 28) as usize]).collect();
    t.write("src/big.txt", &words);
    t.write("src/exact.bin", &vec![7u8; 1 << 20]);
    for (level, format, items, name) in [(6, Format::Gz, vec![t.fs("src/big.txt")], "big.txt.gz"), (0, Format::Gz, vec![t.fs("src/big.txt")], "stored.txt.gz"), (6, Format::TarGz, vec![t.fs("src")], "src.tar.gz")] {
        let archive = t.fs(name);
        let options = Compression { format, level, threads: 4, ..Compression::default() };
        let out = run(FileOp::Archive(ArchiveOp::Compress { items, archive: archive.clone(), options }), Resolve::Replace);
        assert!(out.error.is_none(), "{:?}", out.error);
        let mut plain = Vec::new();
        flate2::read::GzDecoder::new(fs::File::open(t.path(name)).unwrap()).read_to_end(&mut plain).unwrap();
        assert!(plain.len() >= words.len(), "{name}");
        let out = extract(&archive, &t.fs(&format!("out-{name}")), Place::Here);
        assert!(out.error.is_none(), "{:?}", out.error);
    }
    assert_eq!(t.read("out-big.txt.gz/big.txt"), words);
    assert_eq!(t.read("out-stored.txt.gz/big.txt"), words);
    assert_eq!(t.read("out-src.tar.gz/src/big.txt"), words);
    assert_eq!(t.read("out-src.tar.gz/src/exact.bin"), vec![7u8; 1 << 20]);
}

#[path = "add.rs"]
mod add;

#[path = "rar_entries.rs"]
mod rar_entries;

#[path = "sources.rs"]
mod sources;

#[cfg(unix)]
#[path = "modes.rs"]
mod modes;

fn stamp(path: &Path) {
    fs::File::options().write(true).open(path).unwrap().set_modified(UNIX_EPOCH + std::time::Duration::from_secs(981_173_106)).unwrap();
}

#[test]
fn archive_cli_route_reads_the_zip_as_a_folder() {
    let dir = Temp::new("archive-cli");
    dir.write("entry.txt", b"inside");
    let zip = dir.fs("archive.zip");
    compress(vec![dir.fs("entry.txt")], zip, Format::Zip, None);
    let args = vec![b"archive.zip".to_vec()];
    let command = flit_core::open::parse_args(&args, Some(dir.fs("").as_bytes().to_vec()));
    let (routes, errors) = flit_core::open::routes_for(&command, &|_| None, cfg!(unix));
    assert!(errors.is_empty());
    assert_eq!(routes.len(), 1);
    assert_eq!(names(routes[0].folder.path()).unwrap(), vec![("entry.txt".into(), 6, false)]);
    assert!(flit_core::archive::browsable(b"entry.txt").is_none());
}

#[test]
fn archive_preview_reads_modes_and_counts_files_beyond_the_visible_prefix() {
    let dir = Temp::new("preview");
    let mut tar = tar::Builder::new(Vec::new());
    for (name, mode, size) in [("bin/", 0o755, 0), ("bin/start", 0o751, 4)] {
        let mut h = tar::Header::new_ustar();
        h.set_mode(mode);
        h.set_size(size);
        if name.ends_with('/') {
            h.set_entry_type(tar::EntryType::Directory);
        }
        h.set_cksum();
        tar.append_data(&mut h, name, &b"data"[..size as usize]).unwrap();
    }
    let payload = tar.into_inner().unwrap();
    dir.write("bundle.tar", &payload);
    dir.write("backup.tar.zst", &zstd(&payload));
    let info = preview(&dir.fs("bundle.tar")).unwrap();
    assert_eq!(info.unpacked, Some(4));
    assert_eq!(info.rows[0], ArchiveRow { name: "bin".into(), dir: true, size: None, mode: Some(0o755) });
    assert_eq!(info.rows[1], ArchiveRow { name: "bin/start".into(), dir: false, size: Some(4), mode: Some(0o751) });
    let zst = preview(&dir.fs("backup.tar.zst")).unwrap();
    assert_eq!(zst.format, Format::TarZst);
    assert_eq!(zst.unpacked, info.unpacked);
    assert_eq!(zst.rows, info.rows);
    let stream = [zstd(b"part one"), zstd(b"part two")].concat();
    dir.write("notes.txt.zst", &stream);
    assert_eq!(preview(&dir.fs("notes.txt.zst")).unwrap().unpacked, Some(16));
    let names: Vec<_> = (0..400).map(|k| format!("long-name-of-an-archive-entry-{k}.txt")).collect();
    dir.write("large.zip", &raw_zip(&names.iter().map(|name| (name.as_bytes(), b"hi".as_slice(), 0)).collect::<Vec<_>>()));
    let info = preview(&dir.fs("large.zip")).unwrap();
    assert!(info.truncated && info.rows.len() < names.len());
    assert_eq!(info.unpacked, Some(800));
    assert_eq!(info.rows[0].mode, None);
    assert!(info.into_doc().is_some());
}

fn xz(data: &[u8]) -> Vec<u8> {
    let mut w = lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(1)).unwrap();
    std::io::Write::write_all(&mut w, data).unwrap();
    w.finish().unwrap()
}

fn bz2(data: &[u8]) -> Vec<u8> {
    let mut w = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
    std::io::Write::write_all(&mut w, data).unwrap();
    w.finish().unwrap()
}

#[test]
fn xz_and_bzip2_files_and_tarballs_are_listed_and_extracted() {
    let t = Temp::new("xzbz");
    let items = sample(&t);
    compress(items, t.fs("plain.tar"), Format::Tar, None);
    let tar = t.read("plain.tar");
    t.write("big.log", &b"line of text\n".repeat(10_000));
    let log = t.read("big.log");
    for (pack, ext, tar_ext) in [(xz as fn(&[u8]) -> Vec<u8>, "xz", "txz"), (bz2, "bz2", "tbz2")] {
        let packed = [pack(&tar[..tar.len() / 2]), pack(&tar[tar.len() / 2..])].concat();
        for name in [format!("a.tar.{ext}"), format!("b.{tar_ext}"), format!("c.{ext}")] {
            t.write(&name, &packed);
            let archive = t.fs(&name);
            assert_eq!(names(&archive).unwrap().iter().map(|(n, ..)| n.as_str()).collect::<Vec<_>>(), ["empty", "readme.md", "Документы"], "{name}");
            let out = extract(&archive, &t.fs(&format!("out-{name}")), Place::Here);
            assert!(out.error.is_none(), "{name}: {:?}", out.error);
            assert_eq!(t.read(&format!("out-{name}/Документы/deep/data.bin")), t.read("src/Документы/deep/data.bin"));
        }
        let single = format!("big.log.{ext}");
        t.write(&single, &pack(&log));
        assert_eq!(names(&t.fs(&single)).unwrap(), vec![("big.log".to_owned(), 130_000, false)], "{single}");
        let out = extract(&t.fs(&single), &t.fs(&format!("single-{ext}")), Place::Here);
        assert!(out.error.is_none(), "{:?}", out.error);
        assert_eq!(t.read(&format!("single-{ext}/big.log")), log);
        let preview = crate::preview(&t.fs(&single)).unwrap();
        assert_eq!(preview.rows.iter().map(|r| (r.name.as_str(), r.size)).collect::<Vec<_>>(), [("big.log", Some(130_000))]);
        t.write(&format!("broken.tar.{ext}"), &packed[..packed.len() / 3]);
        assert!(extract(&t.fs(&format!("broken.tar.{ext}")), &t.fs(&format!("broken-{ext}")), Place::Here).error.is_some());
    }
}

fn split_zip(t: &Temp, job: &Job) -> OpOutcome {
    let options = Compression { format: Format::Zip, level: 0, volume: 65536, ..Compression::default() };
    file_op(&FileOp::Archive(ArchiveOp::Compress { items: vec![t.fs("data")], archive: t.fs("n.zip"), options }), job, &env()).unwrap()
}

#[test]
fn split_checks_later_volumes_and_repeated_keep_both() {
    let t = Temp::new("occupied");
    t.write("data", &[1; 90000]);
    t.write("n.zip.002", b"other");
    assert!(split_zip(&t, &Job::detached(Resolve::Skip)).items.is_empty());
    assert!(!t.path("n.zip.001").exists());
    for i in 2..=4 {
        t.write("data", &vec![i; 90000]);
        let out = split_zip(&t, &Job::detached(Resolve::KeepBoth));
        assert_eq!(out.items[0].1, t.fs(&format!("n ({i}).zip.001")));
    }
    for i in 2..=4 {
        assert_eq!(t.read(&format!("n ({i}).zip.002"))[0], i);
    }
    assert_eq!(t.read("n.zip.002"), b"other");
}

#[test]
fn split_rolls_back_published_volumes_if_an_earlier_name_becomes_occupied() {
    use flit_core::provider::OpCtl;
    let t = Temp::new("rollback");
    t.write("data", &vec![1; 150000]);
    t.write("n.zip.002", b"other");
    t.write("n.zip.004", b"old fourth");
    t.write("n.zip.005", b"old fifth");
    let ctl = OpCtl::new(None);
    let path = t.path("n.zip.001");
    let job = Job::new(
        ctl.clone(),
        Box::new(|_| {}),
        Box::new(move |_| {
            fs::write(&path, b"concurrent").unwrap();
            ctl.answer(Resolve::Replace, true);
        }),
    );
    assert!(split_zip(&t, &job).error.is_some());
    assert_eq!(t.read("n.zip.001"), b"concurrent");
    assert_eq!(t.read("n.zip.002"), b"other");
    assert_eq!(t.read("n.zip.004"), b"old fourth");
    assert_eq!(t.read("n.zip.005"), b"old fifth");
    assert!(job.take_replaced().is_empty());
    assert_eq!(fs::read_dir(&t.0).unwrap().count(), 5);
}

#[test]
fn cancelled_split_discards_only_staging() {
    use flit_core::provider::OpCtl;
    let t = Temp::new("cancel");
    t.write("data", &[1; 90000]);
    t.write("n.zip.001", b"old");
    t.write("n.zip.002", b"other");
    let ctl = OpCtl::new(None);
    let job = Job::new(ctl.clone(), Box::new(|_| {}), Box::new(move |_| ctl.cancel()));
    assert!(split_zip(&t, &job).error.is_some());
    assert_eq!(t.read("n.zip.001"), b"old");
    assert_eq!(t.read("n.zip.002"), b"other");
    assert_eq!(fs::read_dir(&t.0).unwrap().count(), 3);
}

#[test]
fn unreadable_replacement_leaves_the_original_archive_intact() {
    use flit_core::provider::OpCtl;
    let t = Temp::new("replace");
    for (format, ext) in [(Format::Zip, "zip"), (Format::Tar, "tar"), (Format::TarGz, "tar.gz"), (Format::SevenZ, "7z")] {
        t.write("dir/a", b"old");
        let archive = t.fs(&format!("a.{ext}"));
        compress(vec![t.fs("dir")], archive.clone(), format, None);
        let old = fs::read(std_path(&archive)).unwrap();
        let ctl = OpCtl::new(None);
        let path = t.path("dir/a");
        let job = Job::new(
            ctl.clone(),
            Box::new(|_| {}),
            Box::new(move |_| {
                fs::remove_file(&path).unwrap();
                ctl.answer(Resolve::Replace, true);
            }),
        );
        let out = file_op(&FileOp::Copy { items: vec![t.fs("dir")], dest: archive.clone() }, &job, &env()).unwrap();
        assert!(out.error.is_some(), "{ext}");
        assert_eq!(fs::read(std_path(&archive)).unwrap(), old);
    }
}

#[test]
fn skipped_enumeration_failure_preserves_the_old_root() {
    use flit_core::provider::{OpCtl, Recover};
    let t = Temp::new("skip-root");
    t.write("old", b"old");
    compress(vec![t.fs("old")], t.fs("a.zip"), Format::Zip, None);
    fs::remove_file(t.path("old")).unwrap();
    t.write("new", b"new");
    let ctl = OpCtl::new(Some(Resolve::Replace));
    let job = Job::asking(ctl.clone(), Box::new(|_| {}), Box::new(|_| {}), Box::new(move |_| ctl.answer_failure(Recover::Skip, false)));
    let out = file_op(&FileOp::Copy { items: vec![t.fs("old"), t.fs("new")], dest: t.fs("a.zip") }, &job, &env()).unwrap();
    assert!(out.error.is_none());
    assert_eq!(names(&t.fs("a.zip")).unwrap().len(), 2);
}

#[test]
fn replacing_an_archive_is_not_undoable_as_a_new_file() {
    let t = Temp::new("undo");
    t.write("src", b"data");
    t.write("a.zip", b"old");
    let job = Job::detached(Resolve::Replace);
    let op = FileOp::Archive(ArchiveOp::Compress { items: vec![t.fs("src")], archive: t.fs("a.zip"), options: Compression::default() });
    assert!(file_op(&op, &job, &env()).unwrap().error.is_none());
    assert_eq!(job.take_replaced(), vec![(t.fs("a.zip"), None)]);
}

#[test]
fn create_only_publication_cannot_overwrite_a_concurrent_file() {
    let t = Temp::new("publish");
    t.write("part", b"new");
    t.write("dest", b"concurrent");
    assert!(crate::security::publish(&t.path("part"), &t.path("dest")).is_err());
    assert_eq!(t.read("dest"), b"concurrent");
}

#[test]
fn partial_extraction_never_claims_another_writers_file_for_undo() {
    use flit_core::provider::OpCtl;
    let t = Temp::new("partial-undo");
    for name in ["first", "second", "third"] {
        t.write(name, b"source");
    }
    compress(vec![t.fs("first"), t.fs("second"), t.fs("third")], t.fs("items.zip"), Format::Zip, None);
    t.write("out/first", b"existing");
    let path = t.path("out/second");
    let ctl = OpCtl::new(None);
    let job = Job::new(
        ctl.clone(),
        Box::new(|_| {}),
        Box::new(move |_| {
            fs::write(&path, b"concurrent").unwrap();
            ctl.answer(Resolve::Skip, true);
        }),
    );
    let op = FileOp::Archive(ArchiveOp::Extract { archives: vec![t.fs("items.zip")], dest: Some(t.fs("out")), place: Place::Here });
    let outcome = file_op(&op, &job, &env()).unwrap();
    assert!(outcome.error.is_some());
    assert_eq!(outcome.items, vec![(t.fs("items.zip"), t.fs("out/third"))]);
    assert_eq!(t.read("out/second"), b"concurrent");
}

#[test]
fn replacing_with_a_shorter_split_set_removes_only_contiguous_old_volumes() {
    let t = Temp::new("short-split");
    t.write("data", &vec![2; 230000]);
    assert_eq!(split_zip(&t, &Job::detached(Resolve::Replace)).items.len(), 4);
    t.write("data", &[1; 90000]);
    t.write("n.zip.006", b"after gap");
    t.write("other.zip.003", b"other");
    let job = Job::detached(Resolve::Replace);
    let outcome = split_zip(&t, &job);
    assert!(outcome.error.is_none());
    assert_eq!(outcome.items.len(), 2);
    let replaced = job.take_replaced();
    assert_eq!(replaced.len(), 4);
    for k in 1..=4 {
        assert!(replaced.contains(&(t.fs(&format!("n.zip.{k:03}")), None)));
    }
    assert!(!t.path("n.zip.003").exists());
    assert!(!t.path("n.zip.004").exists());
    assert_eq!(t.read("n.zip.006"), b"after gap");
    assert_eq!(t.read("other.zip.003"), b"other");
    assert_eq!(fs::read_dir(&t.0).unwrap().count(), 5);
    let joined = [t.read("n.zip.001"), t.read("n.zip.002")].concat();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(joined)).unwrap();
    let mut data = Vec::new();
    zip.by_name("data").unwrap().read_to_end(&mut data).unwrap();
    assert_eq!(data, vec![1; 90000]);
}

#[test]
fn growing_zip_inputs_resume_full_chunks_after_the_eof_probe() {
    use crate::pzip::piece_size;
    assert_eq!(piece_size(5, 5), 1);
    assert_eq!(piece_size(5, 6), piece_size(u64::MAX, 0));
    assert!(piece_size(5, 6) > 1024);
}

#[test]
fn every_archive_folder_matches_the_original_scan_in_entry_order() {
    let t = Temp::new("folder-order");
    let paths =
        ["Docs/Zeta/Deep/First.txt", "docs/a", "DOCS/zETA/deep/FIRST.txt", "Docs/Empty/", "docS/A/child", "Docs/Alpha", "Docs/Alpha", "Docs/Zeta/deep/sub/last", "docs/Zeta/", "Docs-2/another", "Docs.ext/file", "Docs/Ζήτα/δ", "docs/ζήτα/Δ", "Other/Only/", "docs/"];
    let entries: Vec<_> = paths.iter().map(|name| (name.as_bytes(), name.as_bytes(), 0x800)).collect();
    t.write("folders.zip", &raw_zip(&entries));
    let archive = t.fs("folders.zip");
    let index = index::open(&archive, 0).unwrap();
    let mut folders = std::collections::BTreeSet::from([String::new()]);
    for path in paths {
        for (i, _) in path.match_indices('/') {
            folders.insert(path[..i].to_lowercase());
        }
    }
    for folder in folders {
        let prefix = if folder.is_empty() { String::new() } else { format!("{folder}/") };
        let mut expected: Vec<(String, u64, i64, bool)> = Vec::new();
        for item in &index.items {
            let Some(rest) = item.key.strip_prefix(&prefix) else { continue };
            let key = rest.split('/').next().unwrap();
            let spelling = &item.path[prefix.len()..prefix.len() + key.len()];
            let dir = item.dir || rest.contains('/');
            if let Some(child) = expected.iter_mut().find(|c| names::fold(&c.0) == key) {
                child.1 = child.1.saturating_add(item.size);
                child.2 = child.2.max(item.modified);
                child.3 |= dir;
            } else {
                expected.push((spelling.into(), item.size, item.modified, dir));
            }
        }
        let mut go = |_: &ListingBuilder<'_>| true;
        let mut out = ListingBuilder::new(CaseMode::Sensitive, &mut go);
        list(&archive, &folder, &mut out, 0).unwrap();
        let actual: Vec<_> = out.listing.entries.iter().enumerate().map(|(i, e)| (String::from_utf8_lossy(out.listing.name(i as u32)).into_owned(), e.size, e.modified, e.is_dir())).collect();
        assert_eq!(actual, expected, "{folder}");
    }
    assert_eq!(names(&archive.join(b"Missing")).unwrap_err().kind, FsErrorKind::NotFound);
    assert_eq!(names(&archive.join(b"Docs").join(b"Alpha")).unwrap_err().kind, FsErrorKind::NotFound);
}

#[test]
fn zip_unicode_names_links_and_rejections_preserve_raw_names_and_ordinals() {
    let t = Temp::new("stored-names");
    let raw = b"legacy.txt";
    let mut zip = raw_zip(&[(b"../bad", b"", 0), (b"Link", b"target", 0), (raw, b"one", 0), (b"plain", b"two", 0)]);
    let headers: Vec<_> = zip.windows(4).enumerate().filter_map(|(i, w)| (w == 0x0201_4b50u32.to_le_bytes()).then_some(i)).collect();
    let link = headers[1];
    zip[link + 5] = 3;
    zip[link + 38..link + 42].copy_from_slice(&(0o120_000u32 << 16).to_le_bytes());
    let name = "本.txt".as_bytes();
    let mut extra = 0x7075u16.to_le_bytes().to_vec();
    extra.extend(((name.len() + 5) as u16).to_le_bytes());
    extra.push(1);
    extra.extend(crc32fast::hash(raw).to_le_bytes());
    extra.extend(name);
    let at = headers[2] + 30;
    zip[at..at + 2].copy_from_slice(&(extra.len() as u16).to_le_bytes());
    zip.splice(headers[3]..headers[3], extra);
    let size = (zip.len() - 22 - headers[0]) as u32;
    let at = zip.len() - 10;
    zip[at..at + 4].copy_from_slice(&size.to_le_bytes());
    t.write("names.zip", &zip);
    let index = index::open(&t.fs("names.zip"), 0).unwrap();
    assert_eq!(index.links, ["Link"]);
    assert_eq!(index.rejected, ["../bad"]);
    assert_eq!(index.entries, 4);
    let items: Vec<_> = index.items.iter().map(|i| (i.ordinal, i.path.as_str())).collect();
    assert_eq!(items, [(2, "本.txt"), (3, "plain")]);
    assert!(extract(&t.fs("names.zip"), &t.fs("out"), Place::Here).error.is_some());
    assert_eq!((t.read("out/本.txt"), t.read("out/plain")), (b"one".to_vec(), b"two".to_vec()));
}

fn folder_link(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    assert!(std::process::Command::new("cmd").arg("/c").arg("mklink").arg("/J").args([link, target].map(|p| p.components().collect::<PathBuf>())).output().unwrap().status.success());
}

fn dangling_folder_link(target: &Path, link: &Path) {
    fs::create_dir_all(target).unwrap();
    folder_link(target, link);
    fs::remove_dir(target).unwrap();
}

fn compress_skipping_failures(items: Vec<FsPath>, archive: FsPath, format: Format) -> (OpOutcome, Vec<FsPath>) {
    let options = Compression { format, level: 1, ..Compression::default() };
    skipping_failures(FileOp::Archive(ArchiveOp::Compress { items, archive, options }))
}

fn skipping_failures(op: FileOp) -> (OpOutcome, Vec<FsPath>) {
    use flit_core::provider::{OpCtl, Recover};
    let ctl = OpCtl::new(Some(Resolve::Replace));
    let failed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = failed.clone();
    let job = Job::asking(
        ctl.clone(),
        Box::new(|_| {}),
        Box::new(|_| {}),
        Box::new(move |f| {
            seen.lock().unwrap().push(f.path);
            ctl.answer_failure(Recover::Skip, false);
        }),
    );
    let out = file_op(&op, &job, &env()).unwrap();
    let failed = failed.lock().unwrap().clone();
    (out, failed)
}

#[test]
fn skipping_an_unreadable_child_keeps_the_rest_of_its_folder_in_a_new_archive() {
    for (format, ext) in [(Format::Zip, "zip"), (Format::SevenZ, "7z"), (Format::Tar, "tar")] {
        let t = Temp::new("skip-child");
        t.write("docs/a.txt", b"good");
        t.write("docs/sub/z.txt", b"deep");
        t.write("other.txt", b"other");
        dangling_folder_link(&t.path("gone"), &t.path("docs").join("dead"));
        let archive = t.fs(&format!("a.{ext}"));
        let (out, failed) = compress_skipping_failures(vec![t.fs("docs"), t.fs("other.txt")], archive.clone(), format);
        assert!(out.error.is_none(), "{ext}: {:?}", out.error);
        assert_eq!(failed, [t.fs("docs/dead")], "{ext}");
        assert_eq!(names(&archive.join(b"docs")).unwrap(), [("a.txt".to_owned(), 4, false), ("sub".to_owned(), 4, true)], "{ext}");
        assert_eq!(names(&archive).unwrap().len(), 2, "{ext}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn named_pipes_are_reported_instead_of_blocking_compression() {
    for (format, ext) in [(Format::Zip, "zip"), (Format::SevenZ, "7z"), (Format::Tar, "tar")] {
        let t = Temp::new("fifo");
        t.write("docs/a.txt", b"good");
        let pipe = std::ffi::CString::new(t.path("docs/pipe").to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        let (items, archive) = (vec![t.fs("docs")], t.fs(&format!("a.{ext}")));
        let target = archive.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(compress_skipping_failures(items, target, format));
        });
        let (out, failed) = rx.recv_timeout(std::time::Duration::from_secs(20)).expect("compression must not wait for the pipe");
        assert!(out.error.is_none(), "{ext}: {:?}", out.error);
        assert_eq!(failed, [t.fs("docs/pipe")], "{ext}");
        assert_eq!(names(&archive.join(b"docs")).unwrap(), [("a.txt".to_owned(), 4, false)], "{ext}");
    }
}

fn tar_entry(writer: &mut tar::Builder<Vec<u8>>, kind: tar::EntryType, name: &str, data: &[u8]) {
    let mut header = tar::Header::new_ustar();
    header.set_entry_type(kind);
    header.set_mode(0o644);
    header.set_size(data.len() as u64);
    writer.append_data(&mut header, name, data).unwrap();
}

#[test]
fn skipped_entries_in_one_archive_do_not_stop_the_next_archives() {
    let t = Temp::new("batch");
    let mut writer = tar::Builder::new(Vec::new());
    tar_entry(&mut writer, tar::EntryType::Regular, "one.txt", b"one");
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Symlink);
    header.set_size(0);
    writer.append_link(&mut header, "shortcut", "one.txt").unwrap();
    t.write("first.tar", &writer.into_inner().unwrap());
    t.write("second.zip", &raw_zip(&[(b"../evil", b"x", 0), (b"two.txt", b"two", 0)]));
    t.write("third.zip", &raw_zip(&[(b"kept.txt", b"archived", 0), (b"three.txt", b"three", 0)]));
    t.write("fourth.zip", &raw_zip(&[(b"four.txt", b"four", 0)]));
    t.write("out/kept.txt", b"mine");
    let archives = ["first.tar", "second.zip", "third.zip", "fourth.zip"].map(|n| t.fs(n)).to_vec();
    let out = run(FileOp::Archive(ArchiveOp::Extract { archives, dest: Some(t.fs("out")), place: Place::Here }), Resolve::Skip);
    for (name, data) in [("one.txt", &b"one"[..]), ("two.txt", b"two"), ("three.txt", b"three"), ("four.txt", b"four"), ("kept.txt", b"mine")] {
        assert_eq!(t.read(&format!("out/{name}")), data, "{name}");
    }
    assert_eq!(out.items.len(), 4);
    let message = out.error.expect("the skipped entries are still reported").message;
    for part in ["first.tar: links and special files", "shortcut", "second.zip: Skipped 1 entries with unsafe names: ../evil", "third.zip: Skipped 1 items: kept.txt"] {
        assert!(message.contains(part), "{part}: {message}");
    }
    assert!(!message.contains("fourth"), "{message}");
}

#[test]
fn global_tar_headers_are_neither_listed_nor_reported_and_survive_additions() {
    let t = Temp::new("pax-global");
    let mut writer = tar::Builder::new(Vec::new());
    tar_entry(&mut writer, tar::EntryType::XGlobalHeader, "pax_global_header", b"19 comment=1234567\n");
    tar_entry(&mut writer, tar::EntryType::Regular, "repo/file.txt", b"source");
    t.write("repo.tar", &writer.into_inner().unwrap());
    let archive = t.fs("repo.tar");
    assert_eq!(names(&archive).unwrap(), [("repo".to_owned(), 6, true)]);
    let out = extract(&archive, &t.fs("out"), Place::Here);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(t.read("out/repo/file.txt"), b"source");
    t.write("new.txt", b"new");
    let out = run(FileOp::Copy { items: vec![t.fs("new.txt")], dest: archive.clone() }, Resolve::Replace);
    assert!(out.error.is_none(), "{:?}", out.error);
    let kinds: Vec<_> = tar::Archive::new(fs::File::open(t.path("repo.tar")).unwrap()).entries().unwrap().map(|e| e.unwrap().header().entry_type()).collect();
    assert_eq!(kinds, [tar::EntryType::XGlobalHeader, tar::EntryType::Regular, tar::EntryType::Regular]);
}

#[test]
fn the_last_of_several_zip_entries_with_one_name_is_extracted_and_additions_are_refused() {
    let t = Temp::new("duplicates");
    let zip = raw_zip(&[(b"a.txt", b"old", 0), (b"b.txt", b"other", 0), (b"a.txt", b"newer content", 0), (b"c.txt", b"last", 0)]);
    t.write("dup.zip", &zip);
    let archive = t.fs("dup.zip");
    assert_eq!(names(&archive).unwrap(), [("a.txt".to_owned(), 13, false), ("b.txt".to_owned(), 5, false), ("c.txt".to_owned(), 4, false)]);
    let out = extract(&archive, &t.fs("out"), Place::Here);
    assert!(out.error.is_none(), "{:?}", out.error);
    for (name, data) in [("a.txt", &b"newer content"[..]), ("b.txt", b"other"), ("c.txt", b"last")] {
        assert_eq!(t.read(&format!("out/{name}")), data);
        assert_eq!(read_member(&t.path("dup.zip"), name, 64).unwrap(), data);
    }
    for name in ["n.txt", "b.txt"] {
        t.write(name, b"added");
        let out = run(FileOp::Copy { items: vec![t.fs(name)], dest: archive.clone() }, Resolve::Replace);
        assert!(out.error.is_some_and(|e| e.message.contains("same name")), "{name}");
        assert_eq!(t.read("dup.zip"), zip, "{name}");
    }
}

#[test]
fn oversized_tar_metadata_is_refused_before_it_is_kept_in_memory() {
    let t = Temp::new("tar-metadata");
    let long_name = |size: usize| {
        let mut writer = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::GNULongName);
        header.set_size(size as u64);
        header.set_path("././@LongLink").unwrap();
        header.set_cksum();
        writer.append(&header, io::repeat(b'n').take(size as u64)).unwrap();
        tar_entry(&mut writer, tar::EntryType::Regular, "short.txt", b"body");
        writer.into_inner().unwrap()
    };
    use std::io::{self, Write};
    for (name, size, accepted) in [("fine", 200, true), ("huge", 9 << 20, false)] {
        let tar = long_name(size);
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&tar).unwrap();
        for (file, bytes) in [(format!("{name}.tar"), tar), (format!("{name}.tar.gz"), gz.finish().unwrap())] {
            t.write(&file, &bytes);
            let opened = index::open(&t.fs(&file), 0);
            assert_eq!(opened.is_ok(), accepted, "{file}");
            assert_eq!(members(&t.path(&file)).is_ok(), accepted, "{file}");
        }
    }
}

#[test]
fn lzh_names_in_a_legacy_code_page_are_decoded_and_can_be_switched() {
    let t = Temp::new("lzh-names");
    let (folder, name) = (encoding_rs::SHIFT_JIS.encode("資料表").0, encoding_rs::SHIFT_JIS.encode("テストのファイル.txt").0);
    assert_eq!(folder.last(), Some(&b'\\'), "the trail byte looks like a separator");
    let data = b"stored in lha";
    let mut lzh = lh0([folder.as_ref(), name.as_ref()].join(&b'\\'), data, crc16(data));
    lzh.push(0);
    t.write("a.lzh", &lzh);
    let archive = t.fs("a.lzh");
    let folder = archive.join("資料表".as_bytes());
    assert_eq!(names(&folder).unwrap(), [("テストのファイル.txt".to_owned(), 13, false)]);
    let out = extract(&archive, &t.fs("out"), Place::Here);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(t.read("out/資料表/テストのファイル.txt"), data);
    flit_core::archive::choose_encoding(&archive, Some(Encoding::Cp1251));
    assert!(names(&folder).is_err(), "another code page changes the names");
}

#[test]
fn lzh_extended_headers_hold_the_folder_and_the_name() {
    let mut header = delharc::LhaHeader { level: 1, filename: Box::new(*b"BASE.TXT"), ..Default::default() };
    assert_eq!(index::lzh_name(&header), b"BASE.TXT");
    header.first_header_len = 9;
    header.extra_headers = Box::new(*b"\x01na\x83e.x\x0b\0\x02one\xfftwo\xff\0\0");
    assert_eq!(index::lzh_name(&header), b"one/two/na\x83e.x");
    header.first_header_len = 0;
    header.filename = Box::new(*b"\\rooted\\note\0comment");
    assert_eq!(index::lzh_name(&header), b"rooted\\note");
}

#[test]
fn adding_to_a_zip_keeps_its_archive_comment() {
    let t = Temp::new("comment");
    let mut zip = raw_zip(&[(b"a.txt", b"a", 0)]);
    let comment = b"KEEP ME \xcf\xf0\xe8";
    let at = zip.len() - 2;
    zip[at..].copy_from_slice(&(comment.len() as u16).to_le_bytes());
    zip.extend_from_slice(comment);
    t.write("a.zip", &zip);
    t.write("n.txt", b"new");
    let out = run(FileOp::Copy { items: vec![t.fs("n.txt")], dest: t.fs("a.zip") }, Resolve::Replace);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(names(&t.fs("a.zip")).unwrap().len(), 2);
    assert!(t.read("a.zip").ends_with(comment));
}

#[cfg(target_os = "linux")]
#[test]
fn publishing_without_an_exclusive_rename_never_overwrites() {
    let t = Temp::new("publish-fallback");
    t.write("part", b"new");
    t.write("taken", b"keep");
    let error = crate::security::publish_without_noreplace(&t.path("part"), &t.path("taken")).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!((t.read("part"), t.read("taken")), (b"new".to_vec(), b"keep".to_vec()));
    crate::security::publish_without_noreplace(&t.path("part"), &t.path("free")).unwrap();
    assert_eq!((t.path("part").exists(), t.read("free")), (false, b"new".to_vec()));
}
