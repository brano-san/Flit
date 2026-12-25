use super::*;
use flit_core::provider::Resolve;
use flit_core::{FsError, Meta};
use std::collections::HashMap;

#[derive(Default)]
struct Files {
    items: HashMap<FsPath, Meta>,
}

impl Fs for Files {
    fn read_dir(&self, dir: &FsPath, listing: &mut ListingBuilder<'_>) -> Result<(), FsError> {
        for (path, &meta) in &self.items {
            if path.parent().as_ref() == Some(dir) {
                listing.push(path.file_name(), meta);
            }
        }
        listing.batch_done();
        Ok(())
    }

    fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
        None
    }

    fn operation_meta(&self, path: &FsPath) -> Option<Meta> {
        self.items.get(path).copied()
    }
}

fn path(s: &str) -> FsPath {
    FsPath::parse(s).unwrap()
}

#[test]
fn one_review_lists_every_existing_name_and_answers_late_conflicts_separately() {
    let folder = Meta { created: 1, attrs: attr::DIR, ..Meta::default() };
    let source = Meta { size: 17, ..Meta::default() };
    let existing = Meta { size: 25, ..Meta::default() };
    let fs = Files { items: [(path("/src/tree"), folder), (path("/out/tree"), folder), (path("/src/tree/a"), source), (path("/out/tree/a"), existing), (path("/src/b"), source), (path("/out/b"), existing), (path("/src/new"), source)].into_iter().collect() };
    let op = FileOp::Copy { items: vec![path("/src/tree"), path("/src/new"), path("/src/b")], dest: path("/out") };
    let ctl = OpCtl::default();
    let found = collect(&fs, &op, &ctl);
    assert_eq!(found.iter().map(|c| &c.target).collect::<Vec<_>>(), [&path("/out/tree"), &path("/out/tree/a"), &path("/out/b")]);
    assert!(ctl.preflight(found.clone(), |batch| {
        assert_eq!(batch, found);
        ctl.answer_conflicts(vec![Resolve::Replace, Resolve::Skip, Resolve::KeepBoth]);
    }));
    assert_eq!(ctl.resolve(&found[1], || panic!("an approved conflict prompted again")), Some(Resolve::Skip));
    let touched_folder = Conflict { to: Meta { modified: 123, ..folder }, ..found[0].clone() };
    assert_eq!(ctl.resolve(&touched_folder, || panic!("changing a directory's contents changed its merge decision")), Some(Resolve::Replace));
    let replaced_folder = Conflict { to: Meta { created: 456, ..folder }, ..found[0].clone() };
    assert_eq!(ctl.resolve(&replaced_folder, || ctl.answer(Resolve::Skip, false)), Some(Resolve::Skip));

    let changed = Conflict { to: Meta { size: 99, ..existing }, ..found[2].clone() };
    assert_eq!(ctl.resolve(&changed, || ctl.answer(Resolve::Skip, false)), Some(Resolve::Skip));
    let late = Conflict { source: path("/src/new"), target: path("/out/new"), from: source, to: existing };
    assert_eq!(ctl.resolve(&late, || ctl.answer(Resolve::KeepBoth, false)), Some(Resolve::KeepBoth));
}

#[test]
fn duplicating_a_file_or_using_a_previous_policy_does_not_open_review() {
    let item = path("/source/a");
    let fs = Files { items: [(item.clone(), Meta::default()), (path("/other/a"), Meta::default())].into_iter().collect() };
    let op = |dest| FileOp::Copy { items: vec![item.clone()], dest: path(dest) };
    assert!(collect(&fs, &op("/source"), &OpCtl::default()).is_empty());
    assert!(collect(&fs, &op("/other"), &OpCtl::new(Some(Resolve::Replace))).is_empty());
}

