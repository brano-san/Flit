use super::*;

#[test]
fn out_of_range_unix_timestamps_are_reported_as_unknown() {
    assert_eq!(index::unix_ticks(1), 116_444_736_010_000_000);
    assert_eq!(index::unix_ticks(i64::MAX), 0);
    assert_eq!(index::unix_ticks(i64::MAX / 10_000_000), 0);
}

#[test]
fn extraction_rejects_an_unrepresentable_total_before_accessing_the_destination() {
    let path = FsPath::parse("/data.zip").unwrap();
    let items = [u64::MAX, 1].into_iter().enumerate().map(|(ordinal, size)| Item { path: ordinal.to_string(), key: ordinal.to_string(), size, modified: 0, dir: false, mode: None, ordinal }).collect();
    let index = Index { format: Format::Zip, by_parent: Default::default(), items, rejected: Vec::new(), declared: true, entries: 2, packed: 100, unpacked: u64::MAX, sevenz: None, links: Vec::new(), link_ordinals: Vec::new(), shadowed: false, legacy: None };
    let plan = Plan { archive: &path, index: &index, steps: vec![(0, "0".into()), (1, "1".into())], target: path.clone(), modes: crate::security::RESTORED };
    let env = Env { utc_offset: 0, free_space: &|_| panic!("unexpected disk access") };
    assert!(check(&plan, &env).is_err());
}

#[test]
fn selection_preserves_overlapping_requests_and_the_first_error() {
    let archive = FsPath::parse("/folder.zip/data.zip").unwrap();
    let members = ["Top/sub/A", "Top/sub/a", "Top/sub2/b"].into_iter().enumerate().map(|(ordinal, path)| Item { path: path.into(), key: fold(path), dir: false, size: 1, modified: 0, mode: None, ordinal }).collect::<Vec<_>>();
    let top = archive.join(b"top");
    let sub = top.join(b"SUB");
    let items = [sub.clone(), top.clone(), sub.join(b"a"), sub.clone()];
    let job = Job::detached(Resolve::Replace);
    let selection = select(&archive, &items, &members, &job).unwrap();
    assert_eq!(selection.steps, [(0, "sub/A"), (0, "Top/sub/A"), (0, "A"), (0, "sub/A"), (1, "sub/a"), (1, "Top/sub/a"), (1, "a"), (1, "sub/a"), (2, "Top/sub2/b")].map(|(i, s)| (i, s.to_owned())));
    assert_eq!(selection.sources["SUB"], sub);
    let invalid = FsPath::parse("/another.zip/item").unwrap();
    for (items, code) in [([top.join(b"absent"), invalid.clone()], 2), ([invalid, top], -1)] {
        assert_eq!(select(&archive, &items, &members, &job).err().unwrap().code, code);
    }
    job.ctl().cancel();
    assert_eq!(select(&archive, &items, &members, &job).err().unwrap().message, CANCELLED);
}
