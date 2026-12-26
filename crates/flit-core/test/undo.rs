use super::*;
use crate::path::FsPath;
use crate::path_index::tests::Random;

fn p(s: &str) -> FsPath {
    FsPath::parse(s).unwrap()
}

fn report(op: FileOp, items: &[(&str, &str)]) -> OpReport {
    OpReport::new(op, items.iter().map(|&(a, b)| (p(a), p(b))).collect())
}

#[test]
fn replacing_a_destination_adds_its_restore_to_the_same_step() {
    let original = p("/target/a");
    let backup = p("/trash/files/a");
    for (op, first) in [(FileOp::Copy { items: vec![p("/source/a")], dest: p("/target") }, FileOp::Trash(vec![original.clone()])), (FileOp::Move { items: vec![p("/source/a")], dest: p("/target") }, FileOp::MoveTo(vec![(original.clone(), p("/source/a"))]))] {
        let mut made = report(op, &[("/source/a", "/target/a")]);
        made.undo.replaced.push((original.clone(), Some(backup.clone())));
        let Some(Step::Checked(replay)) = inverse(&made) else { panic!("replacement must be reversed as one step") };
        assert_eq!(replay.steps, [first, FileOp::Restore(vec![(backup.clone(), original.clone())])]);
        made.undo.replaced[0].1 = None;
        assert!(matches!(inverse(&made), Some(Step::Refuse(_))));
    }
}

#[test]
fn every_operation_has_its_inverse() {
    let copy = report(FileOp::Copy { items: vec![p(r"C:\a\x")], dest: p(r"C:\b") }, &[(r"C:\a\x", r"C:\b\x - Copy")]);
    assert_eq!(inverse(&copy), Some(Step::Run(FileOp::Trash(vec![p(r"C:\b\x - Copy")]))));
    let moved = report(FileOp::Move { items: vec![p(r"C:\a\x")], dest: p(r"C:\b") }, &[(r"C:\a\x", r"C:\b\x (2)")]);
    assert_eq!(inverse(&moved), Some(Step::Run(FileOp::MoveTo(vec![(p(r"C:\b\x (2)"), p(r"C:\a\x"))]))));
    let renamed = report(FileOp::Rename { item: p(r"C:\a\x.txt"), name: b"y.txt".to_vec() }, &[(r"C:\a\x.txt", r"C:\a\y.txt")]);
    assert_eq!(inverse(&renamed), Some(Step::Run(FileOp::Rename { item: p(r"C:\a\y.txt"), name: b"x.txt".to_vec() })));
    let folder = report(FileOp::NewFolder { dir: p(r"C:\a"), name: b"New folder".to_vec() }, &[(r"C:\a\New folder", r"C:\a\New folder")]);
    assert_eq!(inverse(&folder), Some(Step::Run(FileOp::Trash(vec![p(r"C:\a\New folder")]))));
    let trash = report(FileOp::Trash(vec![p(r"C:\a\x"), p(r"C:\a\y")]), &[(r"C:\a\x", r"C:\$Recycle.Bin\S\$R1"), (r"C:\a\y", r"C:\a\y")]);
    assert_eq!(inverse(&trash), Some(Step::Run(FileOp::Restore(vec![(p(r"C:\$Recycle.Bin\S\$R1"), p(r"C:\a\x"))]))));
    let restore = report(FileOp::Restore(vec![(p(r"C:\$Recycle.Bin\S\$R1"), p(r"C:\a\x"))]), &[(r"C:\$Recycle.Bin\S\$R1", r"C:\a\x")]);
    assert_eq!(inverse(&restore), Some(Step::Run(FileOp::Trash(vec![p(r"C:\a\x")]))));
    let link = report(FileOp::Link { items: vec![p(r"C:\a\x")], dest: p(r"C:\b") }, &[(r"C:\a\x", r"C:\b\x - Shortcut.lnk")]);
    assert_eq!(inverse(&link), Some(Step::Run(FileOp::Trash(vec![p(r"C:\b\x - Shortcut.lnk")]))));
    let symlink = report(FileOp::Link { items: vec![p("/a/x")], dest: p("/b") }, &[("/a/x", "/b/Link to x")]);
    assert_eq!(inverse(&symlink), Some(Step::Run(FileOp::Delete(vec![p("/b/Link to x")]))), "a symbolic link is deleted, not trashed");
    let file = report(FileOp::NewFile { dir: p(r"C:\a"), name: b"New.txt".to_vec(), template: crate::provider::Template::Empty }, &[(r"C:\a\New.txt", r"C:\a\New.txt")]);
    assert_eq!(inverse(&file), Some(Step::Run(FileOp::Trash(vec![p(r"C:\a\New.txt")]))));
    let stream = report(FileOp::NewStream { item: p(r"C:\a\x"), name: b"s".to_vec() }, &[(r"C:\a\x", r"C:\a\x")]);
    assert_eq!(inverse(&stream), None, "streams are not in the Recycle Bin, so creating one is not undone");
}

