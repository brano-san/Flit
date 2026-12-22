use super::*;
use flit_search::query::{parse, Clock};
use std::cell::RefCell;
use std::collections::HashMap;

thread_local! {
    static DISK: RefCell<(HashMap<String, FileKey>, u64)> = RefCell::new((HashMap::new(), 0));
}

fn volume_of(p: &str) -> Option<u32> {
    match p.as_bytes()[0].to_ascii_uppercase() {
        b'C' => Some(1),
        b'D' => Some(2),
        _ => None,
    }
}

fn create(p: &str) {
    DISK.with(|d| {
        let (files, next) = &mut *d.borrow_mut();
        *next += 1;
        files.insert(p.to_lowercase(), FileKey { volume: volume_of(p).unwrap_or(0), id: *next });
    });
}

fn rename(from: &str, to: &str) {
    DISK.with(|d| {
        let (files, next) = &mut *d.borrow_mut();
        let moved: Vec<(String, FileKey)> = files.iter().filter(|(p, _)| *p == &from.to_lowercase() || p.starts_with(&format!("{}\\", from.to_lowercase()))).map(|(p, k)| (p.clone(), *k)).collect();
        for (p, k) in moved {
            files.remove(&p);
            let dest = format!("{}{}", to.to_lowercase(), &p[from.len()..]);
            let key = if volume_of(&dest) == Some(k.volume) {
                k
            } else {
                *next += 1;
                FileKey { volume: volume_of(&dest).unwrap_or(0), id: *next }
            };
            files.insert(dest, key);
        }
    });
}

fn remove(p: &str) {
    DISK.with(|d| d.borrow_mut().0.remove(&p.to_lowercase()));
}

fn fake_key(p: &FsPath) -> Option<FileKey> {
    let s = p.display().to_lowercase();
    volume_of(&s)?;
    DISK.with(|d| d.borrow().0.get(&s).copied())
}

fn fake_resolve(keys: &[(FileKey, &FsPath)]) -> Vec<Resolved> {
    DISK.with(|d| {
        let files = &d.borrow().0;
        keys.iter()
            .map(|(k, _)| match files.iter().find(|(_, v)| *v == k) {
                Some((p, _)) => Resolved::Found(FsPath::parse(p).unwrap(), Meta { size: p.len() as u64, ..Meta::default() }),
                None if k.volume == 9 => Resolved::Unavailable,
                None => Resolved::Gone,
            })
            .collect()
    })
}

fn path(s: &str) -> FsPath {
    FsPath::parse(s).unwrap()
}

struct TempFile(PathBuf);

impl TempFile {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("flit-tagbook-{tag}-{}", std::process::id())).join("tags.bin");
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
        Self(p)
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.0.parent().unwrap());
    }
}

fn book(file: Option<PathBuf>) -> Book {
    Book::load(file, fake_key, fake_resolve)
}

fn masks(b: &Book) -> Vec<(String, u32)> {
    let mut v: Vec<(String, u32)> = b.store.files.values().map(|t| (t.path.display().to_lowercase(), t.mask)).collect();
    v.sort();
    v
}

#[test]
fn removing_the_last_tag_forgets_metadata_before_the_next_assignment() {
    let mut b = book(None);
    let first = r"c:\t\a";
    let next = r"c:\t\renamed";
    create(first);
    for (from, to, clear) in [(first, next, true), (next, first, false)] {
        b.apply(TagRequest::Set { items: vec![path(from)], tag: 0, on: true });
        if clear {
            b.apply(TagRequest::Clear(vec![path(from)]));
        } else {
            b.apply(TagRequest::Set { items: vec![path(from)], tag: 0, on: false });
        }
        assert!(b.store.files.is_empty());
        assert!(b.seen.is_empty());
        rename(from, to);
        b.apply(TagRequest::Set { items: vec![path(to)], tag: 0, on: true });
        assert_eq!(b.publish().files[0].meta.size, to.len() as u64);
    }
}

