use super::*;
use crate::path::FsPath;
use crate::listing::Meta;
use crate::sort::{CaseMode, SortField, SortKeys, SortSpec};
use std::time::Duration;

impl DirView {
    pub(crate) fn shown_counts_cached(&self) -> bool {
        self.shown_dirs.0.load(Ordering::Relaxed) != STALE
    }
}

pub(crate) fn snap(names: &[&str]) -> Arc<DirSnapshot> {
    let mut listing = Listing::default();
    let mut keys = SortKeys::new(CaseMode::Insensitive);
    for n in names {
        let i = listing.push(n.as_bytes(), Meta { size: n.len() as u64, ..Default::default() });
        keys.push(listing.name(i));
    }
    let view = ViewSpec::default();
    let mut order = Vec::new();
    sort::sort(&listing, &keys, view, &mut order);
    Arc::new(DirSnapshot { gen: 1, path: FsPath::parse("C:\\t").unwrap(), listing, keys, order, view, done: true, error: None, elapsed: Duration::ZERO })
}

fn rows(v: &DirView) -> Vec<String> {
    v.rows().iter().map(|&i| String::from_utf8_lossy(v.listing().name(i)).into_owned()).collect()
}

fn change(kind: ChangeKind, name: &str, size: u64) -> DirChange {
    DirChange { label: crate::listing::Label::Keep, kind, name: name.into(), meta: Some(Meta { size, ..Default::default() }) }
}

#[test]
fn type_filters_reuse_positions_then_release_them_along_with_disabled_groups() {
    let mut snapshot = snap(&["a.md", "b.txt", "c.txt"]);
    Arc::make_mut(&mut snapshot).view.group.field = GroupField::Type;
    let mut v = DirView::new(snapshot);
    let md = type_key(v.listing(), 0);
    let txt = type_key(v.listing(), 1);
    v.set_shape(None, FxHashSet::from_iter([md]));
    let positions = v.pos.as_ptr();
    assert_eq!(v.row_of(1), Some(0));
    v.set_shape(None, FxHashSet::from_iter([txt]));
    assert_eq!(v.pos.as_ptr(), positions);
    assert_eq!(v.row_of(0), Some(0));
    assert_eq!(v.row_of(1), None);
    v.set_shape(None, FxHashSet::default());
    assert_eq!(v.pos.capacity(), 0);
    assert_eq!(v.groups.len(), 2);
    v.merge_order(vec![0, 1, 2], ViewSpec::default(), 3);
    assert_eq!(v.groups.capacity(), 0);
    v.set_shape(None, FxHashSet::from_iter([md]));
    assert_eq!(v.rows(), [1, 2]);
}

#[test]
fn repeated_recycle_names_share_one_candidate_and_promote_in_listing_order() {
    let mut snapshot = snap(&vec!["README.md"; 10_000]);
    Arc::make_mut(&mut snapshot).path = FsPath::recycle_bin();
    let mut view = DirView::new(snapshot);
    assert_eq!(view.find(b"README.md"), Some(0));
    assert_eq!(view.names.as_ref().unwrap().first.len(), 1);
    for _ in 0..1000 {
        assert_eq!(view.find(b"README.md"), Some(0));
    }
    let remove = change(ChangeKind::Removed, "README.md", 0);
    view.apply_all(std::iter::repeat_n(&remove, 9999));
    assert_eq!(view.find(b"README.md"), Some(9999));
    view.apply(&remove);
    assert_eq!(view.find(b"README.md"), None);
    assert!(view.rows().is_empty());
}

#[test]
fn duplicate_runs_skip_deleted_and_nested_names_before_resuming() {
    let mut s = snap(&["same", "same", "same", "same", "same", "same", "same"]);
    let snap = Arc::make_mut(&mut s);
    snap.listing.mark_deleted(3);
    snap.listing.entries[5].attrs |= attr::NESTED;
    snap.listing.nested = 1;
    snap.order.retain(|&i| i != 3 && i != 5);
    let mut view = DirView::new(s);
    for i in [0, 1, 2, 4, 6] {
        assert_eq!(view.find(b"same"), Some(i));
        view.apply(&change(ChangeKind::Removed, "same", 0));
    }
    assert_eq!(view.find(b"same"), None);
}

#[test]
fn colliding_duplicate_names_advance_independently_and_reset_on_replace() {
    let a = "Report 168.txt";
    let b = "Report 300.txt";
    assert_eq!(hash::hash(a.as_bytes()), hash::hash(b.as_bytes()));
    let mut view = DirView::new(snap(&[a, b, b, a, a, b]));
    view.apply(&change(ChangeKind::Removed, a, 0));
    view.apply(&change(ChangeKind::Removed, b, 0));
    assert_eq!(view.find(a.as_bytes()), Some(3));
    assert_eq!(view.find(b.as_bytes()), Some(2));
    view.apply(&change(ChangeKind::Removed, a, 0));
    assert_eq!(view.find(a.as_bytes()), Some(4));
    view.replace(snap(&["x", "y", b]));
    view.apply(&change(ChangeKind::Removed, b, 0));
    assert_eq!(view.find(b.as_bytes()), None);
}