#[test]
fn nothing_done_means_nothing_to_undo_and_permanent_deletes_refuse() {
    assert_eq!(inverse(&report(FileOp::Copy { items: vec![p(r"C:\a\x")], dest: p(r"C:\b") }, &[])), None);
    let gone = report(FileOp::Trash(vec![p(r"\\srv\s\x")]), &[(r"\\srv\s\x", r"\\srv\s\x")]);
    assert_eq!(inverse(&gone), Some(Step::Refuse(crate::i18n::S::ErrorsOpsNotRecycled.en())));
}

#[test]
fn an_unverified_system_transfer_has_a_distinct_reason_from_an_unbacked_replacement() {
    use crate::i18n::S;
    let mut moved = report(FileOp::Move { items: vec![p("/a")], dest: p("/target") }, &[("/a", "/target/a")]);
    moved.undo.unverified = true;
    assert_eq!(inverse(&moved), Some(Step::Refuse(S::ErrorsOpsUndoSystem.en())));
    assert!(moved.undo.replaced.is_empty());
    moved.undo.replaced.push((p("/target/a"), None));
    assert_eq!(inverse(&moved), Some(Step::Refuse(S::ErrorsOpsUndoBackup.en())));
}

#[test]
fn journal_moves_steps_between_undo_and_redo() {
    let mut j = Journal::default();
    let local = ProviderId::Local;
    let copy = report(FileOp::Copy { items: vec![p(r"C:\a\x")], dest: p(r"C:\b") }, &[(r"C:\a\x", r"C:\b\x")]);
    j.record(Origin::Fresh, local.clone(), &copy);
    assert_eq!(j.depth(), (1, 0));
    assert_eq!(j.take(Origin::Undo), Some((local.clone(), Step::Run(FileOp::Trash(vec![p(r"C:\b\x")])))));
    let trashed = report(FileOp::Trash(vec![p(r"C:\b\x")]), &[(r"C:\b\x", r"C:\$Recycle.Bin\S\$R2")]);
    j.record(Origin::Undo, local.clone(), &trashed);
    assert_eq!(j.depth(), (0, 1));
    assert_eq!(j.take(Origin::Redo), Some((local.clone(), Step::Run(FileOp::Restore(vec![(p(r"C:\$Recycle.Bin\S\$R2"), p(r"C:\b\x"))])))));
    j.record(Origin::Redo, local.clone(), &report(FileOp::Restore(vec![]), &[(r"C:\$Recycle.Bin\S\$R2", r"C:\b\x")]));
    assert_eq!(j.depth(), (1, 0));
    j.record(Origin::Undo, local.clone(), &trashed);
    j.record(Origin::Fresh, local.clone(), &copy);
    assert_eq!(j.depth(), (2, 0), "a fresh operation clears redo");
    assert_eq!(j.take(Origin::Fresh), None);
    for _ in 0..DEPTH + 10 {
        j.record(Origin::Fresh, local.clone(), &copy);
    }
    assert_eq!(j.depth(), (DEPTH, 0));
}

#[test]
fn linux_trash_is_undone_by_a_restore_in_the_same_distro() {
    let mut j = Journal::default();
    let wsl = ProviderId::Wsl("Ubuntu".into());
    let trashed = report(FileOp::Trash(vec![p("/home/u/a:b")]), &[("/home/u/a:b", "/home/u/.local/share/Trash/files/a:b")]);
    j.record(Origin::Fresh, wsl.clone(), &trashed);
    assert_eq!(j.take(Origin::Undo), Some((wsl, Step::Run(FileOp::Restore(vec![(p("/home/u/.local/share/Trash/files/a:b"), p("/home/u/a:b"))])))));
}