#[test]
fn a_case_change_of_a_non_ascii_name_is_not_a_conflict_with_itself() {
    let folder = Meta { attrs: attr::DIR, ..Meta::default() };
    let names = [(r"C:\d\фото.jpg", Meta::default()), (r"C:\d\Фото.jpg", Meta::default()), (r"C:\d\папка", folder), (r"C:\d\Папка", folder), (r"C:\d\папка\a", Meta::default()), (r"C:\d\Папка\a", Meta::default())];
    let fs = Files { items: names.into_iter().map(|(name, meta)| (path(name), meta)).collect() };
    let op = FileOp::MoveTo(vec![(path(r"C:\d\фото.jpg"), path(r"C:\d\Фото.jpg")), (path(r"C:\d\папка"), path(r"C:\d\Папка"))]);
    assert_eq!(collect(&fs, &op, &OpCtl::default()), []);
}

#[derive(Default)]
struct Probes(std::sync::Mutex<Vec<FsPath>>);

impl Fs for Probes {
    fn read_dir(&self, _: &FsPath, _: &mut ListingBuilder<'_>) -> Result<(), FsError> {
        unreachable!()
    }

    fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
        None
    }

    fn operation_meta(&self, path: &FsPath) -> Option<Meta> {
        self.0.lock().unwrap().push(path.clone());
        (path.file_name() != b"missing" && !path.as_bytes().starts_with(b"/empty/")).then(Meta::default)
    }
}

#[test]
fn copy_review_probes_each_target_once_and_only_checks_sources_of_conflicts() {
    let source = path("/src");
    for (folder, count) in [("/empty", 0), ("/out", 4096)] {
        let items = (0..4096).map(|i| source.join(format!("report-{i}.txt").as_bytes())).collect();
        let op = FileOp::Copy { items, dest: path(folder) };
        let fs = Probes::default();
        assert_eq!(collect(&fs, &op, &OpCtl::default()).len(), count);
        let probes = fs.0.into_inner().unwrap();
        assert_eq!(probes.len(), 4096 + count);
        assert_eq!(probes.iter().filter(|p| p.is_inside(&source)).count(), count);
        assert_eq!(probes.iter().collect::<std::collections::HashSet<_>>().len(), probes.len());
    }
}

#[test]
fn sparse_copy_review_does_not_reserve_the_whole_batch_after_a_dense_prefix() {
    let source = path("/src");
    let dest = path("/out");
    let items = (0..4096).map(|i| source.join(i.to_string().as_bytes())).collect::<Vec<_>>();
    for (count, stride) in [(65, 1), (129, 1), (513, 1), (257, 8)] {
        let mut fs = Files::default();
        let matches = || items.iter().step_by(stride).take(count);
        for item in matches() {
            fs.items.insert(item.clone(), Meta::default());
            fs.items.insert(dest.join(item.file_name()), Meta::default());
        }
        let op = FileOp::Copy { items: items.clone(), dest: dest.clone() };
        let rows = collect(&fs, &op, &OpCtl::default());
        assert_eq!(rows.len(), count);
        assert!(rows.capacity() <= count * 2, "{count} conflicts kept capacity for {} rows", rows.capacity());
        assert!(rows.iter().map(|row| &row.source).eq(matches()));
    }
}

#[test]
fn move_pairs_keep_their_destinations_and_probe_only_unrelated_paths() {
    let pairs = vec![(path("/a"), path("/a")), (path("/a"), path("/a/into")), (path("/a"), path("/missing")), (path("/b"), path("/new-b")), (path("/a"), path("/new-a"))];
    let fs = Probes::default();
    let rows = collect(&fs, &FileOp::MoveTo(pairs.clone()), &OpCtl::default());
    assert_eq!(*fs.0.lock().unwrap(), [path("/missing"), path("/new-b"), path("/b"), path("/new-a"), path("/a")]);
    assert_eq!(rows.into_iter().map(|r| (r.source, r.target)).collect::<Vec<_>>(), pairs[3..]);
}

