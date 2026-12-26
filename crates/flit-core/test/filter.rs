use super::*;
use crate::listing::{attr, ChangeKind, DirChange, DirSnapshot, Meta};
use crate::path::FsPath;
use crate::sort::{self, CaseMode, SortField, SortKeys, SortSpec, ViewSpec};
use crate::view::DirView;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn hit(pattern: &str, name: impl AsRef<[u8]>) -> bool {
    let mut listing = Listing::default();
    listing.push(name.as_ref(), Meta::default());
    let mut filter = NameFilter::new(pattern).unwrap();
    filter.sync(&listing, &[0]);
    filter.rows() == [0]
}

fn snap(names: &[&str]) -> Arc<DirSnapshot> {
    let mut listing = Listing::default();
    let mut keys = SortKeys::new(CaseMode::Insensitive);
    for (k, n) in names.iter().enumerate() {
        let i = listing.push(n.as_bytes(), Meta { size: k as u64, ..Default::default() });
        keys.push(listing.name(i));
    }
    let view = ViewSpec::default();
    let mut order = Vec::new();
    sort::sort(&listing, &keys, view, &mut order);
    Arc::new(DirSnapshot { gen: 1, path: FsPath::parse(r"C:\t").unwrap(), listing, keys, order, view, done: true, error: None, elapsed: Duration::ZERO })
}

fn rows(v: &DirView) -> Vec<String> {
    v.rows().iter().map(|&i| String::from_utf8_lossy(v.listing().name(i)).into_owned()).collect()
}

fn added(name: &str) -> DirChange {
    DirChange { label: crate::listing::Label::Keep, kind: ChangeKind::Added, name: name.into(), meta: Some(Meta::default()) }
}

#[test]
fn sparse_and_empty_refinements_release_the_large_row_buffer_and_allow_retyping() {
    let mut listing = Listing::default();
    for i in 0..PARALLEL_FROM {
        listing.push(format!("r{i:06}").as_bytes(), Meta::default());
    }
    let order: Vec<_> = (0..listing.len() as u32).collect();
    let mut broad = NameFilter::new("r").unwrap();
    broad.sync(&listing, &order);
    assert_eq!(broad.rows(), order);
    let mut single = NameFilter::new("r000000").unwrap();
    single.refine(broad, &listing, &order);
    assert_eq!(single.rows(), [0]);
    assert_eq!(single.rows.capacity(), 1);
    let mut empty = NameFilter::new("r000000x").unwrap();
    empty.refine(single, &listing, &order);
    assert!(empty.rows().is_empty());
    assert_eq!(empty.rows.capacity(), 0);
    let mut again = NameFilter::new("r").unwrap();
    again.sync(&listing, &order);
    assert_eq!(again.rows(), order);
    let mut empty = NameFilter::new("rx").unwrap();
    empty.refine(again, &listing, &order);
    assert_eq!(empty.rows.capacity(), 0);

    let mut view = DirView::new(snap(&["r000000", "r000001"]));
    for (query, expected) in [("r", 2), ("r000000", 1), ("r000000x", 0), ("r000000", 1), ("r", 2), ("rx", 0), ("", 2)] {
        view.set_filter(query);
        assert_eq!(view.rows().len(), expected, "{query}");
    }
}

#[test]
fn w3_folder_masks_include_either_extension_and_hide_drafts() {
    let mut v = DirView::new(snap(&["final.JPG", "draft.png", "cover.png", "notes.txt", "candidate.jpg.tmp"]));
    v.set_filter("*.jpg;*.png;!*draft*");
    assert_eq!(rows(&v), ["cover.png", "final.JPG"]);
    v.set_filter("!*draft*");
    assert_eq!(rows(&v), ["candidate.jpg.tmp", "cover.png", "final.JPG", "notes.txt"]);
}

#[test]
fn w3_folder_attributes_intersect_with_masks_and_recheck_changed_entries() {
    let mut v = DirView::new(snap(&["alpha.jpg", "beta.png", "gamma.txt"]));
    v.set_filter("*.jpg;*.png size:>=1 ext:jpg;png");
    assert_eq!(rows(&v), ["beta.png"]);
    v.apply(&DirChange { label: crate::listing::Label::Keep, kind: ChangeKind::Modified, name: "alpha.jpg".into(), meta: Some(Meta { size: 2, ..Meta::default() }) });
    assert_eq!(rows(&v), ["alpha.jpg", "beta.png"]);
    v.set_filter("*.jpg;*.png size:>2");
    assert!(rows(&v).is_empty());
}

#[test]
fn extension_filter_matches_ascii_and_contextual_unicode_case() {
    let mut snapshot = snap(&["cover.JpG", "greek.ΟΣ", "notes.txt", "directory.JPG"]);
    Arc::make_mut(&mut snapshot).listing.entries[3].attrs |= attr::DIR;
    let mut v = DirView::new(snapshot);
    v.set_filter("ext:.jpg;ος");
    assert_eq!(rows(&v), ["cover.JpG", "greek.ΟΣ"]);
    v.set_filter("ext:οσ");
    assert!(v.rows().is_empty());
}