#[test]
fn history_can_undo_an_older_independent_operation_and_keep_its_identity_for_redo() {
    let mut journal = Journal::default();
    let local = ProviderId::Local;
    let first = report(FileOp::Copy { items: vec![p("/source/a")], dest: p("/target") }, &[("/source/a", "/target/a")]);
    let second = report(FileOp::Copy { items: vec![p("/source/b")], dest: p("/target") }, &[("/source/b", "/target/b")]);
    journal.record(Origin::Fresh, local.clone(), &first);
    journal.record(Origin::Fresh, local.clone(), &second);
    let first_id = journal.entries(Origin::Undo)[0].id;
    let second_id = journal.entries(Origin::Undo)[1].id;
    assert!(journal.blockers(Origin::Undo, first_id).is_empty());
    assert_eq!(journal.begin(Origin::Undo, Some(first_id)), Some((local.clone(), Step::Run(FileOp::Trash(vec![p("/target/a")])))));
    journal.record(Origin::Undo, local.clone(), &report(FileOp::Trash(vec![p("/target/a")]), &[("/target/a", "/trash/files/a")]));
    assert_eq!(journal.entries(Origin::Undo)[0].id, second_id);
    assert_eq!(journal.entries(Origin::Redo)[0].id, first_id);
    let third = report(FileOp::Copy { items: vec![p("/source/c")], dest: p("/target") }, &[("/source/c", "/target/c")]);
    journal.record(Origin::Fresh, local, &third);
    assert!(journal.entries(Origin::Redo).is_empty());
}

#[test]
fn history_lists_transitive_dependencies_newest_first_and_failed_undo_remains_available() {
    let mut journal = Journal::default();
    let local = ProviderId::Local;
    for (a, b) in [("/a", "/b"), ("/b", "/c"), ("/other", "/independent"), ("/c", "/last")] {
        journal.record(Origin::Fresh, local.clone(), &report(FileOp::MoveTo(vec![(p(a), p(b))]), &[(a, b)]));
    }
    let ids: Vec<_> = journal.entries(Origin::Undo).iter().map(|entry| entry.id).collect();
    assert_eq!(journal.blockers(Origin::Undo, ids[0]), [ids[3], ids[1]]);
    assert!(journal.begin(Origin::Undo, Some(ids[3])).is_some());
    assert!(journal.running());
    journal.record(Origin::Undo, local, &OpReport::new(FileOp::MoveTo(Vec::new()), Vec::new()));
    assert!(!journal.running());
    assert_eq!(journal.entries(Origin::Undo).last().unwrap().id, ids[3]);
}

#[test]
fn only_duplicate_replaced_destinations_prevent_large_replays() {
    for root in [p("/target"), p(r"C:\target")] {
        let items: Vec<_> = (0..4096).map(|i| (p("/source"), root.join(format!("File{i}").as_bytes()))).collect();
        let mut made = OpReport::new(FileOp::Copy { items: Vec::new(), dest: root.clone() }, items);
        made.undo.replaced = made.items.iter().take(2048).map(|(_, to)| (to.clone(), Some(p("/backup")))).collect();
        made.undo.replaced.push(made.undo.replaced[0].clone());
        made.items.push(made.items[3000].clone());
        assert!(matches!(inverse_ops(&made).unwrap().as_slice(), [Step::Run(FileOp::Trash(_)), Step::Run(FileOp::Restore(_))]));
        made.items.push((p("/other"), root.join(b"file2047")));
        let refusal = Some(vec![Step::Refuse(S::ErrorsOpsUndoUnavailable.en())]);
        if root.case_sensitive() {
            assert_ne!(inverse_ops(&made), refusal);
        } else {
            assert_eq!(inverse_ops(&made), refusal);
        }
        made.items.push(made.items[2047].clone());
        assert_eq!(inverse_ops(&made), refusal);
        made.undo.unverified = true;
        assert_eq!(inverse_ops(&made), Some(vec![Step::Refuse(S::ErrorsOpsUndoSystem.en())]));
        made.undo.replaced[1024].1 = None;
        assert_eq!(inverse_ops(&made), Some(vec![Step::Refuse(S::ErrorsOpsUndoBackup.en())]));
    }
}

#[test]
fn checks_keep_first_spelling_and_existence_across_steps() {
    let steps = [FileOp::MoveTo(vec![(p(r"C:\A"), p(r"C:\b"))]), FileOp::Rename { item: p(r"C:\B"), name: b"c".to_vec() }, FileOp::Trash(vec![p(r"C:\a"), p("/d")]), FileOp::Delete(vec![p("/D")])];
    assert_eq!(check_paths(&steps).unwrap(), [(p(r"C:\A"), true), (p(r"C:\b"), false), (p(r"C:\c"), false), (p("/d"), true), (p("/D"), true)]);
    assert!(check_paths(&[FileOp::EmptyBin]).is_none());
}

