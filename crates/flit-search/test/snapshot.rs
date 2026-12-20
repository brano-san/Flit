use super::*;
use crate::index::Order;

thread_local! {
    pub(super) static PROBE_BYTES: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

#[test]
#[ignore]
fn snapshot_probe_io() {
    let mut v = sample();
    for k in 0..300_000 {
        let name = format!("Report{k:06}.txt");
        v.upsert(&IndexRecord { id: k + 100, parent: 10, name: name.as_bytes(), size: k, modified: 8, attrs: 0 });
    }
    v.commit();
    let mut bytes = Vec::new();
    try_save(&v, Default::default(), &mut bytes).unwrap();
    assert_eq!(bytes.len(), 16_200_245);
    let hash = fnv1a(&bytes);
    assert_eq!(hash, 16_300_370_399_143_449_842);
    PROBE_BYTES.set(Some(0));
    let (loaded, cp) = load(&bytes).unwrap();
    let initialized = PROBE_BYTES.take().unwrap();
    let mut saved = Vec::new();
    try_save(&loaded, cp, &mut saved).unwrap();
    assert!(bytes == saved);
    assert!(initialized > 0 && initialized < bytes.len());
    println!("snapshot len={} hash={hash} initialized={initialized}", bytes.len());
}

fn sample() -> VolumeIndex {
    let mut v = VolumeIndex::new("C:", br"C:\", b'\\');
    v.upsert(&IndexRecord { id: 5, parent: 5, name: b".", size: 0, modified: 0, attrs: attr::DIR });
    v.upsert(&IndexRecord { id: 10, parent: 5, name: "Документы".as_bytes(), size: 0, modified: 3, attrs: attr::DIR | attr::HIDDEN });
    v.upsert(&IndexRecord { id: 11, parent: 10, name: b"report.pdf", size: 12345, modified: 7, attrs: attr::READONLY });
    v.upsert(&IndexRecord { id: 12, parent: 5, name: b"gone.txt", size: 1, modified: 1, attrs: 0 });
    v.upsert(&IndexRecord { id: 13, parent: 99, name: b"orphan.txt", size: 2, modified: 2, attrs: 0 });
    v.commit();
    v.remove(12);
    v.commit();
    v
}

fn rows(v: &VolumeIndex) -> Vec<(String, u64, i64, u32)> {
    let mut v = v.clone();
    v.build_order(Order::Path);
    v.perms[Order::Path as usize]
        .iter()
        .map(|&i| {
            let mut p = Vec::new();
            v.path_into(i, false, &mut Vec::new(), &mut p);
            (String::from_utf8(p).unwrap(), v.sizes[i as usize], v.modified[i as usize], v.attrs[i as usize].bits() & KEPT_ATTRS)
        })
        .collect()
}

#[test]
fn snapshots_round_trip_with_their_checkpoint() {
    let v = sample();
    let cp = Checkpoint { journal: 0x01D9_0000_1234, next: 987_654 };
    let mut buf = Vec::new();
    try_save(&v, cp, &mut buf).unwrap();
    let (back, got) = load(&buf).unwrap();
    assert_eq!(got, cp);
    assert_eq!((back.id.as_str(), back.root.as_slice(), back.sep), ("C:", br"C:\".as_slice(), b'\\'));
    assert_eq!(back.live(), v.live());
    assert_eq!(rows(&back), rows(&v));
    assert!(back.lookup(12).is_none());
    assert!(rows(&back).iter().any(|r| r.0 == r"C:\Документы\report.pdf" && r.1 == 12345));
    assert_eq!(file_name("C:"), file_name("C:"));
    assert_ne!(file_name("C:"), file_name("D:"));
    assert!(file_name(r"D:\some\walk root").ends_with(".idx"));
}

#[test]
fn oversized_snapshot_headers_fail_before_writing() {
    let limit = "x".repeat(u16::MAX as usize);
    let too_long = format!("{limit}y");
    for (id, root) in [(&too_long[..], b"/".as_slice()), ("disk", too_long.as_bytes())] {
        let mut out = Vec::new();
        let result = save_to(&VolumeIndex::new(id, root, b'/'), Checkpoint::default(), &mut out);
        assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::InvalidInput));
        assert!(out.is_empty());
    }
    let saved = save_to(&VolumeIndex::new(&limit, limit.as_bytes(), b'/'), Checkpoint::default(), Vec::new()).unwrap();
    let (volume, _) = load(&saved).unwrap();
    assert_eq!(volume.id, limit);
    assert_eq!(volume.root, limit.as_bytes());
}

#[test]
fn impossible_record_counts_are_rejected_before_reserving_columns() {
    let mut header = vec![0; HEADER_FIXED - 8];
    header.extend_from_slice(&1u64.to_le_bytes());
    let mut stream = Stream::new(&header[..], header.len() as u64);
    stream.take(12).unwrap();
    let mut cols = FreshColumns { ids: vec![], parents: vec![], sizes: vec![], modified: vec![], attrs: vec![] };
    assert!(scan_table(&mut stream, header.len() as u64, &mut cols, &mut Vec::new()).is_err());
    assert_eq!(cols.ids.capacity(), 0);
}

#[test]
fn damaged_snapshots_are_refused() {
    let mut buf = Vec::new();
    try_save(&sample(), Checkpoint::default(), &mut buf).unwrap();
    let mut flipped = buf.clone();
    flipped[40] ^= 1;
    assert!(load(&flipped).err().unwrap().contains("checksum"));
    assert!(load(&buf[..buf.len() - 1]).is_err());
    assert!(load(&buf[..10]).is_err());
    assert!(load(b"").is_err());
    let mut foreign = buf.clone();
    foreign[0] = b'X';
    assert!(load(&foreign).err().unwrap().contains("not a Flit"));
    let mut lying = Vec::new();
    lying.extend_from_slice(MAGIC);
    lying.extend_from_slice(&VERSION.to_le_bytes());
    lying.extend_from_slice(&[0; 16]);
    for field in [&b"C:"[..], br"C:\"] {
        lying.extend_from_slice(&(field.len() as u16).to_le_bytes());
        lying.extend_from_slice(field);
    }
    lying.push(b'\\');
    lying.extend_from_slice(&u64::MAX.to_le_bytes());
    let sum = checksum(VERSION, &lying);
    lying.extend_from_slice(&sum.to_le_bytes());
    assert!(load(&lying).err().unwrap().contains("impossible"));
}

#[test]
fn version_one_snapshots_with_the_old_checksum_still_load() {
    let mut buf = Vec::new();
    try_save(&sample(), Checkpoint { journal: 7, next: 9 }, &mut buf).unwrap();
    let mut old = buf[..buf.len() - 8].to_vec();
    old[8..12].copy_from_slice(&1u32.to_le_bytes());
    let sum = fnv1a(&old);
    old.extend_from_slice(&sum.to_le_bytes());
    let (v, cp) = load(&old).unwrap();
    assert_eq!(cp, Checkpoint { journal: 7, next: 9 });
    assert_eq!(rows(&v), rows(&load(&buf).unwrap().0));
    old[20] ^= 1;
    assert!(load(&old).err().unwrap().contains("checksum"));
}

#[test]
fn short_and_interrupted_reads_hash_only_the_bytes_returned() {
    struct Short(io::Cursor<Vec<u8>>, bool);

    impl Read for Short {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.1 = !self.1;
            if self.1 {
                return Err(io::ErrorKind::Interrupted.into());
            }
            buf.fill(0xAA);
            let n = 7.min(buf.len());
            self.0.read(&mut buf[..n])
        }
    }

    impl Seek for Short {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.0.seek(to)
        }
    }

    let mut buf = Vec::new();
    try_save(&sample(), Checkpoint::default(), &mut buf).unwrap();
    let (back, _) = load_from(Short(io::Cursor::new(buf), false), true).unwrap();
    assert_eq!(rows(&back), rows(&sample()));
}

