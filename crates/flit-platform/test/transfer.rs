use super::*;

fn path(name: &str) -> FsPath {
    FsPath::parse(name).unwrap()
}

#[test]
fn a_partial_subtree_preserves_completed_pairs_and_prevents_source_removal() {
    for mode in [Mode::Move, Mode::Across] {
        let mut children = Children::default();
        let pairs = vec![(path("/src/a/file"), path("/dst/a/file")), (path("/src/b"), path("/dst/b"))];
        children.add(path("/src/a"), Outcome::Part(vec![pairs[0].clone()]));
        children.add(path("/src/b"), Outcome::Whole(path("/dst/b")));
        let result = children.placed(mode, path("/dst"), || panic!("partial source"));
        assert!(matches!(result, Outcome::Part(v) if v == pairs));
        let mut skipped = Children::default();
        skipped.add(path("/src/c"), Outcome::Nothing);
        assert!(matches!(skipped.merged(mode, || panic!("skipped child")), Outcome::Part(v) if v.is_empty()));
    }
}

#[test]
fn only_a_new_destination_can_represent_the_whole_directory() {
    let dst = path("/dst");
    assert!(matches!(Children::default().placed(Mode::Copy, dst.clone(), || panic!("copy")), Outcome::Whole(_)));
    assert!(matches!(Children::default().placed(Mode::Across, dst.clone(), || false), Outcome::Part(_)));
    assert!(matches!(Children::default().placed(Mode::Move, dst, || true), Outcome::Whole(_)));
    let mut removed = false;
    assert!(matches!(Children::default().merged(Mode::Across, || removed = true), Outcome::Part(_)));
    assert!(removed);
}
