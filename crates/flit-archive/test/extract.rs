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
    let items = [u64::MAX, 1].into_iter().enumerate().map(|(ordinal, size)| Item { path: ordinal.to_string(), key: ordinal.to_string(), size, modified: 0, dir: false, mode: None, ordinal, zip_name: String::new() }).collect();
    let index = Index { format: Format::Zip, items, rejected: Vec::new(), declared: true, entries: 2, packed: 100, unpacked: u64::MAX, sevenz: None, links: Vec::new(), legacy: None };
    let plan = Plan { archive: &path, index: &index, steps: vec![(0, "0".into()), (1, "1".into())], target: path.clone() };
    let env = Env { utc_offset: 0, free_space: &|_| panic!("unexpected disk access") };
    assert!(check(&plan, &env).is_err());
}