#[test]
fn fuzzy_match_ignores_case_in_any_script() {
    assert!(NameFilter::new("").is_none());
    assert!(hit("REP", "annual report.pdf"));
    assert!(hit("rt.P", "annual report.pdf"));
    assert!(!hit("reports", "annual report.pdf"));
    assert!(hit("arpdf", "annual report.pdf"), "letters match in order, not only side by side");
    assert!(!hit("fdp", "annual report.pdf"));
    assert!(hit("мдк", "Мой ДОКУМЕНТ.txt"));
    assert!(hit("док", "Мой ДОКУМЕНТ.txt"));
    assert!(hit("ß", "Straße"));
    assert!(!hit("д", "plain ascii"));
    assert!(hit("a\u{FFFD}b", "a\u{FFFD}b"));
    let invalid = [b'x', 0xED, 0xA0, 0x80, b'y'];
    assert!(!hit("yx", invalid));
    assert!(hit("x\u{FFFD}", invalid));
}

#[test]
fn wildcards_match_the_whole_name() {
    assert!(hit("*.TXT", "notes.txt"));
    assert!(!hit("*.txt", "notes.txt.bak"));
    assert!(hit("*.txt*", "notes.txt.bak"));
    assert!(hit("n?tes*", "Notes.md"));
    assert!(!hit("n?tes", "Notes.md"));
    assert!(hit("ф?йл.*", "Файл.doc"));
    assert!(hit("*a*b*c*", "xxaxxbxxcxx"));
    assert!(!hit("*a*b*c*", "xxaxxcxxbxx"));
    assert!(hit("?", "я"));
    assert!(!hit("??", "я"));
    assert!(hit("*", ""));
    assert!(!hit("?", ""));
}

#[test]
fn filtered_rows_drive_selection_and_lookup() {
    let mut v = DirView::new(snap(&["alpha.rs", "beta.txt", "gamma.rs", "delta.md"]));
    v.select_all();
    v.focus = Some(1);
    v.set_filter(".RS");
    assert!(v.is_filtered());
    assert_eq!(rows(&v), ["alpha.rs", "gamma.rs"]);
    assert_eq!((v.total_rows(), v.rows().len()), (4, 2));
    assert_eq!(v.selected().collect::<Vec<_>>(), [0, 2]);
    assert_eq!((v.selected_count(), v.focus), (2, None));
    assert_eq!(v.row_of(2), Some(1));
    assert_eq!(v.row_of(1), None);
    v.clear_selection();
    v.select_all();
    assert_eq!(v.selected_count(), 2);
    v.set_filter("");
    assert!(!v.is_filtered());
    assert_eq!(rows(&v), ["alpha.rs", "beta.txt", "delta.md", "gamma.rs"]);
    assert_eq!(v.selected_count(), 2, "hidden rows do not come back selected");
}

#[test]
fn diffs_resorts_and_sizes_respect_the_filter() {
    let mut v = DirView::new(snap(&["a1", "b1", "a2"]));
    v.set_filter("a");
    v.apply_all([added("a0"), added("zz"), DirChange { label: crate::listing::Label::Keep, kind: ChangeKind::Removed, name: "a2".into(), meta: None }]);
    assert_eq!(rows(&v), ["a0", "a1"]);
    v.apply(&DirChange { label: crate::listing::Label::Keep, kind: ChangeKind::Modified, name: "a0".into(), meta: Some(Meta { attrs: attr::HIDDEN, ..Default::default() }) });
    assert_eq!(rows(&v), ["a1"]);
    let by_size = ViewSpec { sort: SortSpec { field: SortField::Size, descending: true, ..Default::default() }, show_hidden: true, ..Default::default() };
    let mut order = Vec::new();
    sort::sort(v.listing(), &v.snap().keys, by_size, &mut order);
    let base = v.listing().len();
    v.apply(&added("a9"));
    v.merge_order(order, by_size, base);
    v.set_dir_stats(0, crate::listing::DirStats { size: 5_000_000, ..Default::default() });
    v.set_dir_stats(3, crate::listing::DirStats { size: 1_000_000, ..Default::default() });
    v.set_dir_stats(5, crate::listing::DirStats { size: 3_000_000, ..Default::default() });
    assert_eq!(rows(&v), ["a1", "a9", "a0"]);
    assert_eq!(v.total_rows(), 5);
}

#[test]
fn growing_snapshots_keep_the_filter() {
    let mut v = DirView::new(snap(&["x1", "y1"]));
    v.set_filter("y");
    v.replace(snap(&["x1", "y1", "y2", "x2"]));
    assert_eq!(rows(&v), ["y1", "y2"]);
    v.replace(snap(&["q"]));
    assert!(rows(&v).is_empty());
}

#[test]
fn narrowing_keeps_rows_outside_the_visible_order_ready_for_later_changes() {
    let mut v = DirView::new(snap(&["report", "reply", "rope", "readme"]));
    let hidden = |name: &str| DirChange { meta: Some(Meta { attrs: attr::HIDDEN, ..Default::default() }), ..added(name) };
    v.apply_all([hidden("reply"), hidden("report")]);
    v.set_filter("re");
    v.set_filter("repo");
    assert!(v.rows().is_empty());
    v.apply_all([added("reply"), added("report")]);
    assert_eq!(rows(&v), ["report"]);
    v.set_filter("repor");
    v.apply(&added("report2"));
    v.set_filter("report2");
    assert_eq!(rows(&v), ["report2"]);
}