#[test]
fn a_case_change_of_a_non_ascii_name_needs_no_free_target() {
    let steps = [FileOp::Rename { item: p(r"C:\d\Фото.jpg"), name: "фото.jpg".as_bytes().to_vec() }, FileOp::MoveTo(vec![(p(r"C:\d\ÄRGER"), p(r"C:\d\ärger")), (p(r"C:\d\Ж"), p(r"C:\e\ж"))])];
    assert_eq!(check_paths(&steps).unwrap(), [(p(r"C:\d\Фото.jpg"), true), (p(r"C:\d\ÄRGER"), true), (p(r"C:\d\Ж"), true), (p(r"C:\e\ж"), false)]);
    let unix = [FileOp::Rename { item: p("/d/Ж"), name: "ж".as_bytes().to_vec() }];
    assert_eq!(check_paths(&unix).unwrap(), [(p("/d/Ж"), true), (p("/d/ж"), false)]);
}

struct Past {
    id: u64,
    provider: ProviderId,
    paths: Vec<FsPath>,
    step: Step,
}

#[derive(Default)]
struct Model {
    undo: Vec<Past>,
    redo: Vec<Past>,
    current: Option<(Origin, usize, Past)>,
    ids: u64,
    rests: usize,
}

impl Model {
    fn stack(&mut self, origin: Origin) -> &mut Vec<Past> {
        if origin == Origin::Undo {
            &mut self.undo
        } else {
            &mut self.redo
        }
    }

    fn retry(&mut self) {
        if let Some((origin, at, past)) = self.current.take() {
            let stack = self.stack(origin);
            stack.insert(at.min(stack.len()), past);
        }
    }

    fn keep_rest(&mut self, report: &OpReport) {
        let Some((origin, at, past)) = &self.current else { return };
        let (origin, at) = (*origin, *at);
        let left = |path: &FsPath| !report.items.iter().any(|(from, _)| from == path);
        let op = match &past.step {
            Step::Run(op) => op,
            Step::Checked(replay) if replay.steps.len() == 1 => &replay.steps[0],
            _ => return,
        };
        let ends = |pairs: &[(FsPath, FsPath)]| pairs.iter().flat_map(|(a, b)| [a.clone(), b.clone()]).collect::<Vec<_>>();
        let (all, count, rest, paths) = match op {
            FileOp::MoveTo(pairs) | FileOp::Restore(pairs) => {
                let rest: Vec<_> = pairs.iter().filter(|(from, _)| left(from)).cloned().collect();
                let paths = ends(&rest);
                (pairs.len(), rest.len(), if matches!(op, FileOp::MoveTo(_)) { FileOp::MoveTo(rest) } else { FileOp::Restore(rest) }, paths)
            }
            FileOp::Trash(items) => {
                let rest: Vec<_> = items.iter().filter(|item| left(item)).cloned().collect();
                (items.len(), rest.len(), FileOp::Trash(rest.clone()), rest)
            }
            _ => return,
        };
        if count == 0 || count == all {
            return;
        }
        let step = match &past.step {
            Step::Checked(replay) => Step::Checked(Replay { steps: vec![rest], ..replay.clone() }),
            _ => Step::Run(rest),
        };
        self.ids += 1;
        let past = Past { id: self.ids, provider: past.provider.clone(), paths, step };
        let stack = self.stack(origin);
        stack.insert(at.min(stack.len()), past);
        self.rests += 1;
    }

    fn record(&mut self, origin: Origin, provider: &ProviderId, report: &OpReport) {
        let step = inverse(report);
        if origin != Origin::Fresh && step.is_some() {
            self.keep_rest(report);
        }
        let target = if origin == Origin::Undo { Origin::Redo } else { Origin::Undo };
        let past = match (origin, step) {
            (Origin::Fresh, None) => return,
            (_, None) => return self.retry(),
            (Origin::Fresh, Some(step)) => {
                self.redo.clear();
                self.ids += 1;
                Past { id: self.ids, provider: provider.clone(), paths: report.items.iter().flat_map(|(a, b)| [a.clone(), b.clone()]).collect(), step }
            }
            (_, Some(step)) => Past { step, ..self.current.take().unwrap().2 },
        };
        let stack = self.stack(target);
        stack.push(past);
        if stack.len() > DEPTH {
            stack.remove(0);
        }
    }

