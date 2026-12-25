use super::*;

struct Operations {
    run: usize,
    restorable: bool,
    reported: usize,
}

impl FileOps for Operations {
    fn file_op(&mut self, op: &FileOp, _: &Job) -> OpOutcome {
        self.run += 1;
        let (FileOp::MoveTo(pairs) | FileOp::Restore(pairs)) = op else { unreachable!() };
        OpOutcome { items: pairs[..self.reported].to_vec(), ..Default::default() }
    }

    fn clipboard_files(&mut self) -> Result<(Vec<FsPath>, Option<u64>), PlatformError> {
        unreachable!()
    }

    fn clear_clipboard(&mut self, _cut: u64) {}

    fn can_restore(&self, _: &FsPath, _: &FsPath) -> bool {
        self.restorable
    }
}

fn path(text: &str) -> FsPath {
    FsPath::parse(text).unwrap()
}

fn entry(path: &FsPath, device: u64) -> io::Result<(Stamp, bool)> {
    let directory = match path.as_bytes() {
        b"/after" => true,
        b"/after/inner" | b"/second" | b"/bin/files/item" => false,
        _ => return Err(io::ErrorKind::NotFound.into()),
    };
    Ok((Stamp { device, file: path.as_bytes().len() as u64, size: 0, modified: 0, access: None }, directory))
}

fn one_volume() -> FileSystem {
    FileSystem { stamp: |path| entry(path, 1), children: |folder| Ok(vec![folder.join(b"inner")]), mounted: |_, same_device| Ok(!same_device) }
}

fn undo(operations: &mut Operations, step: FileOp, system: FileSystem) -> OpOutcome {
    let steps = vec![step];
    let checks = undo::check_paths(&steps).unwrap().into_iter().map(|(path, exists)| (path.clone(), exists.then(|| (one_volume().stamp)(&path).unwrap().0))).collect();
    let plan = Replay { steps, checks, recheck_tree: false, captured_ns: Some(1) };
    let job = Job::new(OpCtl::checked(plan.clone()), Box::new(|_| {}), Box::new(|_| {}));
    run(operations, &plan, Some(system), &job).0
}

#[test]
fn a_folder_with_another_volume_inside_is_not_moved_by_undo() {
    let mounted = FileSystem { stamp: |path| entry(path, if path.file_name() == b"inner" { 2 } else { 1 }), ..one_volume() };
    let subvolume = FileSystem { mounted: |_, _| Ok(false), ..mounted };
    for (system, runs) in [(one_volume(), 1), (mounted, 0), (subvolume, 1)] {
        let mut operations = Operations { run: 0, restorable: true, reported: 1 };
        let out = undo(&mut operations, FileOp::MoveTo(vec![(path("/after"), path("/before"))]), system);
        assert_eq!((operations.run, out.items.len()), (runs, runs));
        assert_eq!(out.error.is_none_or(|e| !e.message.contains("/after/inner")), runs == 1);
    }
}

#[test]
fn a_backup_that_cannot_be_restored_stops_undo_before_any_operation() {
    for restorable in [true, false] {
        let mut operations = Operations { run: 0, restorable, reported: 1 };
        let out = undo(&mut operations, FileOp::Restore(vec![(path("/bin/files/item"), path("/item"))]), one_volume());
        assert_eq!((operations.run, out.error.is_none()), (usize::from(restorable), restorable));
    }
}

#[test]
fn an_undo_that_reports_fewer_items_than_planned_is_a_failure() {
    let pairs = vec![(path("/after"), path("/before")), (path("/second"), path("/first"))];
    for reported in [2, 1] {
        let mut operations = Operations { run: 0, restorable: true, reported };
        let out = undo(&mut operations, FileOp::MoveTo(pairs.clone()), one_volume());
        assert_eq!(out.items.len(), reported);
        assert_eq!(out.error.map(|e| e.message), (reported == 1).then(|| S::ErrorsOpsUndoFailed.en().to_owned()));
    }
}