#[test]
#[ignore]
fn bulk_tag_memory() {
    let _guard = crate::IO_PROBE.lock().unwrap();
    let items = (0..10_000).map(|id| path(&format!(r"c:\photos\{id}"))).collect::<Vec<_>>();
    for clear in [true, false] {
        let mut b = Book::load(None, |p| Some(FileKey { volume: 1, id: std::str::from_utf8(p.file_name()).ok()?.parse().ok()? }), |keys| keys.iter().map(|_| Resolved::Unavailable).collect());
        let set = TagRequest::Set { items: items.clone(), tag: 0, on: true };
        let (out, calls, bytes, live, peak) = crate::allocations::sample(|| b.apply(set));
        assert_eq!(out.files.len(), items.len());
        println!("assign calls={calls} bytes={bytes} live={live} peak={peak}");
        drop(out);
        let request = if clear { TagRequest::Clear(items.clone()) } else { TagRequest::Delete(0) };
        let (out, calls, bytes, live, peak) = crate::allocations::sample(|| b.apply(request));
        assert!(out.changed && b.store.files.is_empty());
        println!("clear={clear} calls={calls} bytes={bytes} live={live} peak={peak} seen={}", b.seen.len());
        let (_, _, _, live, _) = crate::allocations::sample(|| drop(b));
        println!("drop empty book live={live}");
    }
}

#[test]
fn tags_are_assigned_cleared_deleted_and_survive_a_restart() {
    let f = TempFile::new("roundtrip");
    for p in [r"c:\t\a.txt", r"c:\t\b.txt"] {
        create(p);
    }
    let mut b = book(Some(f.0.clone()));
    assert_eq!(b.store.tags.len(), 1);
    let o = b.apply(TagRequest::Create { name: "Work".into(), color: 7, assign: vec![path(r"c:\t\a.txt"), path(r"c:\t\b.txt"), path(r"e:\x.txt")] });
    assert_eq!((o.changed, o.files.len(), o.status.as_deref()), (true, 2, Some(flit_core::i18n::S::ErrorsTagsNotTaggable.en())));
    let o = b.apply(TagRequest::Set { items: vec![path(r"c:\t\a.txt")], tag: 0, on: true });
    assert_eq!(o.files, [(path(r"c:\t\a.txt"), 0b11)]);
    assert_eq!(b.apply(TagRequest::Set { items: vec![path(r"c:\t\a.txt")], tag: 5, on: true }).status.as_deref(), Some("This tag no longer exists"));
    let o = b.apply(TagRequest::Clear(vec![path(r"c:\t\b.txt"), path(r"c:\t\untagged.txt")]));
    assert_eq!(o.files, [(path(r"c:\t\b.txt"), 0)]);
    assert_eq!(b.apply(TagRequest::Rename { tag: 1, name: "important".into() }).status.as_deref(), Some("A tag with this name already exists"));
    b.apply(TagRequest::Recolor { tag: 1, color: 9 });
    let again = book(Some(f.0.clone()));
    assert_eq!(again.store, b.store);
    assert_eq!(masks(&again), [(r"c:\t\a.txt".into(), 0b11)]);
    let o = b.apply(TagRequest::Delete(0));
    assert_eq!((o.dropped, masks(&b)), (Some(0), vec![(r"c:\t\a.txt".into(), 0b1)]));
    assert_eq!(b.store.tags[0].color, 9);
    let published = b.publish();
    assert!(published.version > 0 && published.files[0].present);
    std::fs::write(&f.0, b"not a tag file").unwrap();
    assert_eq!(book(Some(f.0.clone())).store, TagStore::default());
    assert!(f.0.with_extension("bin.bad").exists(), "an unreadable store is kept aside, not overwritten");
}