#[test]
fn snapshots_larger_than_one_write_chunk_stream_with_the_same_checksum() {
    let mut v = sample();
    for k in 0..60_000u64 {
        let name = format!("Отчёт {k} {}.txt", "x".repeat((k % 50) as usize));
        v.upsert(&IndexRecord { id: 1000 + k, parent: 10, name: name.as_bytes(), size: k, modified: k as i64, attrs: 0 });
    }
    v.commit();
    let mut buf = Vec::new();
    try_save(&v, Checkpoint { journal: 3, next: 4 }, &mut buf).unwrap();
    assert!(buf.len() > 3 << 20);
    let body = &buf[..buf.len() - 8];
    assert_eq!(buf[buf.len() - 8..], checksum(VERSION, body).to_le_bytes());
    let mut writer = Writes::default();
    save_to(&v, Checkpoint { journal: 3, next: 4 }, &mut writer).unwrap();
    assert_eq!(writer.bytes, buf);
    assert_eq!(writer.calls, (v.live() + 1).div_ceil(BATCH) + 2);
    let mut short = Writes { limit: Some(19), ..Default::default() };
    save_to(&v, Checkpoint { journal: 3, next: 4 }, &mut short).unwrap();
    assert_eq!(short.bytes, buf);
    let (back, cp) = load(&buf).unwrap();
    assert_eq!((cp.journal, cp.next), (3, 4));
    assert_eq!(rows(&back), rows(&v));
    let shared = SharedIndex::new();
    shared.write().volumes.push(v);
    assert_eq!(save_shared_to(&shared, "C:", cp, || Ok(Vec::new())).unwrap().unwrap(), buf);
}