#[test]
fn a_review_above_the_row_limit_uses_individual_questions_with_apply_to_all() {
    let names: Vec<_> = (0..=5000).map(|n| format!("file-{n}")).collect();
    let source = path("/source");
    let target = path("/target");
    let items: Vec<_> = names.iter().map(|n| source.join(n.as_bytes())).collect();
    let fs = Files { items: names.iter().flat_map(|n| [(source.join(n.as_bytes()), Meta::default()), (target.join(n.as_bytes()), Meta::default())]).collect() };
    let op = |count| FileOp::Copy { items: items[..count].to_vec(), dest: target.clone() };
    let ctl = OpCtl::default();
    let within_limit = collect(&fs, &op(5000), &ctl);
    assert_eq!(within_limit.len(), 5000);
    assert!(collect(&fs, &op(5001), &ctl).is_empty());
    assert_eq!(ctl.resolve(&within_limit[0], || ctl.answer(Resolve::Skip, true)), Some(Resolve::Skip));
    assert_eq!(ctl.resolve(&within_limit[1], || panic!("apply to all must cover later conflicts")), Some(Resolve::Skip));
}

#[test]
fn properties_and_conflict_collection_use_foreground_lists() {
    struct Priorities {
        files: Files,
        background: std::sync::atomic::AtomicUsize,
    }
    impl Fs for Priorities {
        fn read_dir(&self, dir: &FsPath, out: &mut ListingBuilder<'_>) -> Result<(), FsError> {
            self.files.read_dir(dir, out)
        }
        fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
            Some(true)
        }
        fn operation_meta(&self, path: &FsPath) -> Option<Meta> {
            self.files.operation_meta(path)
        }
        fn read_background_dir(&self, dir: &FsPath, out: &mut ListingBuilder<'_>) -> Result<(), FsError> {
            self.background.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.read_dir(dir, out)
        }
    }

    let dir = Meta { attrs: attr::DIR, ..Meta::default() };
    let file = Meta { size: 123, ..Meta::default() };
    let fs = Priorities { files: Files { items: [(path("/source/tree"), dir), (path("/target/tree"), dir), (path("/source/tree/file"), file), (path("/target/tree/file"), file)].into_iter().collect() }, background: Default::default() };
    let op = FileOp::Copy { items: vec![path("/source/tree")], dest: path("/target") };
    assert_eq!(collect(&fs, &op, &OpCtl::default()).len(), 2);
    let totals = fs.measure(&[(path("/source/tree"), None)], &|| true, &mut |_| {});
    assert_eq!((totals.files, totals.size), (1, 123));
    assert_eq!(fs.background.load(std::sync::atomic::Ordering::Relaxed), 0);
    fs.dir_sizes(&path("/source"), &[(0, b"tree".to_vec())], &|| true, &|_, stats| assert_eq!(stats.size, 123));
    assert_eq!(fs.background.load(std::sync::atomic::Ordering::Relaxed), 1);
}

#[test]
fn a_target_freed_by_an_earlier_pair_is_not_a_conflict_until_it_is_filled_again() {
    let fs = Files { items: ["/d/1", "/d/2", "/d/3", "/d/x"].iter().map(|p| (path(p), Meta::default())).collect() };
    let pair = |from: &str, to: &str| (path(from), path(to));
    let chained = vec![pair("/d/3", "/d/4"), pair("/d/2", "/d/3"), pair("/d/1", "/d/2")];
    assert!(collect(&fs, &FileOp::MoveTo(chained), &OpCtl::default()).is_empty());
    let refilled = vec![pair("/d/3", "/d/4"), pair("/d/2", "/d/3"), pair("/d/x", "/d/3")];
    let found = collect(&fs, &FileOp::MoveTo(refilled), &OpCtl::default());
    assert_eq!(found.iter().map(|c| &c.source).collect::<Vec<_>>(), [&path("/d/x")]);
    let blocked = vec![pair("/d/1", "/d/2"), pair("/d/2", "/d/3")];
    assert_eq!(collect(&fs, &FileOp::MoveTo(blocked), &OpCtl::default()).len(), 2);
}
