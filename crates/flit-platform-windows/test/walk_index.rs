use super::*;
use flit_search::index::VolumeIndex;
use std::time::{Duration, Instant};

fn record(action: FILE_ACTION, path: &str, id: i64, parent: i64, attrs: u32, next: u32) -> Vec<u8> {
    let wide: Vec<u16> = path.encode_utf16().collect();
    let mut r = vec![0u8; offset_of!(Record, FileName)];
    let mut put = |at: usize, bytes: &[u8]| r[at..at + bytes.len()].copy_from_slice(bytes);
    put(offset_of!(Record, NextEntryOffset), &next.to_le_bytes());
    put(offset_of!(Record, Action), &action.0.to_le_bytes());
    put(offset_of!(Record, LastModificationTime), &9i64.to_le_bytes());
    put(offset_of!(Record, FileSize), &42i64.to_le_bytes());
    put(offset_of!(Record, FileAttributes), &attrs.to_le_bytes());
    put(offset_of!(Record, FileId), &id.to_le_bytes());
    put(offset_of!(Record, ParentFileId), &parent.to_le_bytes());
    put(offset_of!(Record, FileNameLength), &(wide.len() as u32 * 2).to_le_bytes());
    r.extend(wide.iter().flat_map(|c| c.to_le_bytes()));
    if next != 0 {
        r.resize(next as usize, 0);
    }
    r
}

#[test]
fn extended_notices_carry_ids_and_relative_paths() {
    let mut buf = record(FILE_ACTION_RENAMED_OLD_NAME, r"a\old.txt", 7, 3, FILE_ATTRIBUTE_ARCHIVE.0, 120);
    buf.extend(record(FILE_ACTION_RENAMED_NEW_NAME, r"b\new.txt", 7, 4, FILE_ATTRIBUTE_ARCHIVE.0, 0));
    let got = notices(&buf).unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!((got[1].id, got[1].parent, got[1].size, got[1].modified), (7, 4, 42, 9));
    assert_eq!(String::from_utf16(&got[1].path).unwrap(), r"b\new.txt");
    let cut = record(FILE_ACTION_ADDED, "x", 1, 2, 0, 0);
    assert!(notices(&cut[..cut.len() - 1]).is_none());
}

#[test]
fn renames_pair_up_and_unknown_ids_force_a_rescan() {
    let w = WalkIndex::with_roots(Vec::new());
    let root = FsPath::parse(r"C:\nowhere").unwrap();
    let mut v = VolumeIndex::new("x", br"C:\nowhere", b'\\');
    v.upsert(&IndexRecord { id: 3, parent: 3, name: b".", size: 0, modified: 0, attrs: attr::DIR });
    v.upsert(&IndexRecord { id: 7, parent: 3, name: b"old.txt", size: 0, modified: 0, attrs: 0 });
    v.upsert(&IndexRecord { id: 8, parent: 3, name: b"gone.txt", size: 0, modified: 0, attrs: 0 });
    v.commit();
    let mut buf = record(FILE_ACTION_RENAMED_OLD_NAME, "old.txt", 7, 3, 0, 120);
    buf.extend(record(FILE_ACTION_RENAMED_NEW_NAME, "new.txt", 7, 3, 0, 120));
    buf.extend(record(FILE_ACTION_RENAMED_OLD_NAME, "gone.txt", 8, 3, 0, 0));
    assert!(w.apply(&root, notices(&buf).unwrap(), &mut v));
    v.commit();
    assert_eq!(v.name(v.lookup(7).unwrap()), b"new.txt");
    assert!(v.lookup(8).is_none(), "moved out of the watched tree");
    assert!(!w.apply(&root, notices(&record(FILE_ACTION_REMOVED, "x", 0, 3, 0, 0)).unwrap(), &mut v));
}