#[test]
fn shared_snapshot_ignores_changes_and_removals_on_other_volumes_between_waves() {
    struct Change<'a>(&'a SharedIndex, Writes);
    impl Write for Change<'_> {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if self.1.calls == 1 {
                let shared = self.0;
                std::thread::scope(|scope| {
                    scope.spawn(|| {
                        shared.remove_volume("B:");
                        let mut engine = shared.write();
                        let other = engine.volume_mut("D:").unwrap();
                        other.upsert(&IndexRecord { id: 1, parent: 1, name: b".", size: 0, modified: 0, attrs: attr::DIR });
                        assert!(other.commit());
                        engine.version += 1;
                    });
                });
            }
            self.1.write(data)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let shared = SharedIndex::new();
    let mut v = sample();
    for k in 0..(16 * BATCH) as u64 {
        v.upsert(&IndexRecord { id: 1000 + k, parent: 10, name: b"item", size: k, modified: 0, attrs: 0 });
    }
    v.commit();
    let cp = Checkpoint::default();
    let expected = save_to(&v, cp, Vec::new()).unwrap();
    shared.write().volumes = vec![VolumeIndex::new("B:", br"B:\", b'\\'), v, VolumeIndex::new("D:", br"D:\", b'\\')];
    let output = save_shared_to(&shared, "C:", cp, || Ok(Change(&shared, Writes::default()))).unwrap().unwrap();
    assert_eq!(output.1.bytes, expected);
}

#[test]
fn shared_snapshot_detects_local_edits_replacements_and_epoch_changes() {
    let shared = SharedIndex::new();
    shared.write().volumes.push(sample());
    let check = |edit: fn(&mut VolumeIndex)| {
        let result = save_shared_to(&shared, "C:", Checkpoint::default(), || {
            edit(&mut shared.write().volumes[0]);
            Ok(Vec::new())
        });
        assert!(matches!(result, Err(SaveError::Changed)));
    };
    check(|v| v.remove(11));
    check(|v| *v = sample());
    check(|v| v.epoch += 1);
}

#[derive(Default)]
struct Writes {
    bytes: Vec<u8>,
    calls: usize,
    limit: Option<usize>,
}

impl Write for Writes {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.calls += 1;
        self.bytes.write(&data[..data.len().min(self.limit.unwrap_or(usize::MAX))])
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn same_index(a: &VolumeIndex, b: &VolumeIndex) {
    assert_eq!((a.len(), a.live()), (b.len(), b.live()));
    assert_eq!(a.ids, b.ids);
    assert_eq!(a.parents, b.parents);
    assert_eq!((&a.names, &a.name_off, &a.name_len), (&b.names, &b.name_off, &b.name_len));
    assert_eq!((&a.lower, &a.lower_off, &a.lower_len), (&b.lower, &b.lower_off, &b.lower_len));
    assert_eq!((&a.seg_start, &a.seg_entry), (&b.seg_start, &b.seg_entry));
    assert_eq!((&a.sizes, &a.modified, &a.attrs), (&b.sizes, &b.modified, &b.attrs));
    assert_eq!((&a.perms, &a.ranks), (&b.perms, &b.ranks));
    for i in 0..a.len() as u32 {
        assert_eq!(a.parent_id(i), b.parent_id(i));
        assert_eq!(a.lookup(a.ids[i as usize]), b.lookup(a.ids[i as usize]));
    }
}

#[test]
fn the_bulk_loader_builds_the_same_index_as_record_by_record_upserts() {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let stems = ["Report", "ДОКУМЕНТ", "ﬁle", "readme.md", "İstanbul", "x", "ǅungla", "Straße"];
    let mut v = VolumeIndex::new("C:", br"C:\", b'\\');
    v.upsert(&IndexRecord { id: 5, parent: 5, name: b".", size: 0, modified: 0, attrs: attr::DIR });
    let n = 70_000u64;
    for k in 0..n {
        let r = rnd();
        let id = 100 + (k * 7919) % n;
        let parent = match r % 50 {
            0 => 5,
            1 => 1_000_000 + r % 7,
            _ => 100 + (r >> 8) % n,
        };
        let long = if r % 997 == 0 { "Ä".repeat(40_000) } else { String::new() };
        let name = format!("{}{}{long}", stems[(r >> 20) as usize % stems.len()], k % 501);
        let attrs = if r % 4 == 0 { attr::DIR | attr::HIDDEN } else { attr::READONLY };
        v.upsert(&IndexRecord { id, parent, name: name.as_bytes(), size: r % 9999, modified: (r % 1000) as i64, attrs });
    }
    v.commit();
    for k in 0..500u64 {
        v.remove(100 + k * 13);
    }
    v.commit();
    let mut bytes = Vec::new();
    try_save(&v, Checkpoint::default(), &mut bytes).unwrap();
    let (mut bulk, _) = load_with(&bytes, true).unwrap();
    let (mut plain, _) = load_with(&bytes, false).unwrap();
    same_index(&bulk, &plain);
    for w in [&mut bulk, &mut plain] {
        w.upsert(&IndexRecord { id: 1_000_003, parent: 5, name: b"Late Parent", size: 0, modified: 0, attrs: attr::DIR });
        w.remove(100 + 77);
        w.commit();
        w.build_order(Order::Size);
        w.build_order(Order::Path);
    }
    same_index(&bulk, &plain);
}

#[test]
fn snapshots_store_entries_in_name_order_so_loading_needs_no_sort() {
    let mut v = sample();
    for k in 0..5_000u64 {
        let name = format!("{} файл {}.txt", ["Zeta", "alpha", "Мир", "beta"][(k % 4) as usize], (k * 7919) % 5_000);
        v.upsert(&IndexRecord { id: 1000 + k, parent: if k % 3 == 0 { 10 } else { 5 }, name: name.as_bytes(), size: k, modified: k as i64, attrs: 0 });
    }
    v.commit();
    let mut first = Vec::new();
    try_save(&v, Checkpoint::default(), &mut first).unwrap();
    let (back, _) = load(&first).unwrap();
    let by_name = &back.perms[Order::Name as usize];
    assert!(by_name.windows(2).all(|w| w[0] < w[1]), "the loaded entries are already in name order");
    assert_eq!(rows(&back), rows(&v));
    let mut second = Vec::new();
    try_save(&back, Checkpoint::default(), &mut second).unwrap();
    assert_eq!(first, second);
    let mut pending = back.clone();
    pending.upsert(&IndexRecord { id: 99_999, parent: 5, name: b"Aardvark.txt", size: 1, modified: 1, attrs: 0 });
    let mut unsorted = Vec::new();
    try_save(&pending, Checkpoint::default(), &mut unsorted).unwrap();
    let (reloaded, _) = load(&unsorted).unwrap();
    assert_eq!(reloaded.live(), back.live() + 1);
}

struct Rewritten {
    first: io::Cursor<Vec<u8>>,
    later: io::Cursor<Vec<u8>>,
    seeks: usize,
}

impl Read for Rewritten {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.seeks <= 2 {
            self.first.read(buf)
        } else {
            self.later.read(buf)
        }
    }
}

impl Seek for Rewritten {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.seeks += 1;
        self.later.seek(to)?;
        self.first.seek(to)
    }
}

#[test]
fn a_snapshot_rewritten_between_the_two_reads_is_refused_without_a_partial_index() {
    let mut buf = Vec::new();
    try_save(&sample(), Checkpoint::default(), &mut buf).unwrap();
    let at = buf.windows(10).position(|w| w == b"report.pdf").unwrap();
    let (whole, _) = load_from(Rewritten { first: io::Cursor::new(buf.clone()), later: io::Cursor::new(buf.clone()), seeks: 0 }, true).unwrap();
    assert_eq!(rows(&whole), rows(&sample()));
    for replacement in [b"REPORT", b"budget"] {
        let mut later = buf.clone();
        later[at..at + 6].copy_from_slice(replacement);
        assert!(load(&later).is_err());
        let error = load_from(Rewritten { first: io::Cursor::new(buf.clone()), later: io::Cursor::new(later), seeks: 0 }, true).err().unwrap();
        assert!(error.contains("changed while loading"), "{error}");
    }
}

#[test]
fn previous_snapshot_survives_an_unrepresentable_header() {
    let mut out = vec![1, 2, 3];
    let id = "x".repeat(u16::MAX as usize + 1);
    let result = try_save(&VolumeIndex::new(&id, b"/", b'/'), Checkpoint::default(), &mut out);
    assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::InvalidInput));
    assert_eq!(out, [1, 2, 3]);
}