#[test]
fn a_store_from_a_newer_flit_is_set_aside_and_todays_file_reads_as_version_one() {
    let f = TempFile::new("newer");
    std::fs::create_dir_all(f.0.parent().unwrap()).unwrap();
    let store = TagStore { tags: vec![flit_core::tags::Tag { name: "Work".into(), color: 3 }], ..Default::default() };
    let today = postcard::to_stdvec(&TagFile { version: 1, store: store.clone() }).unwrap();
    std::fs::write(&f.0, &today).unwrap();
    assert_eq!(book(Some(f.0.clone())).store, store);
    let newer = postcard::to_stdvec(&TagFile { version: FILE_VERSION + 1, store }).unwrap();
    std::fs::write(&f.0, &newer).unwrap();
    assert_eq!(book(Some(f.0.clone())).store, TagStore::default());
    assert_eq!(std::fs::read(f.0.with_extension("bin.newer")).unwrap(), newer);
    assert!(!f.0.exists());
}

#[test]
fn a_store_with_more_tags_than_a_mask_holds_is_set_aside() {
    let f = TempFile::new("toomany");
    let tags = (0..70).map(|i| flit_core::tags::Tag { name: format!("t{i}"), color: 0 }).collect();
    let bytes = postcard::to_stdvec(&TagFile { version: FILE_VERSION, store: TagStore { tags, files: Default::default() } }).unwrap();
    std::fs::create_dir_all(f.0.parent().unwrap()).unwrap();
    std::fs::write(&f.0, bytes).unwrap();
    let b = book(Some(f.0.clone()));
    assert_eq!((b.store.clone(), b.store.all()), (TagStore::default(), 1));
}

#[test]
fn moves_and_copies_keep_tags_and_rechecks_follow_the_disk() {
    for p in [r"c:\t\dir", r"c:\t\dir\in.txt", r"c:\t\one.txt", r"c:\t\two.txt", r"c:\t\gone.txt"] {
        create(p);
    }
    let mut b = book(None);
    let all = [r"c:\t\dir", r"c:\t\dir\in.txt", r"c:\t\one.txt", r"c:\t\two.txt", r"c:\t\gone.txt"].map(path).to_vec();
    b.apply(TagRequest::Set { items: all, tag: 0, on: true });
    rename(r"c:\t\dir", r"c:\t\moved");
    rename(r"c:\t\one.txt", r"d:\one.txt");
    let pairs = vec![(path(r"c:\t\dir"), path(r"c:\t\moved")), (path(r"c:\t\one.txt"), path(r"d:\one.txt"))];
    let o = b.apply(TagRequest::Moved { pairs, copy: false });
    assert!(o.files.contains(&(path(r"c:\t\moved\in.txt"), 1)) && o.files.contains(&(path(r"d:\one.txt"), 1)));
    create(r"c:\t\copy.txt");
    b.apply(TagRequest::Moved { pairs: vec![(path(r"c:\t\two.txt"), path(r"c:\t\copy.txt"))], copy: true });
    rename(r"c:\t\copy.txt", r"e:\copy.txt");
    b.apply(TagRequest::Moved { pairs: vec![(path(r"c:\t\copy.txt"), path(r"e:\copy.txt"))], copy: false });
    let quiet = b.apply(TagRequest::Moved { pairs: vec![(path(r"c:\elsewhere"), path(r"c:\other"))], copy: false });
    assert!(!quiet.changed, "moves of untagged items change nothing");
    let want = [r"c:\t\gone.txt", r"c:\t\moved", r"c:\t\moved\in.txt", r"c:\t\two.txt", r"d:\one.txt"];
    assert_eq!(masks(&b), want.map(|p| (p.to_owned(), 1)));
    remove(r"c:\t\gone.txt");
    rename(r"c:\t\two.txt", r"c:\t\renamed.txt");
    b.store.files.insert(FileKey { volume: 9, id: 1 }, Tagged { mask: 1, path: path(r"c:\offline\x") });
    assert!(b.recheck().unwrap());
    assert!(!b.recheck().unwrap(), "nothing changed since");
    let want = [r"c:\offline\x", r"c:\t\moved", r"c:\t\moved\in.txt", r"c:\t\renamed.txt", r"d:\one.txt"];
    assert_eq!(masks(&b), want.map(|p| (p.to_owned(), 1)));
    let t = b.publish();
    assert_eq!(t.files.iter().filter(|f| !f.present).map(|f| f.path.display().to_lowercase()).collect::<Vec<_>>(), [r"c:\offline\x"]);
}

