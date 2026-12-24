#[path = "../../../tools/measure/allocations.rs"]
mod allocations;

use flit_core::attr;
use flit_search::engine::Engine;
use flit_search::index::{IndexRecord, IndexSink, Order, VolumeIndex};
use flit_search::proto::{Sort, SortKey};
use flit_search::query::{parse, Clock};
use std::sync::Mutex;

static SERIAL: Mutex<()> = Mutex::new(());

fn files(n: u64) -> VolumeIndex {
    let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
    v.upsert(&IndexRecord { id: 1, parent: 1, name: b".", size: 0, modified: 0, attrs: attr::DIR });
    for i in 0..n {
        let name = format!("file{i:05}.txt");
        v.upsert(&IndexRecord { id: i + 2, parent: 1, name: name.as_bytes(), size: i, modified: 0, attrs: 0 });
    }
    v.commit();
    v
}

#[test]
fn sparse_folder_summaries_do_not_allocate_a_volume_at_the_parent_threshold() -> Result<(), String> {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    const N: u64 = 131_072;
    const PARENTS: u64 = N / 64;
    let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
    v.upsert(&IndexRecord { id: 1, parent: 1, name: b".", size: 0, modified: 0, attrs: attr::DIR });
    let first = 4 + 2 * PARENTS;
    for id in first..=N + 1 {
        let name = if id - first < N / 2 { "wide" } else { "other" };
        v.upsert(&IndexRecord { id, parent: 1, name: name.as_bytes(), size: 0, modified: 0, attrs: 0 });
    }
    for i in 0..=PARENTS {
        let dir = format!("dir{i:04}");
        let name = if i == PARENTS {
            "hit-wide"
        } else if i == PARENTS - 1 {
            "hitA-wide"
        } else {
            "hitAB-wide"
        };
        v.upsert(&IndexRecord { id: 2 + i, parent: 1, name: dir.as_bytes(), size: 0, modified: 0, attrs: attr::DIR });
        v.upsert(&IndexRecord { id: 3 + PARENTS + i, parent: 2 + i, name: name.as_bytes(), size: 0, modified: 0, attrs: 0 });
    }
    v.commit();
    assert_eq!(v.len(), N as usize + 1);
    let engine = Engine { volumes: vec![v], version: 1 };
    for (text, total) in [("hitab", PARENTS - 1), ("hita", PARENTS), ("hit", PARENTS + 1), ("hit*", PARENTS + 1), ("wide", N / 2 + PARENTS + 1)] {
        let query = parse(text, Clock { now: 0, utc_offset_min: 0 })?;
        let rs = engine.search(&query, Sort { key: SortKey::Name, descending: false }, &|| false).unwrap();
        assert_eq!(rs.total, total);
        let (folders, _, bytes, _, _) = allocations::sample(|| engine.result_folders(&rs, &|| false).unwrap());
        assert_eq!(folders.len(), 256);
        assert_eq!(folders[0].1, if text == "wide" { N / 2 } else { 1 });
        assert!(bytes < N as usize * size_of::<u32>(), "{text} requested {bytes} bytes");
    }
    Ok(())
}

#[test]
fn full_rewrite_needs_no_insertion_points() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    const N: u64 = 65_536;
    let mut v = files(N);
    for i in 0..N {
        let name = format!("file{:05}.txt", N - 1 - i);
        v.upsert(&IndexRecord { id: i + 2, parent: 1, name: name.as_bytes(), size: i, modified: 0, attrs: 0 });
    }
    let (_, bytes) = allocations::count(|| v.commit());
    assert!(v.perms[Order::Name as usize].iter().copied().eq((1..=N as u32).rev()));
    assert!(bytes < N as usize * (2 * size_of::<u32>() + 2 * size_of::<usize>() + size_of::<usize>() / 2), "{bytes}");
    v.shrink();
    for i in 0..=N {
        let name = format!("file{i:05}.txt");
        v.upsert(&IndexRecord { id: i + 2, parent: 1, name: name.as_bytes(), size: i, modified: 0, attrs: 0 });
    }
    v.commit();
    let perm = &v.perms[Order::Name as usize];
    assert!(perm.iter().copied().eq(1..=N as u32 + 1));
    assert!(perm.capacity() <= N as usize * 17 / 16 + 1, "{}", perm.capacity());
}

#[test]
fn warm_regex_search_reuses_its_cache_on_short_volumes() -> Result<(), String> {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build().map_err(|e| e.to_string())?;
    pool.install(|| {
        for n in [100_000, 1] {
            let engine = Engine { volumes: vec![files(n)], version: 1 };
            for (text, count) in [(r"regex:^img_\d{3}5", 0), (r"regex:^file\d{4}5", n / 10)] {
                let query = parse(text, Clock { now: 0, utc_offset_min: 0 })?;
                let search = || {
                    let result = engine.search(&query, Sort { key: SortKey::Name, descending: false }, &|| false);
                    assert_eq!(result.map(|rs| rs.total), Some(count));
                };
                search();
                let (calls, bytes) = allocations::count(search);
                assert!(bytes < 8192 + n as usize * 3 && calls < 180, "{n} {text} {calls} {bytes}");
            }
        }
        Ok(())
    })
}

#[test]
fn unchanged_index_status_needs_no_volume_copies() {
    use flit_search::proto::{VolumeInfo, VolumeState};
    use flit_search::session::{Session, SharedIndex};
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let index = SharedIndex::new();
    for letter in 'C'..='J' {
        index.set_volume(VolumeInfo { id: format!("{letter}:"), label: "Data".into(), file_system: "NTFS".into(), files: 1, state: VolumeState::Ready });
    }
    let mut session = Session::new(index, || 0);
    let latest = std::sync::atomic::AtomicU64::new(1);
    let mut sent = 0;
    session.tick(&latest, &mut |_| sent += 1);
    let (calls, bytes) = allocations::count(|| {
        for _ in 0..1000 {
            session.tick(&latest, &mut |_| sent += 1);
        }
    });
    eprintln!("unchanged status calls={calls} bytes={bytes}");
    assert_eq!(sent, 1);
    assert!(calls < 10);
}
