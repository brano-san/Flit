use super::*;

fn p(s: &str) -> FsPath {
    FsPath::parse(s).unwrap()
}

fn report(batches: Vec<Batch>) -> Report {
    let mut r = Report::new();
    batches.into_iter().for_each(|b| r.apply(b));
    r
}

fn names(r: &Report, id: u32) -> Vec<&str> {
    r.children(id).iter().map(|&n| std::str::from_utf8(r.name(n)).unwrap()).collect()
}

fn sample() -> Report {
    let mut first = Batch { kinds: vec!["mkv".into(), "txt".into()], ..Batch::default() };
    first.push(0, b"video", DIR, 0, 0);
    first.push(0, b"notes.txt", 4, 10, 4096);
    first.push(1, b"small.mkv", 3, 100, 100);
    let mut second = Batch::default();
    second.push(1, b"big.mkv", 3, 900, 50);
    second.push(1, b"deep", DIR, 0, 0);
    second.push(5, b"last.txt", 4, 5, 8);
    report(vec![first, second])
}

#[test]
fn batches_grow_every_parent_and_keep_children_together_across_a_split_folder() {
    let mut r = sample();
    assert_eq!(r.totals(0), Totals { bytes: 1015, disk: 4254, files: 4 });
    assert_eq!(r.totals(1), Totals { bytes: 1005, disk: 158, files: 3 });
    (0..6).for_each(|id| r.sort(id));
    assert_eq!(names(&r, 0), ["notes.txt", "video"]);
    assert_eq!(names(&r, 1), ["small.mkv", "big.mkv", "deep"]);
    r.measure_logical(true);
    (0..6).for_each(|id| r.sort(id));
    assert_eq!(names(&r, 0), ["video", "notes.txt"]);
    assert_eq!(names(&r, 1), ["big.mkv", "small.mkv", "deep"]);
}

#[test]
fn a_removed_folder_leaves_its_parents_and_late_entries_do_not_bring_it_back() {
    let mut r = sample();
    assert!(r.remove(5));
    assert!(!r.remove(5) && !r.remove(0));
    assert_eq!(r.totals(0), Totals { bytes: 1010, disk: 4246, files: 3 });
    assert!(!r.attached(5) && !r.attached(6));
    let mut late = Batch::default();
    late.push(5, b"late.txt", 4, 1000, 1000);
    r.apply(late);
    assert_eq!(r.totals(0).files, 3);
    assert_eq!(names(&r, 1).len(), 2);
}

#[test]
fn an_entry_removed_during_the_scan_stays_out_when_its_folder_goes_on() {
    let mut r = Report::new();
    let mut a = Batch::default();
    a.push(0, b"one", NO_EXTENSION, 1, 1);
    a.push(0, b"two", NO_EXTENSION, 2, 2);
    r.apply(a);
    assert!(r.remove(1));
    let mut b = Batch::default();
    b.push(0, b"three", NO_EXTENSION, 3, 3);
    r.apply(b);
    r.sort(0);
    assert_eq!(names(&r, 0), ["three", "two"]);
    assert_eq!(r.totals(0), Totals { bytes: 5, disk: 5, files: 2 });
}

#[test]
fn folded_files_count_in_every_parent() {
    let mut r = sample();
    let mut b = Batch::default();
    b.fold(5, 10, 20, 2);
    b.fold(5, 1, 1, 1);
    r.apply(b);
    assert!(r.folded);
    assert_eq!(r.totals(0), Totals { bytes: 1026, disk: 4275, files: 7 });
}

#[test]
fn the_digest_of_a_folder_lists_only_its_own_types_and_largest_files() {
    let mut r = sample();
    r.measure_logical(true);
    let d = r.digest(1, None);
    assert_eq!(d.kinds.iter().map(|k| (r.extension(k.kind), k.total.files)).collect::<Vec<_>>(), [("mkv", 2), ("txt", 1)]);
    assert_eq!(d.top.iter().map(|&id| r.name(id)).collect::<Vec<_>>(), [&b"big.mkv"[..], b"small.mkv", b"last.txt"]);
    assert_eq!(r.digest(0, Some(4)).top.iter().map(|&id| r.name(id)).collect::<Vec<_>>(), [&b"notes.txt"[..], b"last.txt"]);
}

#[test]
fn the_digest_keeps_the_two_hundred_largest_files() {
    let mut b = Batch::default();
    (0..500u64).for_each(|n| b.push(0, format!("{n}").as_bytes(), NO_EXTENSION, n * 7 % 500, 0));
    let mut r = report(vec![b]);
    r.measure_logical(true);
    let sizes: Vec<u64> = r.digest(0, None).top.iter().map(|&id| r.size(id)).collect();
    assert_eq!(sizes, (300..500).rev().collect::<Vec<_>>());
}

#[test]
fn a_chain_joins_folders_that_hold_almost_everything() {
    let mut b = Batch::default();
    b.push(0, b"a", DIR, 0, 0);
    b.push(1, b"b", DIR, 0, 0);
    b.push(1, b"crumb", NO_EXTENSION, 1, 1);
    b.push(2, b"c", DIR, 0, 0);
    b.push(4, b"left", NO_EXTENSION, 500, 500);
    b.push(4, b"right", NO_EXTENSION, 499, 499);
    let mut r = report(vec![b]);
    assert_eq!(r.chain(1), 4);
    assert_eq!(r.trail(4, 1), [2, 4]);
}

#[test]
fn paths_are_built_and_found_on_both_platforms() {
    let mut b = Batch::default();
    b.push(0, "文档".as_bytes(), DIR, 0, 0);
    b.push(1, b"Photo.PNG", NO_EXTENSION, 1, 1);
    let r = report(vec![b]);
    for (base, file) in [(r"C:\", r"C:\文档\Photo.PNG"), (r"C:\x", r"C:\x\文档\Photo.PNG"), ("/tmp", "/tmp/文档/Photo.PNG")] {
        assert_eq!(r.path(&p(base), 2), p(file));
        assert_eq!(r.path(&p(base), 0), p(base));
        assert_eq!(r.find(&p(base), &p(file)), Some(2));
        assert_eq!(r.find(&p(base), &p(base)), Some(0));
    }
    assert_eq!(r.find(&p(r"C:\X"), &p(r"c:\x\文档\photo.png")), Some(2));
    assert_eq!(r.find(&p("/tmp"), &p("/tmp/文档/photo.png")), None);
    assert_eq!(r.find(&p(r"C:\x"), &p(r"C:\xy\文档")), None);
}