#[test]
fn the_command_line_creates_missing_tags() {
    create(r"c:\t\cli.txt");
    let mut b = book(None);
    let o = b.apply(TagRequest::Command { name: "Travel".into(), items: vec![path(r"c:\t\cli.txt")] });
    assert_eq!(o.status.as_deref(), Some("Tagged 1 item with Travel"));
    assert_eq!((b.store.tags[1].name.as_str(), b.store.tags[1].color), ("Travel", COLORS[1].1));
    let o = b.apply(TagRequest::Command { name: "important".into(), items: vec![path(r"c:\t\cli.txt")] });
    assert_eq!((o.status.as_deref(), b.store.tags.len()), (Some("Tagged 1 item with Important"), 2));
    assert_eq!(masks(&b), [(r"c:\t\cli.txt".into(), 0b11)]);
    assert!(b.apply(TagRequest::Command { name: "".into(), items: Vec::new() }).status.is_some());
}

fn sample() -> Tags {
    let mut s = TagStore::default();
    s.add("Work", 0).unwrap();
    s.add("Old", 0).unwrap();
    let files = [(r"C:\docs\report.pdf", 0b011, 300, false), (r"C:\docs\notes.txt", 0b010, 100, false), (r"C:\docs\old", 0b110, 0, true), (r"D:\Report final.PDF", 0b001, 200, false), (r"C:\gone.pdf", 0b010, 1, false)];
    let mut seen = FxHashMap::default();
    for (k, (p, mask, size, dir)) in files.into_iter().enumerate() {
        let key = FileKey { volume: 1, id: k as u64 };
        s.update(key, path(p), |_| mask);
        let attrs = if dir { flit_core::attr::DIR } else { 0 };
        seen.insert(key, (Meta { size, modified: k as i64, attrs, ..Meta::default() }, k != 4));
    }
    Tags::new(1, &s, &seen)
}

fn found(t: &Tags, text: &str, key: SearchKey, descending: bool) -> Result<Vec<String>, String> {
    let q = parse(text, Clock::system(0)).unwrap();
    Ok(search(t, &q, SearchSort { key, descending })?.into_iter().map(|r| format!("{}\\{}", String::from_utf8_lossy(&r.dir).trim_end_matches('\\'), String::from_utf8_lossy(&r.name))).collect())
}

#[test]
fn tag_queries_combine_with_the_rest_of_the_syntax() {
    let t = sample();
    let q = |text: &str| found(&t, text, SearchKey::Name, false).unwrap();
    assert_eq!(q("tag:work"), [r"C:\docs\notes.txt", r"C:\docs\old", r"C:\docs\report.pdf"]);
    assert_eq!(q("tag:Work AND NOT tag:Old"), [r"C:\docs\notes.txt", r"C:\docs\report.pdf"]);
    assert_eq!(q("tag:Work !tag:old ext:pdf"), [r"C:\docs\report.pdf"]);
    assert_eq!(q("tag: report"), [r"D:\Report final.PDF", r"C:\docs\report.pdf"]);
    assert_eq!(q("tag:Important path:d:\\"), [r"D:\Report final.PDF"]);
    assert_eq!(q("tag: size:>150"), [r"D:\Report final.PDF", r"C:\docs\report.pdf"]);
    assert_eq!(q("tag: *.pdf"), [r"D:\Report final.PDF", r"C:\docs\report.pdf"]);
    assert_eq!(q("NOT tag:Important"), [r"C:\docs\notes.txt", r"C:\docs\old"]);
    assert_eq!(found(&t, "tag:", SearchKey::Size, true).unwrap()[0], r"C:\docs\report.pdf");
    assert_eq!(found(&t, "tag:", SearchKey::Folder, false).unwrap(), [r"C:\docs\notes.txt", r"C:\docs\old", r"C:\docs\report.pdf", r"D:\Report final.PDF"]);
    assert_eq!(found(&t, "tag:", SearchKey::Modified, true).unwrap()[0], r"D:\Report final.PDF");
    assert_eq!(found(&t, "tag:Nope", SearchKey::Name, false), Err("No tag named \"Nope\"".into()));
}