#[test]
fn narrowing_reuses_previous_matches() {
    let names: Vec<String> = (0..100_000).map(|i| format!("Item {i} {}", if i % 3 == 0 { "Ёлка" } else { "x" })).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut typed = DirView::new(snap(&refs));
    let mut direct = DirView::new(snap(&refs));
    for text in ["1", "12", "12 ", "12 ё", "1", "", "*7", "*7*"] {
        typed.set_filter(text);
        direct.set_filter("");
        direct.set_filter(text);
        assert_eq!(typed.rows(), direct.rows(), "{text:?}");
    }
}

#[test]
fn filters_100k_entries_instantly() {
    let mut listing = Listing::default();
    let mut keys = SortKeys::new(CaseMode::Insensitive);
    for k in 0..100_000u32 {
        let name = match k % 4 {
            0 => format!("file{k}.txt"),
            1 => format!("IMG_{:05}.JPG", k),
            2 => format!("Документ {k} (копия).docx"),
            _ => format!("Report-{k}-final.pdf"),
        };
        let i = listing.push(name.as_bytes(), Meta::default());
        keys.push(listing.name(i));
    }
    let view = ViewSpec::default();
    let mut order = Vec::new();
    sort::sort(&listing, &keys, view, &mut order);
    let snap = Arc::new(DirSnapshot { gen: 1, path: FsPath::parse(r"C:\big").unwrap(), listing, keys, order, view, done: true, error: None, elapsed: Duration::ZERO });
    let mut v = DirView::new(snap);
    v.select_all();
    let mut worst = Duration::ZERO;
    for text in ["1", "12", "123", "1234", "", "копия", "*.jpg", "report"] {
        let t = Instant::now();
        v.set_filter(text);
        worst = worst.max(t.elapsed());
    }
    assert_eq!(v.rows().len(), 25_000);
    assert!(v.selected().all(|i| v.listing().name(i).starts_with(b"Report-")));
    v.select_all();
    assert_eq!(v.selected_count(), 25_000);
    if !cfg!(debug_assertions) {
        assert!(worst < Duration::from_millis(30), "slowest keystroke took {worst:?}");
    }
}

#[test]
fn the_words_of_the_search_work_in_the_folder_filter() {
    let mut snapshot = snap(&["alpha.rs", "beta.txt", "docs"]);
    let s = Arc::make_mut(&mut snapshot);
    s.view.show_hidden = true;
    s.view.deep = true;
    s.listing.entries[2].attrs |= attr::DIR;
    s.listing.entries[1].attrs |= attr::HIDDEN;
    let day = |text: &str| crate::query_attrs::date_range(text, crate::query_attrs::Clock::system(0)).unwrap().0;
    s.listing.entries[0].modified = day("2020-05-05");
    s.listing.entries[1].modified = day("2024-05-05");
    s.listing.entries[1].accessed = day("2023-05-05");
    s.listing.entries[0].created = day("2019-05-05");
    let i = s.listing.push_nested(b"Main.rs", Meta { size: 9, ..Meta::default() }, 0, b"docs\\Src");
    s.keys.push(s.listing.name(i));
    sort::sort(&s.listing, &s.keys, s.view, &mut s.order);
    let mut v = DirView::new(snapshot);
    for (query, expected) in [
        ("dm:2020", vec!["alpha.rs"]),
        ("modified:2020", vec!["alpha.rs"]),
        ("dc:2019", vec!["alpha.rs"]),
        ("da:2023", vec!["beta.txt"]),
        ("attrib:hidden", vec!["beta.txt"]),
        ("path:src", vec!["Main.rs"]),
        (r"path:docs\src", vec!["Main.rs"]),
        ("path:docs/src/*.rs", vec!["Main.rs"]),
        (r"path:regex:^docs/.*\.rs$", vec!["Main.rs"]),
        ("!path:src file:", vec!["alpha.rs", "beta.txt"]),
        (r"regex:^m.*\.rs$", vec!["Main.rs"]),
        ("folder:doc", vec!["docs"]),
        ("file:*.rs", vec!["alpha.rs", "Main.rs"]),
        ("regex:(", vec![]),
    ] {
        v.set_filter(query);
        let mut found = rows(&v);
        found.sort_by_key(|n| n.to_lowercase());
        assert_eq!(found, expected, "{query}");
    }
}

#[test]
fn a_condition_that_cannot_be_read_marks_the_filter_as_invalid() {
    for (text, invalid) in [("size:10x", true), ("kind:pic", true), ("regex:[", true), ("dm:", true), ("a dm:", true), ("size:>1", false), ("zzz", false), ("dm:2020", false)] {
        assert_eq!(NameFilter::new(text).unwrap().invalid(), invalid, "{text}");
    }
}