    fn blockers(&self, origin: Origin, at: usize) -> Vec<u64> {
        let stack = if origin == Origin::Undo { &self.undo } else { &self.redo };
        let meets = |a: &Past, b: &Past| a.provider == b.provider && a.paths.iter().any(|x| b.paths.iter().any(|y| x.same(y) || x.is_inside(y) || y.is_inside(x)));
        let mut affected = vec![&stack[at]];
        for later in &stack[at + 1..] {
            if affected.iter().any(|earlier| meets(earlier, later)) {
                affected.push(later);
            }
        }
        affected[1..].iter().rev().map(|past| past.id).collect()
    }
}

fn checked(mut report: OpReport) -> OpReport {
    if let Some(Step::Run(op)) = inverse(&report) {
        report.undo.checked = Some(Step::Checked(Replay { steps: vec![op], checks: Vec::new(), recheck_tree: false, captured_ns: None }));
    }
    report
}

fn random_operation(random: &mut Random) -> OpReport {
    let items: Vec<_> = (0..1 + random.below(3)).map(|_| (random.path(), random.path())).collect();
    let from: Vec<FsPath> = items.iter().map(|(from, _)| from.clone()).collect();
    let created = |path: &FsPath| vec![(path.clone(), path.clone())];
    let mut report = match random.below(9) {
        0..3 => OpReport::new(FileOp::Move { items: from, dest: p("/") }, items),
        3 => OpReport::new(FileOp::Copy { items: from, dest: p("/") }, items),
        4 => OpReport::new(FileOp::Trash(from), items),
        5 => OpReport::new(FileOp::Trash(from.clone()), from.iter().flat_map(created).collect()),
        6 => OpReport::new(FileOp::NewFolder { dir: p("/"), name: Vec::new() }, created(&from[0])),
        7 => OpReport::new(FileOp::Rename { item: from[0].clone(), name: Vec::new() }, vec![items[0].clone()]),
        _ => OpReport::new(FileOp::Delete(from), items),
    };
    report.undo.unverified = random.below(12) == 0;
    if random.below(2) == 0 {
        return checked(report);
    }
    if random.below(4) == 0 {
        report.undo.replaced.push((report.items[0].1.clone(), Some(random.path())));
    }
    report
}

fn replayed(random: &mut Random, step: &Step) -> OpReport {
    let op = match step {
        Step::Run(op) => op.clone(),
        Step::Checked(replay) => replay.steps[0].clone(),
        Step::Refuse(_) => unreachable!(),
    };
    let mut items: Vec<_> = match &op {
        FileOp::MoveTo(pairs) | FileOp::Restore(pairs) => pairs.clone(),
        FileOp::Trash(paths) => paths.iter().map(|path| (path.clone(), random.path())).collect(),
        FileOp::Delete(paths) => paths.iter().map(|path| (path.clone(), path.clone())).collect(),
        FileOp::Rename { item, name } => vec![(item.clone(), item.parent().unwrap_or_else(|| p("/")).join(name))],
        op => unreachable!("{op:?}"),
    };
    match random.below(4) {
        0 => items.truncate(1),
        1 => items.clear(),
        _ => {}
    }
    let report = OpReport::new(op, items);
    if random.below(2) == 0 {
        checked(report)
    } else {
        report
    }
}

