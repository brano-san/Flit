use super::*;
use flit_core::i18n::Lang;

#[test]
fn inventory_accepts_the_last_object_but_not_the_byte_ceiling() {
    assert!(check_inventory(MAX_OBJECTS, MAX_INVENTORY - 1, false).is_ok());
    for (count, bytes) in [(MAX_OBJECTS + 1, 0), (1, MAX_INVENTORY)] {
        let error = check_inventory(count, bytes, false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
        for lang in Lang::ALL {
            let message = inventory_error(&error, lang).unwrap();
            assert!(message.contains(&MAX_OBJECTS.to_string()) && message.contains(&(MAX_INVENTORY >> 20).to_string()));
        }
    }
}

#[test]
fn cancellation_still_interrupts_inventory() {
    let error = check_inventory(MAX_OBJECTS + 1, MAX_INVENTORY, true).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert!(inventory_error(&error, Lang::En).is_none());
    assert!(inventory_error(&io::ErrorKind::FileTooLarge.into(), Lang::En).is_none());
}

use std::cell::Cell;

fn stamp(path: &FsPath) -> io::Result<(Stamp, bool)> {
    let dir = is_delete_name(path.file_name());
    Ok((Stamp { device: 1, file: if dir { 1 } else { 2 }, size: 0, modified: 0, access: None }, dir))
}

type ReadStamp = fn(&FsPath) -> io::Result<(Stamp, bool)>;

fn tree(count: usize) -> FileSystem {
    let children: fn(&FsPath) -> io::Result<Vec<FsPath>> = match count {
        1 => |p| Ok(vec![p.join(b"one")]),
        2 => |p| Ok(vec![p.join(b"one"), p.join(b"added")]),
        _ => |p| Ok((0..100_001).map(|i| p.join(i.to_string().as_bytes())).collect()),
    };
    FileSystem { stamp, children, mounted: |_, same_device| Ok(!same_device) }
}

fn staged() -> (PathBuf, FsPath, Record) {
    let state = std::env::temp_dir().join(format!("flit-test-{}", id()));
    let original = FsPath::parse("/original").unwrap();
    let root = Stamp { device: 1, file: 1, size: 0, modified: 0, access: None };
    let (path, record) = stage_delete(&state, &original, root, false, |_, _| Ok(())).unwrap();
    (state, path, record)
}

fn replay(state: &Path, fs: FileSystem) -> (usize, bool) {
    let removed = Cell::new(0);
    let restored = Cell::new(false);
    recover(
        state,
        |_| false,
        fs,
        |_| {
            removed.set(removed.get() + 1);
            Ok(())
        },
        |_, _, _| {
            restored.set(true);
            Ok(())
        },
        |_| Ok(()),
    );
    fs::remove_dir_all(state).unwrap();
    (removed.get(), restored.get())
}

#[test]
fn large_trees_span_many_validated_chunks() {
    let (state, path, record) = staged();
    let Preparation::Ready(Some(list)) = record.prepare(&path, true, tree(0), || false).unwrap() else { unreachable!() };
    assert!(list.contains(&path.join(b"100000"), 1, 2));
    assert!(!list.contains(&path.join(b"added"), 1, 2));
    drop(record);
    assert_eq!(replay(&state, tree(0)), (100_002, false));
}

#[test]
fn cancellation_after_a_full_chunk_restores_the_original() {
    let (state, path, record) = staged();
    let n = Cell::new(0);
    assert!(record
        .prepare(&path, true, tree(0), || {
            n.set(n.get() + 1);
            n.get() > CHUNK_ENTRIES + 5
        })
        .is_err());
    assert!(!record.log.with_extension("delete").exists());
    drop(record);
    assert_eq!(replay(&state, tree(0)), (0, true));
}

#[test]
fn a_missing_footer_or_damaged_chunk_cannot_arm_recovery() {
    for truncate in [true, false] {
        let (state, path, record) = staged();
        record.prepare(&path, true, tree(1), || false).unwrap();
        let file = record.log.with_extension("objects");
        let mut bytes = fs::read(&file).unwrap();
        if truncate {
            bytes.truncate(bytes.len() - 12);
        } else {
            bytes[22] ^= 1;
        }
        fs::write(file, bytes).unwrap();
        drop(record);
        assert_eq!(replay(&state, tree(1)), (0, true));
    }
}

#[test]
fn a_late_addition_stops_recovery_before_any_removal() {
    let (state, path, record) = staged();
    record.prepare(&path, true, tree(1), || false).unwrap();
    drop(record);
    assert_eq!(replay(&state, tree(2)), (0, false));
}

#[test]
fn legacy_inventory_is_still_recoverable() {
    let (state, path, record) = staged();
    let mut bytes = 2u32.to_le_bytes().to_vec();
    for p in [path.clone(), path.join(b"one")] {
        bytes.extend_from_slice(&(p.as_bytes().len() as u32).to_le_bytes());
        bytes.extend_from_slice(p.as_bytes());
        bytes.extend_from_slice(&1u64.to_le_bytes());
        bytes.extend_from_slice(&stamp(&p).unwrap().0.file.to_le_bytes());
    }
    fs::write(record.log.with_extension("objects"), bytes).unwrap();
    record.begin_delete().unwrap();
    drop(record);
    assert_eq!(replay(&state, tree(1)), (2, false));
}

#[test]
fn an_unstaged_tree_is_inventoried_but_never_armed_for_deletion_on_restart() {
    let state = std::env::temp_dir().join(format!("flit-test-{}", id()));
    let original = FsPath::parse("/original").unwrap();
    let mut system = tree(1);
    system.stamp = |p| Ok((stamp(p)?.0, p.file_name() == b"original"));
    let (record, inventory) = in_place(Some(&state), &original, system, || false).unwrap();
    assert!(inventory.contains(&original.join(b"one"), 1, 2));
    assert!(!record.log.with_extension("delete").exists());
    drop(record);
    system.stamp = |_| Err(io::ErrorKind::NotFound.into());
    assert_eq!(replay(&state, system), (0, false));
}

#[test]
fn changed_or_cancelled_stages_never_arm_deletion() {
    let (state, path, record) = staged();
    assert!(matches!(record.prepare(&path.join(b"other"), false, tree(1), || false).unwrap(), Preparation::Skipped));
    assert!(matches!(record.prepare(&path, true, tree(1), || true).unwrap(), Preparation::Skipped));
    drop(record);
    assert_eq!(replay(&state, tree(1)), (0, true));
}

#[test]
fn an_unfinished_record_waits_until_its_volume_is_back() {
    fn missing(_: &FsPath) -> io::Result<(Stamp, bool)> {
        Err(io::ErrorKind::NotFound.into())
    }
    fn mounted(path: &FsPath, device: u64) -> io::Result<(Stamp, bool)> {
        if path.is_root() {
            return Ok((Stamp { device, file: 9, size: 0, modified: 0, access: None }, true));
        }
        missing(path)
    }
    fn unidentified(path: &FsPath) -> io::Result<(Stamp, bool)> {
        if path.is_root() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        missing(path)
    }
    let children: fn(&FsPath) -> io::Result<Vec<FsPath>> = |_| Ok(Vec::new());
    let stamps: [(ReadStamp, bool); 4] = [(missing, true), (|p| mounted(p, 2), true), (|p| mounted(p, 1), false), (unidentified, false)];
    for (stamp, kept) in stamps {
        let (state, _, record) = staged();
        let log = record.log.clone();
        drop(record);
        recover(&state, |_| false, FileSystem { stamp, children, ..tree(1) }, |_| unreachable!(), |_, _, _| unreachable!(), |_| unreachable!());
        assert_eq!(log.exists(), kept);
        fs::remove_dir_all(state).unwrap();
    }
}

#[test]
fn a_tree_that_crosses_into_another_volume_is_never_armed_and_is_restored() {
    fn mounted(path: &FsPath) -> io::Result<(Stamp, bool)> {
        let (stamp, directory) = stamp(path)?;
        Ok((Stamp { device: if path.file_name() == b"one" { 2 } else { 1 }, ..stamp }, directory))
    }
    let (state, path, record) = staged();
    let system = FileSystem { stamp: mounted, ..tree(1) };
    assert!(record.prepare(&path, true, system, || false).is_err());
    assert!(!record.log.with_extension("delete").exists());
    drop(record);
    assert_eq!(replay(&state, system), (0, true));
}

#[test]
fn recovery_stops_at_an_object_replaced_after_the_tree_was_checked() {
    thread_local! {
        static REPLACED: Cell<bool> = const { Cell::new(false) };
    }
    fn changing(path: &FsPath) -> io::Result<(Stamp, bool)> {
        let (stamp, directory) = stamp(path)?;
        Ok((Stamp { file: if REPLACED.get() { stamp.file + 10 } else { stamp.file }, ..stamp }, directory))
    }
    let (state, path, record) = staged();
    let system = FileSystem { stamp: changing, ..tree(2) };
    record.prepare(&path, true, system, || false).unwrap();
    let log = record.log.clone();
    drop(record);
    let removed = Cell::new(0);
    recover(
        &state,
        |_| false,
        system,
        |_| {
            removed.set(removed.get() + 1);
            REPLACED.set(true);
            Ok(())
        },
        |_, _, _| unreachable!(),
        |_| Ok(()),
    );
    assert_eq!(removed.get(), 1);
    assert!(log.exists());
    fs::remove_dir_all(state).unwrap();
}

fn renumbered(path: &FsPath, devices: [u64; 2]) -> io::Result<(Stamp, bool)> {
    let (stamp, _) = stamp(path)?;
    let file = path.as_bytes().iter().fold(7, |id: u64, &byte| id.wrapping_mul(31).wrapping_add(byte.into()));
    let nested = path.as_bytes().windows(4).any(|part| part == b"/sub");
    let file = if is_delete_name(path.file_name()) { stamp.file } else { file };
    Ok((Stamp { device: devices[usize::from(nested)], file, ..stamp }, is_delete_name(path.file_name()) || path.file_name() == b"sub"))
}

fn with_subvolume(stamp: ReadStamp) -> FileSystem {
    let children: fn(&FsPath) -> io::Result<Vec<FsPath>> = |p| Ok(if p.file_name() == b"sub" { vec![p.join(b"inner")] } else { vec![p.join(b"one"), p.join(b"sub")] });
    FileSystem { stamp, children, mounted: |_, _| Ok(false) }
}

#[test]
fn a_subvolume_inside_the_tree_is_inventoried_with_its_own_device_and_removed_on_recovery() {
    let (state, path, record) = staged();
    let system = with_subvolume(|p| renumbered(p, [1, 2]));
    let Preparation::Ready(Some(list)) = record.prepare(&path, true, system, || false).unwrap() else { unreachable!() };
    let inner = path.join(b"sub").join(b"inner");
    let file = (system.stamp)(&inner).unwrap().0.file;
    assert!(list.contains(&inner, 2, file) && !list.contains(&inner, 1, file));
    drop(record);
    assert_eq!(replay(&state, system), (4, false));
}

#[test]
fn a_delete_is_recovered_after_a_restart_renumbers_the_devices() {
    let now: [(FileSystem, usize); 5] = [
        (with_subvolume(|p| renumbered(p, [51, 52])), 4),
        (with_subvolume(|p| renumbered(p, [2, 1])), 4),
        (with_subvolume(|p| renumbered(p, [51, 51])), 0),
        (with_subvolume(|p| renumbered(p, [51, if p.file_name() == b"inner" { 53 } else { 52 }])), 0),
        (with_subvolume(|p| renumbered(p, [51, 52]).map(|(s, d)| (Stamp { file: s.file + u64::from(p.file_name() == b"inner"), ..s }, d))), 0),
    ];
    for (system, removed) in now {
        let (state, path, record) = staged();
        record.prepare(&path, true, with_subvolume(|p| renumbered(p, [1, 2])), || false).unwrap();
        drop(record);
        assert_eq!(replay(&state, system), (removed, false));
    }
}

#[test]
fn an_unarmed_delete_gets_its_name_back_after_a_restart_renumbers_the_device() {
    for (system, restored) in [(with_subvolume(|p| renumbered(p, [51, 52])), true), (with_subvolume(|p| renumbered(p, [51, 52]).map(|(s, d)| (Stamp { file: s.file + 1, ..s }, d))), false)] {
        let (state, _, record) = staged();
        drop(record);
        assert_eq!(replay(&state, system), (0, restored));
    }
}

#[test]
fn a_partial_copy_is_removed_after_a_restart_renumbers_its_device() {
    let after: [(ReadStamp, usize); 2] = [(|_| Ok((Stamp { device: 51, file: 4, size: 0, modified: 0, access: None }, true)), 1), (|_| Ok((Stamp { device: 51, file: 5, size: 0, modified: 0, access: None }, true)), 0)];
    for (stamp, removed) in after {
        let state = std::env::temp_dir().join(format!("flit-test-{}", id()));
        let stage = FsPath::parse("/.flit-stage-1-0.flit-partial").unwrap();
        let record = partial(&state, &stage, Stamp { device: 1, file: 4, size: 0, modified: 0, access: None }).unwrap();
        let log = record.log.clone();
        drop(record);
        let count = Cell::new(0);
        recover(
            &state,
            |_| false,
            FileSystem { stamp, ..tree(1) },
            |path| {
                assert_eq!(path, &stage);
                count.set(count.get() + 1);
                Ok(())
            },
            |_, _, _| unreachable!(),
            |_| Ok(()),
        );
        assert_eq!((count.get(), log.exists()), (removed, false));
        fs::remove_dir_all(state).unwrap();
    }
}

#[test]
fn a_mount_of_the_same_device_is_never_entered_by_a_delete_or_its_recovery() {
    let children: fn(&FsPath) -> io::Result<Vec<FsPath>> = |p| {
        assert_ne!(p.file_name(), b"sub", "the mount was entered");
        Ok(vec![p.join(b"one"), p.join(b"sub")])
    };
    let bound = FileSystem { children, mounted: |p, _| Ok(p.file_name() == b"sub"), ..with_subvolume(|p| renumbered(p, [1, 1])) };
    let (state, path, record) = staged();
    let error = record.prepare(&path, true, bound, || false).map(drop).unwrap_err();
    for lang in Lang::ALL {
        assert!(inventory_error(&error, lang).unwrap().contains("sub"));
    }
    assert!(!inventory_error(&error, Lang::En).unwrap().contains(".flit-deleting-"));
    assert!(!record.log.with_extension("delete").exists());
    drop(record);
    assert_eq!(replay(&state, bound), (0, true));

    let (state, path, record) = staged();
    record.prepare(&path, true, with_subvolume(|p| renumbered(p, [1, 1])), || false).unwrap();
    drop(record);
    assert_eq!(replay(&state, bound), (0, false));
}
