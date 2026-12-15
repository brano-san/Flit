#[path = "../../../tools/measure/allocations.rs"]
mod allocations;

use flit_core::attr;
use flit_search::index::{IndexRecord, IndexSink, Order, VolumeIndex};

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
fn full_rewrite_needs_no_insertion_points() {
    const N: u64 = 65_536;
    let mut v = files(N);
    for i in 0..N {
        let name = format!("file{:05}.txt", N - 1 - i);
        v.upsert(&IndexRecord { id: i + 2, parent: 1, name: name.as_bytes(), size: i, modified: 0, attrs: 0 });
    }
    let (_, bytes) = allocations::count(|| v.commit());
    assert!(v.perms[Order::Name as usize].iter().copied().eq((1..=N as u32).rev()));
    assert!(bytes < N as usize * (2 * size_of::<u32>() + 2 * size_of::<usize>() + size_of::<usize>() / 2), "{bytes}");
}