#[test]
fn random_histories_keep_the_order_dependencies_and_depth_of_a_plain_list() {
    let providers = [ProviderId::Local, ProviderId::Local, ProviderId::Wsl("Ubuntu".into())];
    let mut evicted = 0;
    let mut blocked = 0;
    let mut rests = 0;
    for seed in 0..24 {
        let mut random = Random::new(seed);
        let (mut journal, mut model) = (Journal::default(), Model::default());
        let fresh = if seed % 2 == 0 { 9 } else { 5 };
        for turn in 0..260 {
            if random.below(10) < fresh {
                let (report, provider) = (random_operation(&mut random), &providers[random.below(providers.len())]);
                journal.record(Origin::Fresh, provider.clone(), &report);
                model.record(Origin::Fresh, provider, &report);
                evicted += usize::from(model.ids as usize > model.undo.len() && model.undo.len() == DEPTH);
            } else if let Some((origin, _, past)) = &model.current {
                let (origin, provider) = (*origin, past.provider.clone());
                if random.below(3) == 0 {
                    journal.retry();
                    model.retry();
                } else {
                    let report = replayed(&mut random, &past.step);
                    journal.record(origin, provider.clone(), &report);
                    model.record(origin, &provider, &report);
                }
            } else {
                let origin = if random.below(3) == 0 { Origin::Redo } else { Origin::Undo };
                let stack = model.stack(origin);
                let at = random.below(stack.len() + 1);
                let id = (random.below(2) == 0).then(|| stack.get(at).map_or(u64::MAX, |past| past.id));
                let at = if id.is_some() { at } else { stack.len().wrapping_sub(1) };
                let expected = stack.get(at).map(|past| (past.provider.clone(), past.step.clone()));
                assert_eq!(journal.begin(origin, id), expected, "seed {seed} turn {turn}");
                match expected {
                    Some((_, Step::Refuse(_))) if id.is_none() => drop(stack.remove(at)),
                    Some((_, Step::Refuse(_))) | None => {}
                    Some(_) => {
                        let past = stack.remove(at);
                        model.current = Some((origin, at, past));
                    }
                }
            }
            assert_eq!(journal.running(), model.current.is_some());
            for (origin, stack) in [(Origin::Undo, &model.undo), (Origin::Redo, &model.redo)] {
                let actual: Vec<_> = journal.entries(origin).iter().map(|e| (e.id, &e.provider, &e.step)).collect();
                let expected: Vec<_> = stack.iter().map(|past| (past.id, &past.provider, &past.step)).collect();
                assert_eq!(actual, expected, "seed {seed} turn {turn} {origin:?}");
                if !stack.is_empty() {
                    let at = random.below(stack.len());
                    let expected = model.blockers(origin, at);
                    blocked += usize::from(!expected.is_empty());
                    assert_eq!(journal.blockers(origin, stack[at].id), expected, "seed {seed} turn {turn} {origin:?} {at}");
                }
                if turn % 32 == 0 {
                    let expected: Vec<_> = (0..stack.len()).map(|at| model.blockers(origin, at)).collect();
                    assert_eq!(journal.all_blockers(origin), expected, "seed {seed} turn {turn} {origin:?}");
                }
            }
        }
        rests += model.rests;
    }
    assert!(evicted > 100 && blocked > 1000 && rests > 30, "the histories must reach the interesting states: {evicted} {blocked} {rests}");
}

#[test]
fn undoing_part_of_a_deduplication_keeps_the_rest_undoable() {
    let key = |id| crate::tags::FileKey { volume: 1, id };
    let backup = |name: &str| crate::provider::DedupBackup { target: p("/files").join(name.as_bytes()), trash: p("/backup").join(name.as_bytes()), linked: key(1), saved: key(2) };
    let mut journal = Journal::default();
    let made = FileOp::Dedup { keep: p("/files/a"), candidates: vec![p("/files/b"), p("/files/c")], backups: vec![backup("b"), backup("c")] };
    journal.record(Origin::Fresh, ProviderId::Local, &report(made, &[("/files/a", "/files/b"), ("/files/a", "/files/c")]));
    let Some((provider, Step::Run(restore))) = journal.begin(Origin::Undo, None) else { panic!("a deduplication with backups can be undone") };
    journal.record(Origin::Undo, provider, &report(restore, &[("/files/a", "/files/b")]));
    assert_eq!(journal.depth(), (1, 1));
    let rest = &journal.entries(Origin::Undo)[0];
    assert_eq!(rest.step, Step::Run(FileOp::RestoreDedup { keep: p("/files/a"), backups: vec![backup("c")] }));
    assert_eq!(rest.example, p("/files/c"));
    let Some((provider, Step::Run(again))) = journal.begin(Origin::Redo, None) else { panic!("a restored duplicate can be linked again") };
    assert_eq!(again, FileOp::Dedup { keep: p("/files/a"), candidates: vec![p("/files/b")], backups: Vec::new() });
    journal.current.as_mut().unwrap().2.step = Step::Run(FileOp::Dedup { keep: p("/files/a"), candidates: vec![p("/files/b"), p("/files/d")], backups: Vec::new() });
    let made = FileOp::Dedup { keep: p("/files/a"), candidates: vec![p("/files/b"), p("/files/d")], backups: vec![backup("b")] };
    journal.record(Origin::Redo, provider, &report(made, &[("/files/a", "/files/b")]));
    let rest = &journal.entries(Origin::Redo)[0];
    assert_eq!(rest.step, Step::Run(FileOp::Dedup { keep: p("/files/a"), candidates: vec![p("/files/d")], backups: Vec::new() }));
    assert_eq!(rest.example, p("/files/d"));
}