#[test]
#[cfg_attr(debug_assertions, ignore)]
fn bench_tag_queries_over_10k_files() {
    let mut s = TagStore::default();
    s.add("Work", 0).unwrap();
    s.add("Old", 0).unwrap();
    let mut seen = FxHashMap::default();
    for i in 0..10_000u64 {
        let key = FileKey { volume: 1, id: i };
        let ext = ["pdf", "txt", "docx", "jpg"][(i % 4) as usize];
        s.update(key, path(&format!(r"C:\data\project {}\report {i}.{ext}", i % 100)), |_| (1 + i % 7) as u32);
        seen.insert(key, (Meta { size: i * 1000, modified: i as i64, ..Meta::default() }, true));
    }
    let t = Tags::new(1, &s, &seen);
    for text in ["tag:Work", "tag:Work AND NOT tag:Old", "tag: *.pdf", "tag:Important report 99 size:>1mb"] {
        let q = parse(text, Clock::system(0)).unwrap();
        let mut times: Vec<std::time::Duration> = (0..15)
            .map(|_| {
                let at = std::time::Instant::now();
                assert!(!search(&t, &q, SearchSort::default()).unwrap().is_empty());
                at.elapsed()
            })
            .collect();
        times.sort();
        eprintln!("BENCH {:<44} median {:>9.3} ms   max {:>9.3} ms", format!("{text} over 10k tagged files"), times[7].as_secs_f64() * 1e3, times[14].as_secs_f64() * 1e3);
        assert!(times[7] < std::time::Duration::from_millis(10), "{text} took {:?}", times[7]);
    }
}

