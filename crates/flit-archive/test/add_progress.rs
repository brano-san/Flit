use super::*;

#[test]
fn oversized_archive_sizes_do_not_overflow_addition_progress() {
    let job = Job::detached(Resolve::Replace);
    let source = Source { path: PathBuf::new(), from: FsPath::parse("/new.txt").unwrap(), name: "new.txt".into(), dir: false, mode: 0o644, size: 1, modified: 0, required: false };
    add_progress(&job, &[source], u64::MAX, u64::MAX);
    let progress = job.progress();
    assert_eq!(progress.stage, Stage::Running);
    assert_eq!((progress.total_items, progress.total_bytes), (u64::MAX, u64::MAX));
}

#[test]
fn short_tar_source_stops_before_the_next_member() {
    let mut builder = tar::Builder::new(Vec::new());
    let mut attempted = Vec::new();
    let result = [("first", "short", 1024), ("second", "ok", 2)].into_iter().try_for_each(|(name, data, size)| {
        attempted.push(name);
        append_tar_file(&mut builder, &mut tar::Header::new_gnu(), name, data.as_bytes(), size)
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    assert_eq!(attempted, ["first"]);
}

#[test]
fn enumeration_errors_never_become_empty_or_partial_directories() {
    assert!(children(Err::<fs::ReadDir, _>(io::ErrorKind::PermissionDenied.into())).is_err());
    let first = fs::read_dir(".").unwrap().next().unwrap();
    assert!(children(Ok([first, Err(io::ErrorKind::PermissionDenied.into())].into_iter())).is_err());
}