fn stamped(op: FileOp) -> Step {
    let stamp = Stamp { size: 1, modified: 2, device: 3, file: 4, access: None };
    let checks = check_paths(std::slice::from_ref(&op)).unwrap().into_iter().map(|(path, exists)| (path, exists.then_some(stamp))).collect();
    Step::Checked(Replay { steps: vec![op], checks, recheck_tree: false, captured_ns: Some(5) })
}

#[test]
fn a_replay_that_stops_halfway_keeps_the_rest_where_it_was() {
    let pairs = |items: &[(&str, &str)]| items.iter().map(|&(a, b)| (p(a), p(b))).collect::<Vec<_>>();
    let cases = [
        (FileOp::MoveTo(pairs(&[("/b/y", "/a/y"), ("/b/x", "/a/x")])), FileOp::MoveTo(pairs(&[("/b/x", "/a/x")])), "/a/x"),
        (FileOp::Restore(pairs(&[("/trash/y", "/a/y"), ("/trash/x", "/a/x")])), FileOp::Restore(pairs(&[("/trash/x", "/a/x")])), "/a/x"),
        (FileOp::Trash(vec![p("/b/y"), p("/b/x")]), FileOp::Trash(vec![p("/b/x")]), "/b/x"),
    ];
    for (whole, rest, example) in cases {
        for origin in [Origin::Undo, Origin::Redo] {
            let mut journal = Journal::default();
            let made = |from: &str, to: &str| report(FileOp::Copy { items: vec![p(from)], dest: p("/z") }, &[(from, to)]);
            for name in ["1", "2", "3"] {
                journal.record(Origin::Fresh, ProviderId::Local, &made(&format!("/s/{name}"), &format!("/z/{name}")));
            }
            if origin == Origin::Redo {
                std::mem::swap(&mut journal.undo, &mut journal.redo);
            }
            journal.stack_mut(origin).unwrap()[1].step = stamped(whole.clone());
            let id = journal.entries(origin)[1].id;
            let first = match &whole {
                FileOp::MoveTo(pairs) | FileOp::Restore(pairs) => pairs[0].clone(),
                _ => (p("/b/y"), p("/trash/y")),
            };
            let (provider, _) = journal.begin(origin, Some(id)).unwrap();
            assert_eq!(journal.record(origin, provider, &OpReport::new(whole.clone(), vec![first])), Some(id));
            assert_eq!((journal.entries(origin).len(), journal.undo.len() + journal.redo.len()), (3, 4));
            let kept = &journal.entries(origin)[1];
            assert_eq!((&kept.step, &kept.example), (&stamped(rest.clone()), &p(example)), "{origin:?}");
            assert!(!kept.paths().any(|path| path.file_name() == b"y"), "the finished item holds nothing back");
            let rest_id = kept.id;
            assert_ne!(rest_id, id);
            assert_eq!(journal.begin(origin, Some(rest_id)).unwrap().1, stamped(rest.clone()));
        }
    }
}

#[test]
fn a_folder_moved_back_halfway_does_not_block_the_history_with_a_step_that_cannot_run() {
    let pair = |from: &str, to: &str| (p(from), p(to));
    let folder = pair(r"E:\D", r"C:\D");
    let file = |name: &str| pair(&format!(r"E:\{name}"), &format!(r"C:\{name}"));
    let inside = pair(r"E:\D\1", r"C:\D\1");
    let cases = [
        (vec![folder.clone()], vec![inside.clone()], None),
        (vec![file("f"), folder.clone()], vec![file("f"), inside.clone()], None),
        (vec![folder.clone(), file("f")], vec![inside], Some(vec![file("f")])),
        (vec![pair(r"E:\D\1", r"C:\x"), folder.clone()], vec![pair(r"E:\D\1", r"C:\x")], Some(vec![folder])),
    ];
    for (whole, done, rest) in cases {
        let mut journal = Journal::default();
        for name in ["earlier", "moved"] {
            journal.record(Origin::Fresh, ProviderId::Local, &report(FileOp::Copy { items: vec![p("/s")], dest: p("/z") }, &[("/s", &format!("/z/{name}"))]));
        }
        journal.undo[1].step = stamped(FileOp::MoveTo(whole.clone()));
        journal.begin(Origin::Undo, None).unwrap();
        journal.record(Origin::Undo, ProviderId::Local, &OpReport::new(FileOp::MoveTo(whole), done));
        let kept: Vec<_> = journal.entries(Origin::Undo)[1..].iter().map(|entry| entry.step.clone()).collect();
        assert_eq!(kept, rest.map(|pairs| stamped(FileOp::MoveTo(pairs))).into_iter().collect::<Vec<_>>());
    }
}