#[test]
fn oversized_changes_never_alias_the_longest_storable_name_after_growth() {
    let prefix = "a".repeat(u16::MAX as usize);
    let oversized = format!("{prefix}a");
    let mut view = DirView::new(snap(&[]));
    view.apply(&change(ChangeKind::Added, &oversized, 1));
    assert_eq!(view.find(prefix.as_bytes()), None);
    for i in 0..31 {
        view.apply(&change(ChangeKind::Added, &format!("file-{i}"), 1));
    }
    assert_eq!(view.find(prefix.as_bytes()), None);
    view.apply(&change(ChangeKind::Removed, &prefix, 0));
    assert_eq!(view.rows().len(), 31);
    assert_eq!(view.listing().len(), 31);
    view.apply(&change(ChangeKind::Added, &prefix, 2));
    let index = view.find(prefix.as_bytes()).unwrap();
    view.apply(&change(ChangeKind::Modified, &oversized, 3));
    view.apply(&change(ChangeKind::Removed, &oversized, 0));
    assert_eq!(view.find(oversized.as_bytes()), None);
    assert_eq!(view.find(prefix.as_bytes()), Some(index));
    assert_eq!(view.listing().entries[index as usize].size, 2);
    assert_eq!(view.listing().len(), 32);
    view.apply(&change(ChangeKind::Removed, &prefix, 0));
    assert_eq!(view.rows().len(), 31);
}

#[test]
fn live_updates_disambiguate_different_names_with_the_same_full_hash() {
    let a = "Report 168.txt";
    let b = "Report 300.txt";
    assert_eq!(hash::hash(a.as_bytes()), hash::hash(b.as_bytes()));
    let mut view = DirView::new(snap(&[a, b]));
    assert_eq!(view.find(b.as_bytes()), Some(1));
    view.apply(&change(ChangeKind::Removed, a, 0));
    assert_eq!(view.find(a.as_bytes()), None);
    assert_eq!(view.find(b.as_bytes()), Some(1));
    view.apply(&change(ChangeKind::Added, a, 1));
    assert_eq!(view.find(a.as_bytes()), Some(2));
    assert_eq!(view.find(b.as_bytes()), Some(1));
}

#[test]
fn name_lookup_keeps_the_first_live_top_level_duplicate_across_removals() {
    let mut s = snap(&["same", "x", "same"]);
    let snapshot = Arc::make_mut(&mut s);
    snapshot.listing.push_nested(b"same", Meta::default(), 0, b"folder");
    snapshot.keys.push(b"same");
    let mut view = DirView::new(s);
    for i in [0, 2] {
        assert_eq!(view.find(b"same"), Some(i));
        view.apply(&change(ChangeKind::Removed, "same", 0));
    }
    assert_eq!(view.find(b"same"), None);
    view.apply(&change(ChangeKind::Added, "same", 12));
    assert_eq!(view.find(b"same"), Some(4));
    assert_eq!(view.find(b"x"), Some(1));
    view.replace(snap(&["x"]));
    assert_eq!(view.find(b"same"), None);
    assert_eq!(view.find(b"x"), Some(0));
}