#[test]
fn moves_out_of_a_drive_root_keep_the_rest_of_the_path() {
    assert_eq!(moved_path(&path(r"c:\a\b.txt"), &path(r"c:\"), &path(r"d:\x")), Some(path(r"d:\x\a\b.txt")));
    assert_eq!(moved_path(&path(r"c:\a\b.txt"), &path(r"c:\a"), &path(r"d:\")), Some(path(r"d:\b.txt")));
    assert_eq!(moved_path(&path(r"c:\ab"), &path(r"c:\a"), &path(r"d:\x")), None);
}

#[test]
fn unix_moves_match_paths_by_exact_case() {
    assert_eq!(moved_path(&path("/h/Foo/a"), &path("/h/foo"), &path("/x")), None);
    assert_eq!(moved_path(&path("/h/foo/a"), &path("/h/foo"), &path("/x/bar")), Some(path("/x/bar/a")));
    assert_eq!(moved_path(&path("/h/a"), &path("/"), &path("/x")), Some(path("/x/h/a")));
}

fn unix_key(p: &FsPath) -> Option<FileKey> {
    p.as_bytes().starts_with(b"/disk/").then(|| FileKey { volume: 5, id: p.file_name().len() as u64 })
}

fn by_hint(files: &[(FileKey, &FsPath)]) -> Vec<Resolved> {
    let at = |hint: &FsPath| match hint.as_bytes() {
        b"/disk/old.txt" => Resolved::Found(path("/disk/New.txt"), Meta::default()),
        b"/disk/abc" => Resolved::Found(hint.clone(), Meta::default()),
        _ => Resolved::Gone,
    };
    files.iter().map(|(_, hint)| at(hint)).collect()
}

#[test]
fn linux_books_resolve_by_last_known_path_and_name_linux_file_systems() {
    let mut b = Book::load(None, unix_key, by_hint).on_unix(true);
    let items = ["/disk/old.txt", "/disk/abc", "/disk/gone.bin", "/run/user/1000/x"].map(path).to_vec();
    let o = b.apply(TagRequest::Set { items, tag: 0, on: true });
    assert_eq!(o.status.as_deref(), Some(flit_core::i18n::S::ErrorsTagsNotTaggableLinux.en()));
    assert_eq!(masks(&b), [("/disk/abc".into(), 1), ("/disk/new.txt".into(), 1)], "the hint follows a rename, a missing file drops");
    assert!(b.store.files.values().any(|t| t.path == path("/disk/New.txt")));
    assert!(!b.apply(TagRequest::Moved { pairs: vec![(path("/disk/ABC"), path("/disk/z"))], copy: false }).changed, "Linux names differ by case");
    b.apply(TagRequest::Moved { pairs: vec![(path("/disk/abc"), path("/disk/xyz"))], copy: false });
    assert_eq!(masks(&b), [("/disk/new.txt".into(), 1), ("/disk/xyz".into(), 1)]);
    let o = Book::load(None, unix_key, by_hint).apply(TagRequest::Set { items: vec![path(r"c:\x")], tag: 0, on: true });
    assert_eq!(o.status.as_deref(), Some(flit_core::i18n::S::ErrorsTagsNotTaggable.en()), "Windows keeps its NTFS message");
}

type Synced = Vec<(String, Vec<String>, Vec<String>)>;

thread_local! {
    static SYNCED: RefCell<Synced> = const { RefCell::new(Vec::new()) };
}

fn record(p: &FsPath, drop: &[String], keep: &[String]) {
    SYNCED.with(|s| s.borrow_mut().push((p.display().into_owned(), drop.to_vec(), keep.to_vec())));
}

fn synced() -> Synced {
    SYNCED.with(|s| std::mem::take(&mut *s.borrow_mut()))
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn tagging_tells_the_platform_which_names_a_file_carries_and_which_flit_owns() {
    let mut b = Book::load(None, unix_key, by_hint).on_unix(true).syncing(record);
    b.store.tags.clear();
    b.apply(TagRequest::Create { name: "red".into(), color: 1, assign: vec![path("/disk/abc")] });
    b.apply(TagRequest::Create { name: "work".into(), color: 2, assign: Vec::new() });
    synced();
    b.apply(TagRequest::Set { items: vec![path("/disk/abc")], tag: 1, on: true });
    assert_eq!(synced(), [("/disk/abc".into(), strings(&["red", "work"]), strings(&["red", "work"]))]);
    b.apply(TagRequest::Rename { tag: 0, name: "urgent".into() });
    assert_eq!(synced(), [("/disk/abc".into(), strings(&["urgent", "work", "red"]), strings(&["urgent", "work"]))]);
    b.apply(TagRequest::Delete(1));
    assert_eq!(synced(), [("/disk/abc".into(), strings(&["urgent", "work"]), strings(&["urgent"]))]);
    b.apply(TagRequest::Clear(vec![path("/disk/abc")]));
    assert_eq!(synced(), [("/disk/abc".into(), strings(&["urgent"]), Vec::new())]);
    b.apply(TagRequest::Recolor { tag: 0, color: 3 });
    assert!(synced().is_empty(), "a new colour does not touch files");
    let mut quiet = Book::load(None, unix_key, by_hint).on_unix(true);
    quiet.apply(TagRequest::Create { name: "red".into(), color: 1, assign: vec![path("/disk/abc")] });
    assert!(synced().is_empty(), "books that do not sync leave files alone");
}

#[test]
fn independent_books_apply_edits_to_the_latest_store() {
    let f = TempFile::new("shared");
    let mut app = book(Some(f.0.clone()));
    let mut cli = book(Some(f.0.clone()));
    for (editor, name) in [(&mut app, "first"), (&mut cli, "second")] {
        assert!(editor.apply(TagRequest::Create { name: name.into(), color: 2, assign: vec![] }).changed);
    }
    assert!(app.apply(TagRequest::Create { name: "third".into(), color: 1, assign: vec![] }).changed);
    let loaded = book(Some(f.0.clone()));
    for name in ["first", "second", "third"] {
        assert!(tags::find(&loaded.store.tags, name).is_some());
    }
}

#[test]
fn recheck_reports_only_new_errors_until_the_next_success() {
    let mut b = book(None);
    let mut last = None;
    for reason in ["unavailable", "busy"] {
        b.unavailable = Some(reason.into());
        let report = TagWorker::recheck(&mut b, &mut last);
        assert!(report.status.is_some_and(|s| s.contains(reason)));
        assert_eq!(TagWorker::recheck(&mut b, &mut last), Outcome::default());
    }
    b.unavailable = None;
    assert_eq!(TagWorker::recheck(&mut b, &mut last), Outcome::default());
    b.unavailable = Some("busy".into());
    assert!(TagWorker::recheck(&mut b, &mut last).status.is_some());
}

#[test]
fn unavailable_tag_database_never_reports_success_or_overwrites_after_load() {
    let f = TempFile::new("blocked");
    fs::create_dir_all(&f.0).unwrap();
    let mut b = book(Some(f.0.clone()));
    fs::remove_dir(&f.0).unwrap();
    fs::write(&f.0, b"later").unwrap();
    let out = b.apply(TagRequest::Command { name: "Important".into(), items: vec![path(r"c:\a")] });
    assert!(!out.changed && !out.tagged && out.files.is_empty() && out.status.is_some());
    assert_eq!(fs::read(&f.0).unwrap(), b"later");
}

#[test]
fn failed_tag_publication_rolls_back_and_a_retry_persists() {
    let f = TempFile::new("rename-failed");
    let mut b = book(Some(f.0.clone()));
    let before = b.store.clone();
    let transaction = b.refresh().unwrap();
    b.store.add("project", 2).unwrap();
    fs::create_dir(&f.0).unwrap();
    assert!(b.commit(transaction).is_err());
    assert_eq!(b.store, before);
    assert!(!fs::read_dir(f.0.parent().unwrap()).unwrap().flatten().any(|e| e.path().extension().is_some_and(|ext| ext == "tmp")));
    fs::remove_dir(&f.0).unwrap();
    let request = TagRequest::Create { name: "project".into(), color: 2, assign: vec![] };
    assert!(b.apply(request).changed);
    assert_eq!(book(Some(f.0.clone())).store, b.store);
}

#[test]
fn waiting_for_tags_returns_only_after_queued_changes_are_on_disk() {
    fn slow_key(path: &FsPath) -> Option<FileKey> {
        std::thread::sleep(Duration::from_millis(100));
        Some(FileKey { volume: 3, id: path.display().bytes().last()?.into() })
    }
    fn offline(keys: &[(FileKey, &FsPath)]) -> Vec<Resolved> {
        keys.iter().map(|_| Resolved::Unavailable).collect()
    }
    let f = TempFile::new("wait-saved");
    let worker = TagWorker::with_book(Book::load(Some(f.0.clone()), slow_key, offline), TagCell::default(), Arc::new(|| {})).unwrap();
    for name in ["a", "b", "c"] {
        worker.submit(None, TagRequest::Command { name: "Important".into(), items: vec![path(&format!(r"c:\{name}"))] });
    }
    worker.wait_saved(Duration::from_secs(20));
    assert_eq!(Book::load(Some(f.0.clone()), slow_key, offline).store.files.len(), 3);
    let started = Instant::now();
    worker.wait_saved(Duration::from_secs(20));
    assert!(started.elapsed() < Duration::from_secs(10));
}