fn temp_root(tag: &str) -> std::path::PathBuf {
    let root = crate::test_temp().join(format!("flit-walk-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn paths(v: &VolumeIndex) -> Vec<String> {
    let mut out: Vec<String> = (0..v.len() as u32)
        .filter(|&i| v.listed(i))
        .map(|i| {
            let mut p = Vec::new();
            v.path_into(i, false, &mut Vec::new(), &mut p);
            String::from_utf8(p).unwrap()
        })
        .collect();
    out.sort();
    out
}

#[test]
fn scans_a_tree_and_follows_live_changes() {
    let root = temp_root("live");
    let outside = temp_root("outside");
    std::fs::create_dir_all(root.join("a").join("b")).unwrap();
    std::fs::write(root.join("a").join("b").join("deep.txt"), b"12345").unwrap();
    std::fs::write(root.join("отчёт.md"), b"x").unwrap();
    std::fs::create_dir_all(outside.join("moved").join("inner")).unwrap();
    std::fs::write(outside.join("moved").join("inner").join("m.txt"), b"m").unwrap();
    let rs = root.to_str().unwrap().to_owned();
    let mut w = WalkIndex::with_roots(vec![FsPath::parse(&rs).unwrap()]);
    let volume = w.volumes().unwrap()[0].id.clone();
    assert_eq!(volume, rs);
    let mut v = VolumeIndex::new(&volume, rs.as_bytes(), b'\\');
    let cp = w.scan(&volume, &mut v).unwrap();
    v.commit();
    let p = |rel: &str| format!(r"{rs}\{rel}");
    assert_eq!(paths(&v), [p("a"), p(r"a\b"), p(r"a\b\deep.txt"), p("отчёт.md")]);
    let deep = (0..v.len() as u32).find(|&i| v.name(i) == b"deep.txt").unwrap();
    assert_eq!(v.sizes[deep as usize], 5);

    std::fs::write(root.join("new.txt"), b"n").unwrap();
    std::fs::rename(root.join("a"), root.join("renamed")).unwrap();
    std::fs::remove_file(root.join("отчёт.md")).unwrap();
    std::fs::rename(outside.join("moved"), root.join("moved")).unwrap();
    let want = [p("moved"), p(r"moved\inner"), p(r"moved\inner\m.txt"), p("new.txt"), p("renamed"), p(r"renamed\b"), p(r"renamed\b\deep.txt")];
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut rescans = 0;
    loop {
        match w.changes(&volume, cp, &mut v).unwrap() {
            Some(_) => {}
            None => {
                rescans += 1;
                v = VolumeIndex::new(&volume, rs.as_bytes(), b'\\');
                w.scan(&volume, &mut v).unwrap();
            }
        }
        v.commit();
        if paths(&v) == want {
            break;
        }
        assert!(Instant::now() < deadline, "{:?}", paths(&v));
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(rescans, 0, "changes were applied incrementally");
    drop(w);
    std::fs::remove_dir_all(&root).unwrap();
    let _ = std::fs::remove_dir_all(&outside);
}

fn listing(v: &VolumeIndex) -> Vec<(String, u64)> {
    let mut out: Vec<(String, u64)> = (0..v.len() as u32)
        .filter(|&i| v.listed(i))
        .map(|i| {
            let mut p = Vec::new();
            v.path_into(i, false, &mut Vec::new(), &mut p);
            (String::from_utf8(p).unwrap(), v.sizes[i as usize])
        })
        .collect();
    out.sort();
    out
}

#[test]
fn a_restart_catches_up_from_the_journal_without_walking_again() {
    let root = temp_root("resume");
    let outside = temp_root("resume-outside");
    for d in ["keep/deep", "gone/inner", "leaving/inner", "renamed-me"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    std::fs::write(root.join("keep/deep/a.txt"), b"1").unwrap();
    std::fs::write(root.join("gone/inner/b.txt"), b"2").unwrap();
    std::fs::write(root.join("leaving/inner/c.txt"), b"3").unwrap();
    std::fs::write(root.join("grows.txt"), b"4").unwrap();
    std::fs::create_dir_all(outside.join("arriving/inner")).unwrap();
    std::fs::write(outside.join("arriving/inner/d.txt"), b"5").unwrap();
    let rs = root.to_str().unwrap().to_owned();
    let fresh = |rs: &str| {
        let mut w = WalkIndex::with_roots(vec![FsPath::parse(rs).unwrap()]);
        let volume = w.volumes().unwrap()[0].id.clone();
        let mut v = VolumeIndex::new(&volume, rs.as_bytes(), b'\\');
        let cp = w.scan(&volume, &mut v).unwrap();
        v.commit();
        (v, cp, volume)
    };
    let (mut v, cp, volume) = fresh(&rs);
    assert_ne!(cp.next, 0, "the temp folder sits on a volume with a change journal");

    std::fs::remove_dir_all(root.join("gone")).unwrap();
    std::fs::create_dir_all(root.join("new/a/b/c")).unwrap();
    std::fs::write(root.join("new/a/b/c/e.txt"), b"66").unwrap();
    std::fs::rename(root.join("renamed-me"), root.join("renamed")).unwrap();
    std::fs::rename(root.join("leaving"), outside.join("left")).unwrap();
    std::fs::rename(outside.join("arriving"), root.join("keep/arrived")).unwrap();
    std::fs::write(root.join("grows.txt"), b"4444").unwrap();

    let mut w = WalkIndex::with_roots(vec![FsPath::parse(&rs).unwrap()]);
    let next = w.changes(&volume, cp, &mut v).unwrap().expect("the journal still covers the checkpoint");
    v.commit();
    assert!(next.next > cp.next);
    assert_eq!(listing(&v), listing(&fresh(&rs).0));
    assert!(listing(&v).iter().any(|(p, s)| p.ends_with(r"keep\arrived\inner\d.txt") && *s == 1));
    assert!(listing(&v).iter().any(|(p, s)| p.ends_with("grows.txt") && *s == 4));

    let stale = Checkpoint { journal: cp.journal ^ 1, next: cp.next };
    assert_eq!(WalkIndex::with_roots(vec![FsPath::parse(&rs).unwrap()]).changes(&volume, stale, &mut v).unwrap(), None, "another journal means a full walk");
    drop(w);
    std::fs::remove_dir_all(&root).unwrap();
    let _ = std::fs::remove_dir_all(&outside);
}

#[test]
fn fixed_drives_are_local_media() {
    for root in fixed_drives() {
        assert_ne!(media(&root), Media::Network, "{}", root.display());
    }
}

#[test]
#[ignore]
fn bench_walk_of_every_fixed_drive() {
    let mode = std::env::var("FLIT_WALK_BENCH").unwrap_or_else(|_| "adaptive".into());
    BACKGROUND_WALK.store(mode.ends_with("background"), Ordering::Relaxed);
    let started = Instant::now();
    let mut records = 0;
    for root in fixed_drives() {
        let id = volume_id(&root);
        let mut v = VolumeIndex::new(&id, root.display().as_bytes(), b'\\');
        let fixed = mode.strip_prefix("fixed").and_then(|n| n.trim_end_matches(|c: char| !c.is_ascii_digit()).parse().ok());
        let throttle = fixed.map_or_else(|| Throttle::new(media(&root), DIR_BUFFER), Throttle::fixed);
        let at = Instant::now();
        let synthetic = AtomicU64::new(1);
        let done = walk_with(&root, file_id(&root).unwrap(), &mut v, throttle, |job| read_dir_ids(job, &synthetic));
        let mut trail = done.trail().to_vec();
        eprintln!("trail: {id} {trail:?}");
        trail.sort();
        let median = trail.get(trail.len() / 2).copied().unwrap_or(done.threads());
        eprintln!("measure: {mode} {id} {:?} {} records in {:.2} s, median {median} threads, range {:?}..{:?}", media(&root), v.len(), at.elapsed().as_secs_f64(), trail.first(), trail.last());
        records += v.len();
    }
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    eprintln!("measure: {mode} total {records} records in {:.2} s on {cores} cores", started.elapsed().as_secs_f64());
}

#[test]
fn drives_that_come_and_go_change_the_volumes_and_drop_their_watches() {
    let (a, b) = (temp_root("retarget-a"), temp_root("retarget-b"));
    let (ra, rb) = (FsPath::parse(a.to_str().unwrap()).unwrap(), FsPath::parse(b.to_str().unwrap()).unwrap());
    let (ia, ib) = (volume_id(&ra), volume_id(&rb));
    let mut w = WalkIndex::with_roots(vec![ra.clone()]);
    let mut v = VolumeIndex::new(&ia, a.to_str().unwrap().as_bytes(), b'\\');
    w.scan(&ia, &mut v).unwrap();
    assert!(!w.retarget(vec![ra.clone()]), "the same drives change nothing");
    assert_eq!(w.live.len(), 1);
    assert!(w.retarget(vec![ra.clone(), rb.clone()]));
    assert_eq!(w.volumes().unwrap().iter().map(|i| i.id.clone()).collect::<Vec<_>>(), [ia.clone(), ib.clone()]);
    assert_eq!(w.live.len(), 1, "the drive that stayed keeps its watch");
    assert!(w.retarget(vec![rb]));
    assert!(w.live.is_empty() && w.scan(&ia, &mut v).is_err());
    assert!(!w.refresh(), "an index of chosen folders never follows the drives");
    let _ = std::fs::remove_dir_all(&a);
    let _ = std::fs::remove_dir_all(&b);
}

#[test]
fn index_pages_reject_offsets_and_names_past_information() {
    use windows::Wdk::Storage::FileSystem::FILE_ID_BOTH_DIR_INFORMATION as Entry;
    let header = offset_of!(Entry, FileName);
    let length = offset_of!(Entry, FileNameLength);
    for (next, len) in [(128, 2), (0, 4)] {
        let result = list_pages(
            &mut Vec::new(),
            1,
            &AtomicU64::new(1),
            || "bad".into(),
            |buf, first| {
                buf[0] = next;
                buf[length / 8] = len << (length % 8 * 8);
                first.then_some(header + 2)
            },
        );
        assert!(result.is_none());
    }
}

#[test]
fn a_zero_byte_index_page_retries_once_without_replaying_the_buffer() {
    let mut sizes = Vec::new();
    let result = list_pages(
        &mut Vec::new(),
        1,
        &AtomicU64::new(1),
        || "empty".into(),
        |buf, _| {
            sizes.push(size_of_val(buf));
            assert!(sizes.len() <= 2);
            Some(0)
        },
    );
    assert!(result.unwrap().items.is_empty());
    assert_eq!(sizes, [DIR_BUFFER, 2 * DIR_BUFFER]);
}

#[test]
fn the_index_retries_an_empty_page_at_the_same_position() {
    let mut pages = [Some(b'a'), None, Some(b'b')].into_iter();
    let mut requests = Vec::new();
    let batch = list_pages(
        &mut Vec::new(),
        7,
        &AtomicU64::new(1),
        || "retry".into(),
        |buf, first| {
            requests.push((first, size_of_val(buf)));
            let Some(name) = pages.next()? else { return Some(0) };
            Some(index_page(buf, name, 0, false))
        },
    )
    .unwrap();
    assert_eq!(requests, [(true, DIR_BUFFER), (false, DIR_BUFFER), (false, 2 * DIR_BUFFER), (false, 2 * DIR_BUFFER)]);
    assert_eq!(batch.names, b"ab");
    assert_eq!(batch.items[0].0, SYNTHETIC | 1);
    assert_eq!(batch.items[1].0, SYNTHETIC | 2);
}

fn index_page(buf: &mut [u64], name: u8, id: u64, directory: bool) -> usize {
    use windows::Wdk::Storage::FileSystem::FILE_ID_BOTH_DIR_INFORMATION as Entry;
    let header = offset_of!(Entry, FileName);
    let length = offset_of!(Entry, FileNameLength);
    let attrs = offset_of!(Entry, FileAttributes);
    buf[attrs / 8] = u64::from(if directory { FILE_ATTRIBUTE_DIRECTORY.0 } else { 0 }) << (attrs % 8 * 8);
    buf[length / 8] |= 2 << (length % 8 * 8);
    buf[offset_of!(Entry, FileId) / 8] = id;
    buf[header / 8] = u64::from(name) << (header % 8 * 8);
    header + 2
}

#[test]
fn an_empty_retry_or_end_of_directory_keeps_the_completed_pages() {
    for retry in [None, Some(0)] {
        let mut requests = Vec::new();
        let batch = list_pages(
            &mut Vec::new(),
            1,
            &AtomicU64::new(1),
            || "end".into(),
            |buf, first| {
                requests.push((first, size_of_val(buf)));
                assert!(requests.len() <= 3);
                match requests.len() {
                    1 => Some(index_page(buf, b'x', 9, false)),
                    2 => Some(0),
                    _ => retry,
                }
            },
        )
        .unwrap();
        assert_eq!(requests, [(true, DIR_BUFFER), (false, DIR_BUFFER), (false, 2 * DIR_BUFFER)]);
        assert_eq!(batch.names, b"x");
        assert_eq!(batch.items.len(), 1);
        assert_eq!(batch.items[0].0, 9);
    }
}

#[test]
fn malformed_listings_are_skipped_in_walks_and_journal_updates() {
    let root = FsPath::parse(r"C:\tree").unwrap();
    let folders = || Batch { parent: 1, names: b"abc".to_vec(), items: vec![(2, 1, 0, 0, attr::DIR), (3, 2, 0, 0, attr::DIR), (4, 3, 0, 0, attr::DIR)] };
    let read = |id| {
        assert!((2..=4).contains(&id), "unexpected descent into {id}");
        list_pages(
            &mut Vec::new(),
            id,
            &AtomicU64::new(1),
            || format!("directory {id}"),
            |buf, first| {
                if first {
                    Some(index_page(buf, b'x', id + 10, id == 3))
                } else {
                    (id == 3).then_some(1)
                }
            },
        )
    };
    for journal in [false, true] {
        let mut index = VolumeIndex::new("x", root.display().as_bytes(), b'\\');
        index.upsert(&IndexRecord { id: 1, parent: 1, name: b".", size: 0, modified: 0, attrs: attr::DIR });
        if journal {
            folders().feed(&mut index);
            index.commit();
            relist(Touched { dirs: vec![2, 3, 4], ..Default::default() }, &mut index, read);
        } else {
            walk_with(&root, 1, &mut index, Throttle::fixed(1), |job| if job.id == 1 { Some(folders()) } else { read(job.id) });
        }
        index.commit();
        assert_eq!(paths(&index), [r"C:\tree\a", r"C:\tree\a\x", r"C:\tree\b", r"C:\tree\c", r"C:\tree\c\x"]);
        assert!(index.lookup(13).is_none());
    }
}