#[test]
fn first_addition_to_a_packed_snapshot_keeps_capacity_bounded() {
    let names: Vec<_> = (0..10_000).map(|i| format!("file-{i}")).collect();
    let mut s = snap(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let packed = Arc::make_mut(&mut s);
    packed.listing.shrink();
    packed.keys.shrink();
    packed.order.shrink_to_fit();
    let mut view = DirView::new(s);
    view.apply(&change(ChangeKind::Added, "next", 2));
    assert_eq!(view.find(b"next"), Some(10_000));
    let listing = view.listing();
    assert!(listing.entries.capacity() < 12_000);
    assert!(listing.names.capacity() < listing.names.len() * 12 / 10);
    assert!(view.snap().order.capacity() < 12_000);
    assert_eq!(view.snap().keys.len(), listing.len());
    assert_eq!(listing.name(*view.rows().last().unwrap()), b"next");
}

#[test]
fn graft_into_a_packed_tree_reserves_the_child_name_and_parent_path() {
    let mut s = snap(&vec!["folder0"; 10_000]);
    let packed = Arc::make_mut(&mut s);
    packed.view.tree = true;
    for entry in &mut packed.listing.entries {
        entry.attrs = attr::DIR;
    }
    packed.listing.shrink();
    packed.keys.shrink();
    packed.order.shrink_to_fit();
    let mut view = DirView::new(s);
    let mut child = Listing::default();
    child.push(b"child", Meta::default());
    let folder = vec![b'x'; 8000];
    assert_eq!(view.graft(&folder, &child), 1);
    let listing = view.listing();
    assert_eq!(listing.folder(10_000), folder);
    assert_eq!(listing.name(10_000), b"child");
    assert_eq!(view.snap().keys.len(), listing.len());
    assert!(listing.entries.capacity() < 12_000, "{}", listing.entries.capacity());
    assert!(listing.names.capacity() < 90_000, "{}", listing.names.capacity());
    assert!(view.snap().order.capacity() < 12_000);
}

#[test]
fn diffs_keep_order_and_indices() {
    let mut v = DirView::new(snap(&["b", "d", "f"]));
    v.set_selected(1, true);
    v.apply(&change(ChangeKind::Added, "a", 1));
    v.apply(&change(ChangeKind::Added, "e", 1));
    v.apply(&change(ChangeKind::Removed, "b", 0));
    v.apply(&change(ChangeKind::Removed, "zzz", 0));
    v.apply(&change(ChangeKind::Added, "e", 7));
    assert_eq!(rows(&v), ["a", "d", "e", "f"]);
    assert!(v.is_selected(1), "index of 'd' is stable");
    assert_eq!(v.listing().len(), 5, "tombstone kept");
    assert_eq!(v.listing().entries[4].size, 7);
    assert_eq!(v.find(b"b"), None);
    assert_eq!(v.row_of(1), Some(1));
}

#[test]
fn modified_moves_row_under_size_sort() {
    let s = snap(&["aa", "b", "cccc"]);
    let mut v = DirView::new(s);
    let view = ViewSpec { sort: SortSpec { field: SortField::Size, descending: false, ..Default::default() }, show_hidden: false, ..Default::default() };
    let mut order = Vec::new();
    sort::sort(v.listing(), &v.snap.keys, view, &mut order);
    let n = v.listing().len();
    v.merge_order(order, view, n);
    assert_eq!(rows(&v), ["b", "aa", "cccc"]);
    v.apply(&change(ChangeKind::Modified, "b", 100));
    assert_eq!(rows(&v), ["aa", "cccc", "b"]);
}

#[test]
fn new_tags_move_rows_only_when_the_view_uses_them() {
    let mut v = DirView::new(snap(&["a", "b", "c"]));
    v.set_tags(&[(2, 1), (9, 1)]);
    assert_eq!((rows(&v), v.listing().entries[2].tags), (vec!["a".to_owned(), "b".into(), "c".into()], 1));
    let view = ViewSpec { sort: SortSpec { field: SortField::Tag, ..Default::default() }, ..Default::default() };
    let mut order = Vec::new();
    sort::sort(v.listing(), &v.snap.keys, view, &mut order);
    let n = v.listing().len();
    v.merge_order(order, view, n);
    assert_eq!(rows(&v), ["c", "a", "b"]);
    v.set_tags(&[(1, 0b10), (2, 0)]);
    assert_eq!(rows(&v), ["b", "a", "c"]);
}

#[test]
fn merge_after_concurrent_changes() {
    let mut v = DirView::new(snap(&["a", "c"]));
    let view = ViewSpec { sort: SortSpec { field: SortField::Name, descending: true, ..Default::default() }, show_hidden: false, ..Default::default() };
    let mut order = Vec::new();
    sort::sort(v.listing(), &v.snap.keys, view, &mut order);
    v.apply(&change(ChangeKind::Added, "b", 1));
    v.apply(&change(ChangeKind::Removed, "c", 0));
    v.merge_order(order, view, 2);
    assert_eq!(rows(&v), ["b", "a"]);
}

#[test]
fn merging_an_order_keeps_rows_that_traded_visibility_and_new_entries() {
    let mut v = DirView::new(snap(&["alpha", "beta"]));
    let hidden = |name: &str| DirChange { meta: Some(Meta { attrs: attr::HIDDEN, ..Default::default() }), ..change(ChangeKind::Modified, name, 0) };
    v.apply(&hidden("beta"));
    let order = v.snap.order.clone();
    v.apply_all([hidden("alpha"), change(ChangeKind::Modified, "beta", 1), change(ChangeKind::Added, "gamma", 2)]);
    v.merge_order(order, ViewSpec::default(), 2);
    assert_eq!(rows(&v), ["beta", "gamma"]);
}

#[test]
fn merge_keeps_the_worker_order_buffer_when_no_rows_were_added() {
    let mut v = DirView::new(snap(&["a", "c", "b"]));
    v.focus = Some(1);
    v.anchor = Some(0);
    v.set_selected(1, true);
    let view = ViewSpec { sort: SortSpec { descending: true, ..Default::default() }, ..Default::default() };
    let mut order = Vec::new();
    sort::sort(v.listing(), &v.snap.keys, view, &mut order);
    let original = order.as_ptr();
    v.merge_order(order, view, 3);
    assert_eq!(rows(&v), ["c", "b", "a"]);
    assert_eq!(v.snap.order.as_ptr(), original);
    assert_eq!((v.focus, v.anchor, v.row_of(1)), (Some(1), Some(0), Some(0)));
    assert_eq!(v.selected().collect::<Vec<_>>(), [1]);
}

#[test]
fn merging_folder_usage_discovers_entries_shown_while_the_worker_sorted() {
    let mut snapshot = snap(&["a", "b"]);
    let initial = Arc::make_mut(&mut snapshot);
    initial.listing.entries[0].attrs |= attr::HIDDEN;
    initial.order.retain(|&i| i != 0);
    let view = ViewSpec { group: sort::GroupSpec { field: GroupField::FolderUsage, ..Default::default() }, ..initial.view };
    let mut order = Vec::new();
    sort::sort(&initial.listing, &initial.keys, view, &mut order);
    let mut v = DirView::new(snapshot);
    v.apply(&change(ChangeKind::Modified, "a", 1));
    v.merge_order(order, view, 2);
    assert_eq!(rows(&v), ["a", "b"]);
}

#[test]
fn opening_one_folded_group_keeps_other_groups_folded() {
    let snapshot = snap(&["a.txt", "b.txt", "c.jpg", "d.png"]);
    let view = ViewSpec { group: sort::GroupSpec { field: GroupField::Type, ..Default::default() }, ..snapshot.view };
    let mut order = Vec::new();
    sort::sort(&snapshot.listing, &snapshot.keys, view, &mut order);
    let base = snapshot.listing.len();
    let mut v = DirView::new(snapshot);
    v.merge_order(order, view, base);
    v.fold_all(true);
    assert!(v.rows().is_empty());
    v.toggle_group(2);
    assert_eq!(rows(&v), ["a.txt", "b.txt"]);
    v.toggle_group(2);
    assert!(v.rows().is_empty());
    v.fold_all(false);
    assert_eq!(rows(&v), ["c.jpg", "d.png", "a.txt", "b.txt"]);
}

#[test]
fn entries_that_turn_invisible_lose_selection_and_focus() {
    let mut v = DirView::new(snap(&["a", "b", "c"]));
    v.select_all();
    (v.focus, v.anchor) = (Some(1), Some(2));
    v.apply(&DirChange { label: crate::listing::Label::Keep, kind: ChangeKind::Modified, name: "b".into(), meta: Some(Meta { attrs: attr::HIDDEN, ..Default::default() }) });
    assert_eq!(rows(&v), ["a", "c"]);
    assert_eq!((v.selected_count(), v.focus, v.anchor), (2, None, Some(2)));
    v.apply(&change(ChangeKind::Removed, "c", 0));
    assert_eq!(v.selected().collect::<Vec<_>>(), [0]);
    assert_eq!((v.selected_count(), v.anchor), (1, None));
    let shown = ViewSpec { show_hidden: true, ..Default::default() };
    let mut order = Vec::new();
    sort::sort(v.listing(), &v.snap.keys, shown, &mut order);
    v.merge_order(order, shown, 3);
    v.select_all();
    assert_eq!(v.selected_count(), 2);
    let mut order = Vec::new();
    sort::sort(v.listing(), &v.snap.keys, ViewSpec::default(), &mut order);
    v.merge_order(order, ViewSpec::default(), 3);
    assert_eq!((v.selected_count(), v.selected().collect::<Vec<_>>()), (1, vec![0]));
}

#[test]
fn batched_diffs_match_a_full_sort() {
    let names: Vec<String> = (0..300).map(|i| format!("f{i:03}")).collect();
    let mut v = DirView::new(snap(&names.iter().map(String::as_str).collect::<Vec<_>>()));
    let by_size = ViewSpec { sort: SortSpec { field: SortField::Size, descending: true, ..Default::default() }, show_hidden: false, ..Default::default() };
    let mut order = Vec::new();
    sort::sort(v.listing(), &v.snap.keys, by_size, &mut order);
    v.merge_order(order, by_size, names.len());
    let mut changes: Vec<DirChange> = (0..300).step_by(3).map(|i| change(ChangeKind::Removed, &names[i], 0)).collect();
    changes.extend((1..300).step_by(5).map(|i| change(ChangeKind::Modified, &names[i], 1000 - i as u64)));
    changes.extend((0..60).map(|i| change(ChangeKind::Added, &format!("n{i}"), i * 7 % 13)));
    changes.push(change(ChangeKind::Added, "f000", 500));
    changes.push(DirChange { label: crate::listing::Label::Keep, kind: ChangeKind::Modified, name: "f002".into(), meta: Some(Meta { attrs: attr::HIDDEN, ..Default::default() }) });
    v.apply_all(&changes);
    let mut expected = Vec::new();
    sort::sort(v.listing(), &v.snap.keys, by_size, &mut expected);
    assert_eq!(v.rows(), expected.as_slice());
    assert_eq!(v.listing().len(), 381, "modifying a removed name re-adds it");
}

#[test]
fn extreme_file_sizes_do_not_wrap_listing_or_selection_totals() {
    let mut v = DirView::new(snap(&["a", "bbb"]));
    v.apply(&change(ChangeKind::Modified, "a", u64::MAX));
    v.select_all();
    assert_eq!((v.listing().total, v.selected_size(), v.live_size()), (u64::MAX, u64::MAX, u64::MAX));
    v.apply(&change(ChangeKind::Removed, "a", 0));
    assert_eq!((v.listing().total, v.selected_size(), v.live_size()), (3, 3, 3));
}

#[test]
fn metadata_batches_refresh_totals_and_filter_membership_before_the_next_rename() {
    let mut v = DirView::new(snap(&["a", "b", "c"]));
    v.set_filter("size:>5");
    assert!(v.rows().is_empty());
    v.apply_all([change(ChangeKind::Modified, "a", 9), change(ChangeKind::Modified, "b", 7)]);
    assert_eq!(rows(&v), ["a", "b"]);
    v.select_all();
    assert_eq!(v.selected_size(), 16);
    v.apply_all([change(ChangeKind::Modified, "a", 1), change(ChangeKind::Modified, "b", 10)]);
    assert_eq!(v.selected_size(), 10);
    assert_eq!(v.live_size(), 12);
    v.apply_all([change(ChangeKind::Removed, "b", 0), change(ChangeKind::Added, "d", 12)]);
    assert_eq!(rows(&v), ["d"]);
}

#[test]
fn single_changes_match_a_full_sort_with_groups_hidden_entries_and_shared_snapshots() {
    let original = snap(&["файл 2", "файл 11", "beta", "alpha", "gamma", "delta"]);
    for field in [SortField::Name, SortField::Size, SortField::Modified, SortField::Type] {
        for group in [GroupField::None, GroupField::Name, GroupField::Size, GroupField::FolderUsage] {
            let mut v = DirView::new(original.clone());
            let spec = ViewSpec { sort: SortSpec { field, descending: true, ..Default::default() }, group: sort::GroupSpec { field: group, ..Default::default() }, ..Default::default() };
            let mut order = Vec::new();
            sort::sort(v.listing(), &v.snap.keys, spec, &mut order);
            v.merge_order(order, spec, original.order.len());
            v.set_filter("a");
            v.select_all();
            let held = v.snap().clone();
            for (kind, name, size, attrs, label) in [
                (ChangeKind::Modified, "beta", 50, 0, Label::Keep),
                (ChangeKind::Modified, "gamma", 1, attr::HIDDEN, Label::Keep),
                (ChangeKind::Modified, "файл 2", 7, 0, Label::Set("a label".into())),
                (ChangeKind::Modified, "gamma", 7, attr::DIR, Label::Keep),
                (ChangeKind::Added, "a3", 9, 0, Label::Keep),
                (ChangeKind::Removed, "alpha", 0, 0, Label::Keep),
                (ChangeKind::Modified, "файл 2", 3, 0, Label::Clear),
            ] {
                v.apply(&DirChange { kind, name: name.into(), label, meta: Some(Meta { attrs, size, modified: size as i64, ..Default::default() }) });
                let mut expected = Vec::new();
                sort::sort(v.listing(), &v.snap.keys, spec, &mut expected);
                assert_eq!(v.snap.order, expected, "{field:?} {group:?} {name}");
                expected.retain(|&i| v.listing().label(i).contains(&b'a') || v.listing().name(i).contains(&b'a'));
                assert_eq!(v.rows(), expected);
                assert_eq!(v.selected().count(), v.selected_count());
            }
            assert_eq!(held.listing.len(), 6);
            assert_eq!(held.listing.entries[2].size, 4);
        }
    }
}

#[test]
fn sparse_selection_keeps_index_order_across_empty_words() {
    let mut v = DirView::new(snap(&["x"; 259]));
    for i in [258, 0, 64, 63, 191] {
        v.set_selected(i, true);
    }
    assert_eq!(v.selected().collect::<Vec<_>>(), [0, 63, 64, 191, 258]);
    v.invert_selection();
    assert_eq!(v.selected().count(), 254);
    v.clear_selection();
    assert_eq!(v.selected().next(), None);
}

#[test]
fn selection_ops() {
    let mut v = DirView::new(snap(&["a", "b", "c", "d"]));
    v.select_rows(3, 1);
    assert_eq!(v.selected().collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(v.selected_size(), 3);
    v.select_all();
    assert_eq!(v.selected_count(), 4);
    v.set_selected(0, false);
    v.set_selected(200, false);
    assert_eq!(v.selected_count(), 3);
}

#[test]
fn status_totals_follow_selection_filter_and_changes() {
    let mut v = DirView::new(snap(&["a", "bb", "ccc"]));
    assert_eq!((v.dir_count(), v.selected_size(), v.live_size()), (0, 0, 6));
    v.set_selected(1, true);
    assert_eq!(v.selected_size(), 2);
    v.set_selected(2, true);
    assert_eq!(v.selected_size(), 5);
    v.set_filter("cc");
    assert_eq!(v.selected_size(), 3);
    v.set_filter("");
    v.set_selected(0, true);
    assert_eq!(v.selected_size(), 4);
    v.apply(&change(ChangeKind::Removed, "ccc", 0));
    assert_eq!((v.selected_size(), v.live_size()), (1, 3));
    v.apply(&change(ChangeKind::Added, "d", 10));
    assert_eq!(v.live_size(), 13);
    v.clear_selection();
    assert_eq!(v.selected_size(), 0);
}

fn labeled(v: &DirView) -> Vec<String> {
    v.rows().iter().map(|&i| String::from_utf8_lossy(v.listing().label(i)).into_owned()).collect()
}

#[test]
fn live_changes_set_replace_and_remove_launcher_labels_and_resort_by_them() {
    use crate::listing::Label;
    let mut v = DirView::new(snap(&["b.desktop", "m.desktop", "y.txt"]));
    let launcher = |kind, name: &str, label| DirChange { label, kind, name: name.into(), meta: Some(Meta { size: 1, ..Default::default() }) };
    v.apply(&launcher(ChangeKind::Added, "web.desktop", Label::Set("Alpha".into())));
    assert_eq!(labeled(&v), ["Alpha", "b.desktop", "m.desktop", "y.txt"]);
    let first = v.rows()[0];
    assert_eq!(v.listing().name(first), b"web.desktop");
    v.apply(&launcher(ChangeKind::Modified, "m.desktop", Label::Set("Aardvark".into())));
    assert_eq!(labeled(&v), ["Aardvark", "Alpha", "b.desktop", "y.txt"]);
    v.apply(&launcher(ChangeKind::Modified, "m.desktop", Label::Set("Zulu".into())));
    assert_eq!(labeled(&v), ["Alpha", "b.desktop", "y.txt", "Zulu"]);
    v.apply(&launcher(ChangeKind::Modified, "web.desktop", Label::Clear));
    assert_eq!(labeled(&v), ["b.desktop", "web.desktop", "y.txt", "Zulu"]);
    let web = v.find(b"web.desktop").unwrap();
    assert!(v.listing().labeled(web).is_none(), "a launcher that lost trust shows its file name");
    v.apply(&launcher(ChangeKind::Modified, "m.desktop", Label::Keep));
    assert_eq!(labeled(&v), ["b.desktop", "web.desktop", "y.txt", "Zulu"], "changes without label news keep the label");
}

#[test]
fn a_companion_stays_hidden_across_filters_and_reappears_when_its_owner_is_removed() {
    let mut snapshot = snap(&["photo.jpg", "photo.jpg.xmp", "unrelated.xmp"]);
    Arc::make_mut(&mut snapshot).view.hide_companions = true;
    let mut view = DirView::new(snapshot);
    assert_eq!(rows(&view), ["photo.jpg", "unrelated.xmp"]);
    view.hidden_companions.as_mut().unwrap().reserve(100);
    let cached_capacity = view.hidden_companions.as_ref().unwrap().capacity();
    view.set_filter("xmp");
    assert_eq!(rows(&view), ["unrelated.xmp"]);
    assert_eq!(view.hidden_companions.as_ref().unwrap().capacity(), cached_capacity);
    view.apply(&change(ChangeKind::Removed, "photo.jpg", 0));
    assert_eq!(rows(&view), ["photo.jpg.xmp", "unrelated.xmp"]);
    view.apply(&change(ChangeKind::Added, "photo.jpg", 3));
    assert_eq!(rows(&view), ["unrelated.xmp"]);
}

#[test]
fn folder_sizes_applied_in_one_batch_match_one_by_one() {
    let names: Vec<String> = (0..200).map(|i| format!("d{i:03}")).collect();
    let by_size = ViewSpec { sort: SortSpec { field: SortField::Size, descending: true, ..Default::default() }, show_hidden: false, ..Default::default() };
    let sized = |names: &[String]| {
        let mut v = DirView::new(snap(&names.iter().map(String::as_str).collect::<Vec<_>>()));
        let mut order = Vec::new();
        sort::sort(v.listing(), &v.snap.keys, by_size, &mut order);
        v.merge_order(order, by_size, names.len());
        v
    };
    let stats: Vec<(u32, DirStats)> = (0..200u32).step_by(3).map(|i| (i, DirStats { size: (i as u64 * 7919) % 1000, folders: 1, files: 2, partial: false })).collect();
    let (mut one, mut batch) = (sized(&names), sized(&names));
    for &(i, s) in &stats {
        one.set_dir_stats(i, s);
    }
    batch.set_dir_stats_many(&stats);
    assert_eq!(rows(&batch), rows(&one));
    assert_eq!(batch.listing().entries[3].size, one.listing().entries[3].size);
    let mut expected = Vec::new();
    sort::sort(batch.listing(), &batch.snap.keys, by_size, &mut expected);
    assert_eq!(batch.rows(), expected.as_slice());
}

fn nested_snapshot(children: usize, group: GroupField) -> Arc<DirSnapshot> {
    let mut s = snap(&[]);
    let data = Arc::make_mut(&mut s);
    data.listing.push(b"root", Meta { attrs: attr::DIR, ..Default::default() });
    for i in 0..children {
        data.listing.push_nested(format!("item{i}").as_bytes(), Meta::default(), 0, b"root");
    }
    data.view.tree = true;
    data.view.group.field = group;
    for i in 0..data.listing.len() as u32 {
        data.keys.push(data.listing.name(i));
        data.order.push(i);
    }
    s
}

#[test]
fn small_nested_replacement_releases_spare_tree_storage_but_collapse_keeps_it() {
    let mut v = DirView::new(nested_snapshot(4096, GroupField::Size));
    let open = || Some(FxHashSet::from_iter([b"root".to_vec()]));
    let capacity = |v: &DirView| {
        let tree = v.tree.as_ref().unwrap();
        (tree.links.capacity(), tree.roots.capacity())
    };
    v.set_shape(open(), FxHashSet::default());
    let large = capacity(&v);
    assert!(large.0 >= 4097 && large.1 >= 4097);
    v.set_shape(Some(FxHashSet::default()), FxHashSet::default());
    assert_eq!(capacity(&v), large);
    v.set_shape(open(), FxHashSet::default());
    v.replace(nested_snapshot(1, GroupField::Size));
    assert_eq!(v.rows(), [0, 1]);
    let small = capacity(&v);
    assert!(small.0 < 4096 && small.1 < 4096, "{small:?}");
}

#[test]
fn ungrouped_tree_does_not_store_a_second_row_array_for_group_roots() {
    let mut v = DirView::new(nested_snapshot(4096, GroupField::None));
    v.set_shape(Some(FxHashSet::from_iter([b"root".to_vec()])), FxHashSet::default());
    assert_eq!(v.rows().len(), 4097);
    assert_eq!(v.tree.as_ref().unwrap().roots.capacity(), 0);
    v.replace(nested_snapshot(4096, GroupField::Size));
    assert_eq!(v.tree.as_ref().unwrap().roots.len(), 4097);
    v.replace(nested_snapshot(4096, GroupField::None));
    assert_eq!(v.tree.as_ref().unwrap().roots.capacity(), 0);
}

#[test]
fn flat_snapshot_releases_tree_links_and_roots_even_before_a_mode_change() {
    let mut v = DirView::new(nested_snapshot(4096, GroupField::Size));
    v.set_shape(Some(FxHashSet::from_iter([b"root".to_vec()])), FxHashSet::default());
    let tree = v.tree.as_ref().unwrap();
    assert_eq!((tree.links.len(), tree.roots.len()), (4097, 4097));
    v.replace(snap(&["new"]));
    let tree = v.tree.as_ref().unwrap();
    assert_eq!((tree.links.capacity(), tree.roots.capacity()), (0, 0));
    assert!(tree.open.contains(b"root".as_slice()));
}

#[test]
fn tree_size_refresh_prunes_selection_by_branch_group_even_with_a_filtered_root() {
    let mut s = snap(&[]);
    let data = Arc::make_mut(&mut s);
    let known = Meta { attrs: attr::DIR | attr::SIZE_KNOWN, size: 1024, ..Default::default() };
    data.listing.push(b"root", known);
    data.listing.push_nested(b"child", known, 0, b"root");
    data.listing.push(b"other", Meta { attrs: attr::DIR, ..Default::default() });
    for i in 0..3 {
        data.keys.push(data.listing.name(i));
    }
    data.view.tree = true;
    data.view.group.field = GroupField::Size;
    sort::sort(&data.listing, &data.keys, data.view, &mut data.order);
    let mut v = DirView::new(s);
    v.set_shape(Some(FxHashSet::from_iter([b"root".to_vec()])), FxHashSet::default());
    v.set_filter("child;other");
    let unknown = v.groups().iter().position(|g| g.first == 2).unwrap();
    v.toggle_group(unknown);
    v.set_selected(1, true);
    v.focus = Some(1);
    v.anchor = Some(1);
    let check_child = |v: &DirView| {
        assert_eq!(v.rows(), [1]);
        assert_eq!(v.selected_count(), 1);
        assert_eq!(v.selected().collect::<Vec<_>>(), [1]);
        assert_eq!((v.focus, v.anchor), (Some(1), Some(1)));
    };
    check_child(&v);
    v.invalidate_dir_stats(1);
    check_child(&v);
    v.set_dir_stats(1, DirStats { size: 1024, ..Default::default() });
    check_child(&v);
    v.toggle_group(unknown);
    v.invalidate_dir_stats(1);
    let branch = v.groups().iter().position(|g| g.first == 1).unwrap();
    v.toggle_group(branch);
    assert_eq!(v.rows(), [2]);
    assert!(!v.is_visible(1));
    assert_eq!(v.selected_count(), 0);
    assert_eq!((v.focus, v.anchor), (None, None));
}

#[test]
fn clearing_folder_statistics_preserves_sort_and_group_order() {
    for field in [SortField::Name, SortField::Size, SortField::Files, SortField::Folders, SortField::Items, SortField::Volume, SortField::FolderUsage] {
        for group in [GroupField::None, GroupField::Size, GroupField::Items, GroupField::Volume, GroupField::FolderUsage] {
            let mut s = snap(&["a", "b", "c"]);
            let data = Arc::make_mut(&mut s);
            for i in 0..3 {
                data.listing.set_meta(i, Meta { attrs: attr::DIR, ..Default::default() });
            }
            data.view.sort.field = field;
            data.view.group.field = group;
            let mut v = DirView::new(s);
            let sizes = |n: u32| DirStats { size: 2_000_000 * n as u64, files: 100 * n, folders: n, partial: false };
            v.set_dir_stats_many(&[(0, sizes(3)), (1, sizes(1)), (2, sizes(2))]);
            v.invalidate_dir_stats(0);
            let mut expected = Vec::new();
            sort::sort(v.listing(), &v.snap.keys, v.snap.view, &mut expected);
            assert_eq!(v.snap.order, expected, "{field:?} {group:?}");
            assert_eq!(v.groups(), DirView::new(v.snap.clone()).groups());
            assert!(v.listing().stats(0).is_none());
        }
    }
}

#[test]
fn size_updates_keep_filtered_selection_and_refresh_totals() {
    let mut s = snap(&["dir-a", "dir-b", "dir-c"]);
    for i in 0..3 {
        Arc::make_mut(&mut s).listing.set_meta(i, Meta { attrs: attr::DIR, ..Default::default() });
    }
    let mut v = DirView::new(s);
    v.set_filter("a;b");
    v.select_all();
    let held = v.snap.clone();
    assert_eq!((v.selected_size(), v.live_size()), (0, 0));
    let stats = DirStats { size: 12, ..Default::default() };
    v.set_dir_stats_many(&[(0, stats), (1, stats), (2, stats), (33, stats)]);
    assert_eq!((v.selected_size(), v.live_size()), (24, 36));
    v.invalidate_dir_stats(0);
    assert_eq!((v.selected_size(), v.live_size()), (12, 24));
    assert_eq!(v.selected().collect::<Vec<_>>(), [0, 1]);
    assert_eq!(held.listing.total, 0);
    assert_eq!(v.listing().total, 24);
}

#[test]
fn stable_metadata_updates_preserve_selection_and_refresh_size_and_filter_state() {
    let mut v = DirView::new(snap(&["file1", "file2", "other"]));
    v.set_filter("file size:>1");
    v.select_all();
    let held = v.snap.clone();
    v.focus = Some(0);
    v.anchor = Some(1);
    let revision = v.selection_rev();
    assert_eq!((v.selected_size(), v.live_size()), (10, 15));
    v.apply(&change(ChangeKind::Modified, "file1", 42));
    assert_eq!((v.selected_size(), v.live_size()), (47, 52));
    assert_eq!(v.selection_rev(), revision);
    assert_eq!((v.focus, v.anchor), (Some(0), Some(1)));
    assert_eq!(held.listing.entries[0].size, 5);
    v.apply_all([change(ChangeKind::Modified, "file1", 0), change(ChangeKind::Modified, "file2", 7)]);
    assert_eq!(rows(&v), ["file2"]);
    assert_eq!((v.selected_count(), v.focus, v.anchor), (1, None, Some(1)));
    assert_eq!((v.selected_size(), v.live_size()), (7, 12));
}

#[test]
fn grafted_branches_keep_the_tags_of_their_entries() {
    let mut view = DirView::new(snap(&["alpha"]));
    let mut child = Listing::default();
    let i = child.push(b"tagged.txt", Meta::default());
    child.set_tags(i, 0b10);
    child.push(b"plain.txt", Meta::default());
    assert_eq!(view.graft(b"alpha", &child), 2);
    let l = view.listing();
    assert_eq!([1, 2].map(|i| (l.name(i), l.entries[i as usize].tags)), [(&b"tagged.txt"[..], 0b10), (&b"plain.txt"[..], 0)]);
}