#[test]
fn a_complete_or_empty_replay_leaves_no_rest() {
    let items = [("/a/x", "/b/x"), ("/a/y", "/b/y")];
    for done in [0, 2] {
        let mut journal = Journal::default();
        journal.record(Origin::Fresh, ProviderId::Local, &report(FileOp::Move { items: vec![p("/a/x"), p("/a/y")], dest: p("/b") }, &items));
        let Some((provider, Step::Run(FileOp::MoveTo(pairs)))) = journal.begin(Origin::Undo, None) else { panic!("a move is undone by a move") };
        journal.record(Origin::Undo, provider, &OpReport::new(FileOp::MoveTo(pairs.clone()), pairs[..done].to_vec()));
        assert_eq!(journal.depth(), if done == 0 { (1, 0) } else { (0, 1) });
    }
}

#[test]
fn a_half_undone_chain_expects_the_names_as_the_first_half_left_them() {
    let whole = FileOp::MoveTo(vec![(p("/1"), p("/a")), (p("/2"), p("/1")), (p("/3"), p("/2"))]);
    let mut journal = Journal::default();
    journal.record(Origin::Fresh, ProviderId::Local, &report(FileOp::MoveTo(Vec::new()), &[("/2", "/3"), ("/1", "/2"), ("/a", "/1")]));
    journal.undo[0].step = stamped(whole.clone());
    journal.begin(Origin::Undo, None).unwrap();
    journal.record(Origin::Undo, ProviderId::Local, &report(whole, &[("/1", "/a")]));
    let Step::Checked(rest) = &journal.entries(Origin::Undo)[0].step else { panic!("the rest stays checked") };
    assert_eq!(rest.checks.iter().map(|(path, stamp)| (path.clone(), stamp.is_some())).collect::<Vec<_>>(), [(p("/2"), true), (p("/1"), false), (p("/3"), true)]);
}

#[test]
fn only_paths_the_undo_step_does_not_hold_are_stored_again() {
    let own = |journal: &Journal, origin| match &journal.entries(origin)[0].paths {
        Paths::InStep => 0,
        Paths::TargetsInStep { sources } => sources.len(),
        Paths::Own(paths) => paths.len(),
    };
    let items = [("/a/x", "/b/x"), ("/a/y", "/b/y")];
    let sources = || vec![p("/a/x"), p("/a/y")];
    for (op, stored) in [(FileOp::Move { items: sources(), dest: p("/b") }, 0), (FileOp::Trash(sources()), 0), (FileOp::Copy { items: sources(), dest: p("/b") }, 2)] {
        let mut journal = Journal::default();
        journal.record(Origin::Fresh, ProviderId::Local, &checked(report(op, &items)));
        assert_eq!(own(&journal, Origin::Undo), stored);
    }
    let mut journal = Journal::default();
    journal.record(Origin::Fresh, ProviderId::Local, &report(FileOp::Move { items: sources(), dest: p("/b") }, &items));
    for (origin, back) in [(Origin::Undo, Origin::Redo), (Origin::Redo, Origin::Undo)] {
        let Some((provider, Step::Run(FileOp::MoveTo(pairs)))) = journal.begin(origin, None) else { panic!("a move is undone by a move") };
        journal.record(origin, provider, &OpReport::new(FileOp::MoveTo(pairs.clone()), pairs));
        assert_eq!(own(&journal, back), 0, "a complete replay needs no copy");
    }
    let Some((provider, Step::Run(FileOp::MoveTo(pairs)))) = journal.begin(Origin::Undo, None) else { panic!("a move is undone by a move") };
    journal.record(Origin::Undo, provider, &OpReport::new(FileOp::MoveTo(pairs.clone()), pairs[..1].to_vec()));
    assert_eq!(own(&journal, Origin::Redo), 4, "a partial undo still depends on every path of the operation");
}
