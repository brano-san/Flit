use super::*;
use crate::index::{IndexRecord, IndexSink};
use crate::query::{parse, Clock};
use flit_core::attr;

const DAY: i64 = 86_400 * 10_000_000;

fn clock() -> Clock {
    Clock { now: 400 * DAY, utc_offset_min: 0 }
}

fn put(v: &mut VolumeIndex, id: u64, parent: u64, name: &str, size: u64, age_days: i64, dir: bool) {
    let attrs = if dir { attr::DIR } else { 0 };
    v.upsert(&IndexRecord { id, parent, name: name.as_bytes(), size, modified: (400 - age_days) * DAY, attrs });
}

fn sample() -> Engine {
    let mut c = VolumeIndex::new("C:", b"C:\\", b'\\');
    put(&mut c, 5, 5, ".", 0, 0, true);
    put(&mut c, 10, 5, "Projects", 0, 9, true);
    put(&mut c, 11, 10, "src", 0, 9, true);
    put(&mut c, 12, 11, "main.rs", 1200, 0, false);
    put(&mut c, 13, 11, "Report.TXT", 5 << 20, 1, false);
    put(&mut c, 14, 10, "report-old.txt", 10, 30, false);
    put(&mut c, 15, 5, "notes", 300, 2, false);
    c.commit();
    let mut d = VolumeIndex::new("D:", b"D:\\", b'\\');
    put(&mut d, 5, 5, ".", 0, 0, true);
    put(&mut d, 20, 5, "backup", 0, 3, true);
    put(&mut d, 21, 20, "report.bak", 700, 5, false);
    d.commit();
    ready(Engine { volumes: vec![c, d], version: 1 })
}

fn names(e: &Engine, text: &str, key: SortKey, descending: bool) -> Vec<String> {
    let q = parse(text, clock()).unwrap();
    let mut rs = e.search(&q, Sort { key, descending }, &|| false).unwrap();
    let (batch, dirs) = e.rows(&mut rs, 0, 100);
    assert_eq!(batch.len() as u64, rs.total, "{text}");
    batch
        .entries(true)
        .unwrap()
        .zip(dirs)
        .map(|((n, _), d)| {
            let d = String::from_utf8(d).unwrap();
            let sep = if d.ends_with('\\') { "" } else { "\\" };
            format!("{d}{sep}{}", String::from_utf8_lossy(n))
        })
        .collect()
}

#[test]
fn prefix_search_excludes_pending_removals() {
    let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
    put(&mut v, 1, 1, ".", 0, 0, true);
    put(&mut v, 2, 1, "old.txt", 1, 0, false);
    v.commit();
    v.remove(2);
    let mut e = Engine { volumes: vec![v], version: 1 };
    assert!(names(&e, "old", SortKey::Name, false).is_empty());
    assert!(names(&e, "old*", SortKey::Name, false).is_empty());
    assert_eq!(e.volumes[0].pending(), 1);
    e.volumes[0].commit();
    assert!(names(&e, "old*", SortKey::Name, false).is_empty());
}

#[test]
fn prefix_search_finds_pending_renames_outside_the_old_interval() {
    let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
    put(&mut v, 1, 1, ".", 0, 0, true);
    for (id, name) in [(2, "zzz.txt"), (3, "zzz2.txt"), (4, "zzz3.txt")] {
        put(&mut v, id, 1, name, 1, 0, false);
    }
    v.commit();
    put(&mut v, 4, 1, "new.txt", 1, 0, false);
    let mut e = Engine { volumes: vec![v], version: 1 };
    assert_eq!(names(&e, "new", SortKey::Name, false), [r"C:\new.txt"]);
    assert_eq!(names(&e, "new*", SortKey::Name, false), [r"C:\new.txt"]);
    assert_eq!(names(&e, "zzz*", SortKey::Name, false), [r"C:\zzz.txt", r"C:\zzz2.txt"]);
    assert_eq!(e.volumes[0].pending(), 1);
    e.volumes[0].commit();
    assert_eq!(names(&e, "new*", SortKey::Name, false), [r"C:\new.txt"]);
}

#[test]
fn prefix_search_includes_pending_inserts_in_the_current_order() {
    let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
    put(&mut v, 1, 1, ".", 0, 0, true);
    put(&mut v, 2, 1, "prefix2", 2, 1, false);
    v.commit();
    let mut e = ready(Engine { volumes: vec![v], version: 1 });
    put(&mut e.volumes[0], 3, 1, "prefix1", 1, 2, false);
    for key in [SortKey::Name, SortKey::Modified, SortKey::Size, SortKey::Path] {
        assert_eq!(names(&e, "prefix*", key, false), [r"C:\prefix1", r"C:\prefix2"]);
        assert_eq!(names(&e, "prefix*", key, true), [r"C:\prefix2", r"C:\prefix1"]);
    }
}

#[test]
fn pending_changes_are_visible_to_empty_queries_and_path_scopes() {
    let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
    put(&mut v, 1, 1, ".", 0, 0, true);
    put(&mut v, 2, 1, "zzz", 0, 0, true);
    put(&mut v, 3, 1, "old", 1, 0, false);
    put(&mut v, 4, 2, "file.txt", 1, 0, false);
    v.commit();
    let mut e = ready(Engine { volumes: vec![v], version: 1 });
    let v = &mut e.volumes[0];
    put(v, 2, 1, "aaa", 0, 0, true);
    v.remove(3);
    v.remove(4);
    put(v, 4, 2, "file.txt", 1, 0, false);
    let path = FsPath::parse(r"C:\aaa").unwrap();
    let mut under = parse("file*", clock()).unwrap();
    under.paths.under = Some(path.clone());
    let mut parent = parse("", clock()).unwrap();
    parent.paths.parent = Some(path.clone());
    let mut exclude = parse("file*", clock()).unwrap();
    exclude.paths.exclude.push(path);
    for committed in [false, true] {
        if committed {
            e.volumes[0].commit();
            e.build_order(Order::Path);
        }
        for key in [SortKey::Name, SortKey::Path, SortKey::Size, SortKey::Modified] {
            let sort = Sort { key, descending: false };
            let counts = [&under, &parent, &exclude].map(|q| e.search(q, sort, &|| false).unwrap().total);
            assert_eq!(counts, [1, 1, 0]);
            assert_eq!(names(&e, "", key, false), [r"C:\aaa", r"C:\aaa\file.txt"]);
        }
    }
}

#[test]
fn filters_and_sorts_across_volumes() {
    let e = sample();
    assert_eq!(names(&e, "report", SortKey::Name, false), [r"C:\Projects\report-old.txt", r"D:\backup\report.bak", r"C:\Projects\src\Report.TXT"]);
    assert_eq!(names(&e, "report", SortKey::Size, false), [r"C:\Projects\report-old.txt", r"D:\backup\report.bak", r"C:\Projects\src\Report.TXT"]);
    assert_eq!(names(&e, "report", SortKey::Size, true), [r"C:\Projects\src\Report.TXT", r"D:\backup\report.bak", r"C:\Projects\report-old.txt"]);
    assert_eq!(names(&e, "report", SortKey::Modified, true), [r"C:\Projects\src\Report.TXT", r"D:\backup\report.bak", r"C:\Projects\report-old.txt"]);
    assert_eq!(names(&e, "report", SortKey::Path, false), [r"C:\Projects\report-old.txt", r"C:\Projects\src\Report.TXT", r"D:\backup\report.bak"]);
    assert_eq!(names(&e, "report", SortKey::Path, true), [r"D:\backup\report.bak", r"C:\Projects\src\Report.TXT", r"C:\Projects\report-old.txt"]);
    assert_eq!(names(&e, "", SortKey::Path, false).len(), 8);
    assert_eq!(names(&e, "", SortKey::Path, false)[..2], [r"C:\notes", r"C:\Projects"]);
    assert_eq!(names(&e, "rep !old ext:txt;bak", SortKey::Name, false), [r"D:\backup\report.bak", r"C:\Projects\src\Report.TXT"]);
    assert_eq!(names(&e, "size:>1kb", SortKey::Name, false), [r"C:\Projects\src\main.rs", r"C:\Projects\src\Report.TXT"]);
    assert_eq!(names(&e, "dm:>=2100", SortKey::Name, false).len(), 0);
    assert_eq!(names(&e, "dm:1602", SortKey::Name, false).len(), 8);
    assert_eq!(names(&e, "*.txt", SortKey::Name, false), [r"C:\Projects\report-old.txt", r"C:\Projects\src\Report.TXT"]);
    assert_eq!(names(&e, "path:projects\\src", SortKey::Name, false), [r"C:\Projects\src\main.rs", r"C:\Projects\src\Report.TXT", r"C:\Projects\src"]);
    assert_eq!(names(&e, "src\\m", SortKey::Name, false), [r"C:\Projects\src\main.rs"]);
    assert_eq!(names(&e, "path:regex:^d:.*\\.bak$", SortKey::Name, false), [r"D:\backup\report.bak"]);
    assert!(names(&e, "report tag:Work", SortKey::Name, false).is_empty(), "the index knows no tags");
    assert_eq!(names(&e, "report NOT tag:Work", SortKey::Name, false).len(), 3);
    assert_eq!(names(&e, r"regex:^r\w+\.txt$", SortKey::Name, false), [r"C:\Projects\src\Report.TXT"]);
    assert_eq!(names(&e, "size:>0 notes", SortKey::Name, false), [r"C:\notes"]);
    assert!(names(&e, "ext:", SortKey::Name, false).contains(&r"C:\notes".to_string()));
    assert!(!names(&e, "size:0", SortKey::Name, false).contains(&r"C:\Projects".to_string()), "folders have no size");
}

#[test]
fn w3_review_exclusions_keep_the_permutation_and_filter_by_ancestor_and_exact_file() {
    let e = sample();
    let sort = Sort { key: SortKey::Name, descending: true };
    let mut q = parse("", clock()).unwrap();
    q.paths.exclude = [r"c:\PROJECTS", r"D:\backup\report.bak", r"D:\backup\not-found", r"Q:\"].map(|p| FsPath::parse(p).unwrap()).to_vec();
    let mut set = e.search(&q, sort, &|| false).unwrap();
    assert!(set.streams.iter().all(|s| matches!(s.kind, Kind::Masked { .. })));
    let (batch, _) = e.rows(&mut set, 0, 10);
    assert_eq!(set.total, 2);
    assert_eq!(batch.entries(true).unwrap().map(|(n, _)| n).collect::<Vec<_>>(), [b"notes".as_slice(), b"backup"]);

    q.terms = parse("report", clock()).unwrap().terms;
    q.paths.exclude.pop();
    q.paths.exclude.remove(1);
    let mut set = e.search(&q, sort, &|| false).unwrap();
    let (batch, _) = e.rows(&mut set, 0, 10);
    assert_eq!(batch.entries(true).unwrap().map(|(n, _)| n).collect::<Vec<_>>(), [b"report.bak".as_slice()]);
    q.paths.parent = Some(FsPath::parse(r"d:\BACKUP").unwrap());
    assert_eq!(e.search(&q, sort, &|| false).unwrap().total, 1);
    q.paths.parent = Some(FsPath::parse(r"D:\").unwrap());
    assert_eq!(e.search(&q, sort, &|| false).unwrap().total, 0);

    let mut q = parse("", clock()).unwrap();
    q.paths.exclude = vec![FsPath::parse(r"C:\not-found").unwrap(), FsPath::parse(r"D:\").unwrap()];
    let set = e.search(&q, sort, &|| false).unwrap();
    assert!(matches!(&set.streams[..], [Stream { kind: Kind::Range(bounds), .. }] if *bounds == (0..6)));
    assert_eq!(set.total, 6);
}

#[test]
fn w3_review_indexed_folder_scope_uses_components_on_unix_mounts() {
    let mut v = VolumeIndex::new("/mnt/data", b"/mnt/data", b'/');
    put(&mut v, 1, 1, ".", 0, 0, true);
    put(&mut v, 2, 1, "Docs", 0, 0, true);
    put(&mut v, 3, 1, "Docs-other", 0, 0, true);
    put(&mut v, 4, 2, "axb", 5, 0, false);
    put(&mut v, 5, 3, "axb", 5, 0, false);
    put(&mut v, 6, 2, "other", 5, 0, false);
    v.commit();
    let e = Engine { volumes: vec![v], version: 1 };
    let mut q = parse("file: < other OR regex:^a.*b$ >", clock()).unwrap();
    let sort = Sort { key: SortKey::Name, descending: false };
    let search = |q: &Query| e.search(q, sort, &|| false).unwrap();
    q.paths.under = Some(FsPath::parse("/mnt/data/Docs").unwrap());
    let mut set = search(&q);
    let (_, dirs) = e.rows(&mut set, 0, 10);
    assert_eq!(dirs, vec![b"/mnt/data/Docs".to_vec(); 2]);
    q.paths.under = Some(FsPath::parse("/mnt/data/docs").unwrap());
    assert_eq!(search(&q).total, 0);
    q.paths.under = Some(FsPath::parse("/mnt").unwrap());
    assert_eq!(search(&q).total, 3);
    q.paths.exclude.push(FsPath::parse("/mnt").unwrap());
    assert_eq!(search(&q).total, 0);
}

#[test]
fn w3_review_child_count_and_empty_share_the_column_until_the_index_changes() {
    use std::sync::atomic::AtomicBool;
    let mut e = sample();
    let cancelled = AtomicBool::new(false);
    assert!(e.volumes[0].child_counts(&|| cancelled.swap(true, Relaxed)).is_none());
    assert_eq!(names(&e, "child-count:2", SortKey::Name, false).len(), 2);
    let cached = e.volumes[0].clone();
    let counts = cached.child_counts(&|| panic!("completed column should be cached")).unwrap();
    assert!(std::sync::Arc::ptr_eq(&e.volumes[0].child_counts(&|| panic!("completed column should be cached")).unwrap(), &counts));
    assert!(names(&e, "empty:true", SortKey::Name, false).is_empty());
    for id in [12, 13] {
        e.volumes[0].remove(id);
    }
    e.volumes[0].commit();
    e.version += 1;
    assert_eq!(names(&e, "empty:true", SortKey::Name, false), [r"C:\Projects\src"]);
    assert_eq!(counts[cached.lookup(11).unwrap() as usize], 2);
    assert_eq!(e.volumes[0].child_counts(&|| false).unwrap()[e.volumes[0].lookup(11).unwrap() as usize], 0);
}

#[test]
fn dates_filter_on_modified_time() {
    let e = sample();
    let mut c = clock();
    c.now += DAY / 2;
    let q = parse("dm:today", c).unwrap();
    let mut rs = e.search(&q, Sort { key: SortKey::Name, descending: false }, &|| false).unwrap();
    let (batch, _) = e.rows(&mut rs, 0, 10);
    let got: Vec<&[u8]> = batch.entries(true).unwrap().map(|(n, _)| n).collect();
    assert_eq!(got, [b"main.rs".as_slice()]);
}

#[test]
fn rows_carry_metadata_and_respect_the_window() {
    let e = sample();
    let q = parse("", clock()).unwrap();
    let mut rs = e.search(&q, Sort { key: SortKey::Size, descending: true }, &|| false).unwrap();
    assert_eq!(rs.total, 8);
    let (batch, dirs) = e.rows(&mut rs, 0, 1);
    let (name, meta) = batch.entries(true).unwrap().next().unwrap();
    assert_eq!((name, meta.size, meta.attrs), (b"Report.TXT".as_slice(), 5 << 20, 0));
    assert_eq!(dirs, [br"C:\Projects\src".to_vec()]);
    let (batch, _) = e.rows(&mut rs, 6, 100);
    assert_eq!(batch.len(), 2);
    assert!(batch.entries(true).unwrap().all(|(_, m)| m.attrs == attr::DIR));
    assert!(e.rows(&mut rs, 8, 100).0.is_empty());
    assert!(e.rows(&mut rs, 50, 40).0.is_empty());
}

#[test]
fn cancelled_search_returns_nothing() {
    let e = sample();
    for text in ["report", "rep*", "path:src", "ext:rs;h", "regex:^rep"] {
        let q = parse(text, clock()).unwrap();
        assert!(e.search(&q, Sort { key: SortKey::Name, descending: false }, &|| true).is_none());
    }
}

#[test]
fn single_volume_pages_can_be_read_out_of_order() {
    let mut e = sample();
    e.volumes.pop();
    for text in ["", "report"] {
        for key in [SortKey::Name, SortKey::Path, SortKey::Size, SortKey::Modified] {
            for descending in [false, true] {
                let q = parse(text, clock()).unwrap();
                let sort = Sort { key, descending };
                let mut rs = e.search(&q, sort, &|| false).unwrap();
                let mut expected = e.search(&q, sort, &|| false).unwrap();
                expected.ensure(&e, rs.total as usize);
                for (from, to) in [(rs.total - 1, u64::MAX), (0, 1)] {
                    let (batch, dirs) = e.rows(&mut rs, from, to);
                    let (name, _) = batch.entries(true).unwrap().next().unwrap();
                    let (vol, index) = expected.rows[from as usize];
                    let v = &e.volumes[vol as usize];
                    let mut dir = Vec::new();
                    v.dir_into(index, &mut Vec::new(), &mut dir);
                    assert_eq!(name, v.name(index));
                    assert_eq!(dirs, [dir]);
                }
                assert_eq!(rs.materialized(), 1);
            }
        }
    }
}

#[test]
fn summaries_are_independent_of_storage_order_and_respect_visibility_and_cancellation() {
    let mut engine = sample();
    let v = &mut engine.volumes[0];
    v.remove(15);
    v.commit();
    let sort = Sort { key: SortKey::Size, descending: true };
    for filtered in [false, true] {
        let mut results = engine.search(&parse("", clock()).unwrap(), sort, &|| false).unwrap();
        let mut explicit = engine.search(&parse("", clock()).unwrap(), sort, &|| false).unwrap();
        for (stream, list) in results.streams.iter_mut().zip(&mut explicit.streams) {
            let volume = &engine.volumes[stream.vol];
            let mut ids = volume.perms[Order::Size as usize].clone();
            if filtered {
                ids.retain(|i| i % 2 == 0);
                let mut bits = vec![0; volume.len().div_ceil(64)];
                for &i in &ids {
                    bits[i as usize / 64] |= 1 << (i % 64);
                }
                stream.kind = Kind::Masked { bits: bits.into_boxed_slice(), matches: ids.len() };
            }
            list.kind = Kind::List(ids);
        }
        assert_eq!(engine.result_folders(&results, &|| false), engine.result_folders(&explicit, &|| false));
        assert_eq!(engine.result_facets(&results, 180, &|| false), engine.result_facets(&explicit, 180, &|| false));
        assert!(engine.result_folders(&results, &|| true).is_none());
        assert!(engine.result_facets(&results, 180, &|| true).is_none());
    }
}

#[test]
fn parallel_facets_merge_before_truncating_and_stop_on_cancellation() {
    let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
    put(&mut v, 5, 5, ".", 0, 0, true);
    for k in 0..2 * SMALL {
        let name = match k % 7 {
            0 => "folder.doc".to_owned(),
            1 => "name.ДОК".to_owned(),
            2 => "name.txt".to_owned(),
            _ => format!("name.ext{}", k % 223),
        };
        put(&mut v, 100 + k as u64, 5, &name, 1 << (k % 40), (k % 1600) as i64 - 1000, k % 7 == 0);
    }
    v.remove(101);
    v.commit();
    let mut engine = Engine { volumes: vec![v], version: 1 };
    engine.build_order(Order::Size);
    let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build().unwrap();
    let v = &engine.volumes[0];
    for text in ["", "name"] {
        let query = parse(text, clock()).unwrap();
        let rs = engine.search(&query, Sort { key: SortKey::Size, descending: true }, &|| false).unwrap();
        let mut counts = FacetCounts::default();
        for &i in &v.perms[Order::Name as usize] {
            if text.is_empty() || v.name(i).starts_with(b"name") {
                let k = i as usize;
                counts.add(v.name(i), Meta { size: v.sizes[k], modified: v.modified[k], attrs: v.attrs[k].bits(), created: 0 }, -60);
            }
        }
        let expected = counts.finish();
        assert_eq!(expected.extensions.len(), 128);
        assert_eq!(pool.install(|| engine.result_facets(&rs, -60, &|| false)), Some(expected));
        let checks = AtomicU64::new(0);
        assert!(pool.install(|| engine.result_facets(&rs, -60, &|| checks.fetch_add(1, Relaxed) >= 3)).is_none());
    }
}

#[test]
fn dense_folder_counts_preserve_orphans_and_ties_across_volumes() {
    let mut engine = Engine::default();
    for drive in ["D:", "C:"] {
        let mut v = VolumeIndex::new(drive, format!("{drive}\\").as_bytes(), b'\\');
        put(&mut v, 5, 5, ".", 0, 0, true);
        for id in 100..1400 {
            put(&mut v, id, 5, &format!("dir{id:04}"), 0, 0, true);
            put(&mut v, id + 2000, id, "match", 0, 0, false);
        }
        for id in 5000..5003 {
            put(&mut v, id, 9999, "match", 0, 0, false);
        }
        for id in 6000..6200 {
            put(&mut v, id, 1399, "match", 0, 0, false);
        }
        v.commit();
        engine.volumes.push(v);
    }
    let rs = engine.search(&parse("match", clock()).unwrap(), Sort { key: SortKey::Name, descending: false }, &|| false).unwrap();
    let result = engine.result_folders(&rs, &|| false).unwrap();
    assert_eq!(result.len(), 256);
    assert_eq!(result[..4], [(br"C:\dir1399".to_vec(), 201), (br"D:\dir1399".to_vec(), 201), (br"C:\".to_vec(), 3), (br"D:\".to_vec(), 3)]);
    assert_eq!(result[4..], (100..352).map(|id| (format!(r"D:\dir{id:04}").into_bytes(), 1)).collect::<Vec<_>>());
}

#[test]
fn folder_summary_keeps_only_the_highest_counts_and_earliest_ties() {
    let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
    put(&mut v, 5, 5, ".", 0, 0, true);
    for k in 0..260 {
        let id = 100 + k;
        put(&mut v, id, 5, &format!("dir{k:03}"), 0, 0, true);
        put(&mut v, id + 1000, id, "one", 0, 0, false);
    }
    put(&mut v, 2000, 359, "two", 0, 0, false);
    v.commit();
    let e = Engine { volumes: vec![v], version: 1 };
    let q = parse("", clock()).unwrap();
    let rs = e.search(&q, Sort { key: SortKey::Name, descending: false }, &|| false).unwrap();
    let got = e.result_folders(&rs, &|| false).unwrap();
    assert_eq!(got.len(), 256);
    assert_eq!(got[0], (br"C:\".to_vec(), 260));
    assert_eq!(got[1], (br"C:\dir259".to_vec(), 2));
    assert_eq!(got[2..], (0..254).map(|k| (format!(r"C:\dir{k:03}").into_bytes(), 1)).collect::<Vec<_>>());
}

#[test]
fn large_result_sets_walk_the_permutation() {
    let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
    put(&mut v, 5, 5, ".", 0, 0, true);
    let n = SMALL as u64 + 5000;
    for k in 0..n {
        put(&mut v, 100 + k, 5, &format!("item{}", (k * 7919) % n), k % 1000, 0, false);
    }
    put(&mut v, 99, 5, "other", 0, 0, false);
    v.commit();
    let e = ready(Engine { volumes: vec![v], version: 1 });
    let q = parse("item", clock()).unwrap();
    for key in [SortKey::Name, SortKey::Size] {
        for descending in [false, true] {
            let mut rs = e.search(&q, Sort { key, descending }, &|| false).unwrap();
            assert_eq!(rs.total, n);
            let mut seen = Vec::new();
            let mut from = 0;
            while from < n {
                let (batch, _) = e.rows(&mut rs, from, from + MAX_ROWS);
                from += batch.len() as u64;
                seen.extend(batch.entries(true).unwrap().map(|(name, m)| (name.to_vec(), m.size)));
            }
            assert_eq!(seen.len() as u64, n);
            let mut sorted = seen.clone();
            match key {
                SortKey::Size => sorted.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0))),
                _ => sorted.sort(),
            }
            if descending {
                sorted.reverse();
            }
            assert_eq!(seen, sorted, "{key:?} {descending}");
        }
    }
}

struct Deny(&'static str);

impl Visibility for Deny {
    fn can_list(&self, v: &VolumeIndex, dir: u32) -> bool {
        dir == crate::index::NONE || v.name(dir) != self.0.as_bytes()
    }
}

#[test]
fn ordered_ranges_match_full_scans_for_pages_and_summaries() {
    let mut engine = sample();
    for v in &mut engine.volumes {
        put(v, 100, 5, "Отчёт-1.txt", 1, 0, false);
        put(v, 101, 5, "отчёт-2.txt", 2, 0, false);
        put(v, 102, 5, "ОТЧЁТ-3.txt", 3, 0, false);
        put(v, 103, 5, "отчётный.doc", 4, 0, false);
        v.commit();
        v.remove(101);
        v.commit();
    }
    engine.build_order(Order::Modified);
    for volumes in [2, 1] {
        engine.volumes.truncate(volumes);
        for (text, key) in [
            ("report*", SortKey::Name),
            ("main*", SortKey::Name),
            ("absent*", SortKey::Name),
            ("ОТЧёт-*", SortKey::Name),
            ("отчёт*", SortKey::Name),
            ("dm:today", SortKey::Modified),
            ("dm:week", SortKey::Modified),
            ("dm:1601..1602", SortKey::Modified),
            ("dm:2024..2020", SortKey::Modified),
        ] {
            let query = parse(text, clock()).unwrap();
            let full_scan = Query { terms: vec![crate::query::Term { negate: false, filter: Filter::Any(vec![query.clone()]) }], ..Default::default() };
            assert!(full_scan.driver().is_none());
            for descending in [false, true] {
                let sort = Sort { key, descending };
                let mut actual = engine.search(&query, sort, &|| false).unwrap();
                let mut reference = engine.search_as(&full_scan, sort, Some(&Deny("nothing")), &|| false).unwrap();
                assert!(actual.streams.iter().all(|s| matches!(s.kind, Kind::Range(_))));
                assert_eq!(actual.total, reference.total, "{text}");
                if text == "ОТЧёт-*" {
                    assert_eq!(actual.total, 2 * volumes as u64);
                }
                for from in [actual.total.saturating_sub(1), 0, 1] {
                    assert_eq!(engine.rows(&mut actual, from, from + 2), engine.rows(&mut reference, from, from + 2), "{text}");
                }
                assert_eq!(engine.result_facets(&actual, 60, &|| false), engine.result_facets(&reference, 60, &|| false));
                assert_eq!(engine.result_folders(&actual, &|| false), engine.result_folders(&reference, &|| false));
                if volumes == 1 {
                    assert!(actual.materialized() <= 1);
                }
            }
        }
    }
}

#[test]
fn visibility_hides_entries_of_unlistable_folders() {
    let e = sample();
    let sort = Sort { key: SortKey::Name, descending: false };
    let deny = Deny("src");
    for text in ["report*", "rep*txt", "r?port*", "report* !ext:zip"] {
        let q = parse(text, clock()).unwrap();
        let mut rs = e.search_as(&q, sort, Some(&deny), &|| false).unwrap();
        let (batch, _) = e.rows(&mut rs, 0, 10);
        assert!(batch.entries(true).unwrap().all(|(name, _)| name != b"Report.TXT"));
    }
    let q = parse("report", clock()).unwrap();
    let mut rs = e.search_as(&q, sort, Some(&deny), &|| false).unwrap();
    assert_eq!(rs.total, 2, "Report.TXT lives in the hidden folder");
    let (batch, _) = e.rows(&mut rs, 0, 10);
    let got: Vec<Vec<u8>> = batch.entries(true).unwrap().map(|(n, _)| n.to_vec()).collect();
    assert_eq!(got, [b"report-old.txt".to_vec(), b"report.bak".to_vec()]);
    let all = parse("", clock()).unwrap();
    let everything = e.search(&all, sort, &|| false).unwrap().total;
    let visible = e.search_as(&all, sort, Some(&deny), &|| false).unwrap().total;
    assert_eq!((everything, visible), (8, 6), "the empty query is filtered too");
    assert_eq!(e.search_as(&all, sort, Some(&Deny("nothing")), &|| false).unwrap().total, everything);
}

#[test]
#[cfg_attr(debug_assertions, ignore)]
fn bench_folder_scoped_queries_and_groups() {
    let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
    put(&mut v, 5, 5, ".", 0, 0, true);
    let (tops, subs, files) = (100u64, 100u64, 100u64);
    for t in 0..tops {
        put(&mut v, 10 + t, 5, &format!("top {t}"), 0, 1, true);
        for s in 0..subs {
            let sid = 1_000 + t * subs + s;
            put(&mut v, sid, 10 + t, &format!("sub {s}"), 0, 1, true);
            for f in 0..files {
                let name = if f % 25 == 0 { format!("report {f}.txt") } else { format!("file {f}.dat") };
                put(&mut v, 10_000_000 + sid * files + f, sid, &name, f, 1, false);
            }
        }
    }
    v.commit();
    let e = ready(Engine { volumes: vec![v], version: 1 });
    let ms = |t: std::time::Instant| t.elapsed().as_secs_f64() * 1e3;
    let median = |text: &str, key: SortKey| {
        let q = parse(text, clock()).unwrap();
        let mut times = Vec::new();
        let mut total = 0;
        for _ in 0..7 {
            let t = std::time::Instant::now();
            let mut rs = e.search(&q, Sort { key, descending: false }, &|| false).unwrap();
            let _ = e.rows(&mut rs, 0, 64);
            total = rs.total;
            times.push(ms(t));
        }
        times.sort_by(f64::total_cmp);
        (total, times[3])
    };
    eprintln!("BENCH synthetic index of {} entries", e.total());
    for text in ["report", r#"report path:"C:\top 42\""#, r#"path:"C:\top 42\""#, r#"path:"C:\top 42\sub 7\""#] {
        let (total, t) = median(text, SortKey::Name);
        eprintln!("BENCH {text:?}: {total} results, query and first page {t:.1} ms");
        assert!(t < 20.0, "{text:?} took {t:.1} ms");
    }
    let q = parse(r#"path:"C:\top 42\""#, clock()).unwrap();
    let mut rs = e.search(&q, Sort { key: SortKey::Path, descending: false }, &|| false).unwrap();
    let t = std::time::Instant::now();
    let starts = e.groups(&mut rs).unwrap();
    eprintln!("BENCH folder groups of {} results: {} groups in {:.1} ms", rs.total, starts.len(), ms(t));
    assert!(ms(t) < 10.0, "groups took {:.1} ms", ms(t));
}

#[test]
fn every_scan_path_agrees_with_the_plain_matcher() {
    let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
    put(&mut v, 5, 5, ".", 0, 0, true);
    let stems = ["report", "Report-1", "rep", ".rs", "a.", "noext", "x.tar.gz", "main.rs", "lib.RS", "Документ", "img_0042.jpg", "h"];
    let n = SMALL as u64 + 3000;
    for k in 0..n {
        let name = format!("{}{}{}", stems[(k % 12) as usize], k % 97, if k % 5 == 0 { ".h" } else { "" });
        put(&mut v, 100 + k, 5, &name, (k * 7919) % 5000, (k % 50) as i64, k % 11 == 0);
    }
    v.commit();
    let e = ready(Engine { volumes: vec![v], version: 1 });
    let v = &e.volumes[0];
    for text in [".", "r", "rep", "report-1", "докум", "ext:rs;h", "ext:", "ext:gz", "!ext:h", "size:>1k", "!size:<2k", "!dm:today", "rep size:<3k", "*.jpg", "img* !size:>4k", "ДОК*", "img_0042.jpg12*.h", "rep*", "missing*", "!rep*", "regex:^rep\\d"] {
        let q = parse(text, clock()).unwrap();
        let expected: Vec<u32> = (0..v.len() as u32)
            .filter(|&i| v.listed(i))
            .filter(|&i| {
                let plain = crate::query::Plain { name: v.name(i), lower_name: v.lower_name(i), path: b"", lower_path: b"", size: v.sizes[i as usize], modified: v.modified[i as usize], dir: v.is_dir(i) };
                q.matches(&plain, &|_| false)
            })
            .collect();
        for key in [SortKey::Name, SortKey::Size] {
            for descending in [false, true] {
                let mut rs = e.search(&q, Sort { key, descending }, &|| false).unwrap();
                assert_eq!(rs.total, expected.len() as u64, "{text}");
                rs.ensure(&e, expected.len());
                let mut got: Vec<u32> = rs.rows.iter().map(|&(_, i)| i).collect();
                let rank = &v.ranks[order_of(key) as usize];
                assert!(got.windows(2).all(|w| (rank[w[0] as usize] < rank[w[1] as usize]) != descending), "{text} {key:?} {descending} order");
                got.sort_unstable();
                assert_eq!(got, expected, "{text} {key:?} {descending}");
            }
        }
    }
}

#[test]
fn path_text_terms_agree_with_matching_the_whole_path() {
    let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
    put(&mut v, 5, 5, ".", 0, 0, true);
    let words = ["src", "Ab", "b", "srcab", "x", "Документ", "a b"];
    let mut id = 10u64;
    let mut dirs = vec![5u64];
    for k in 0..400u64 {
        let parent = dirs[(k * 7919 % dirs.len() as u64) as usize];
        let dir = k % 3 != 2;
        put(&mut v, id, parent, words[(k % 7) as usize], k, 1, dir);
        if dir {
            dirs.push(id);
        }
        id += 1;
    }
    put(&mut v, id, 99_999, "orphan src", 0, 1, false);
    v.commit();
    let e = ready(Engine { volumes: vec![v], version: 1 });
    let v = &e.volumes[0];
    for text in [
        "path:src",
        "path:c:",
        "path:документ",
        "path:c:\\src",
        "path:\\ab\\",
        "path:b\\s",
        "path:rcab\\x",
        "!path:src",
        "path:документ\\a",
        "path:a b\\b",
        "path:\\",
        "path:c:\\",
        "path:src path:\\x",
        "path:zzz",
        "path:ab\\b\\src",
        "path:\\b",
        "path:c:\\ab\\",
        "!path:b\\",
        "path:src\\",
    ] {
        let q = parse(text, clock()).unwrap();
        let expected: Vec<u32> = (0..v.len() as u32)
            .filter(|&i| v.listed(i))
            .filter(|&i| {
                let (mut path, mut lower_path) = (Vec::new(), Vec::new());
                v.path_into(i, false, &mut Vec::new(), &mut path);
                v.path_into(i, true, &mut Vec::new(), &mut lower_path);
                let plain = crate::query::Plain { name: v.name(i), lower_name: v.lower_name(i), path: &path, lower_path: &lower_path, size: v.sizes[i as usize], modified: v.modified[i as usize], dir: v.is_dir(i) };
                q.matches(&plain, &|_| false)
            })
            .collect();
        let mut rs = e.search(&q, Sort { key: SortKey::Name, descending: false }, &|| false).unwrap();
        rs.ensure(&e, expected.len());
        let mut got: Vec<u32> = rs.rows.iter().map(|&(_, i)| i).collect();
        got.sort_unstable();
        assert_eq!(got, expected, "{text}");
    }
}

fn ready(mut e: Engine) -> Engine {
    for order in [Order::Size, Order::Modified, Order::Path] {
        e.build_order(order);
    }
    e
}

#[test]
fn name_scans_agree_with_the_plain_matcher_through_renames_removals_and_compaction() {
    let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
    put(&mut v, 5, 5, ".", 0, 0, true);
    let long = "padding".repeat(50);
    for k in 0..6000u64 {
        put(&mut v, 100 + k, 5, &format!("{long} report {k}"), k, 0, false);
    }
    v.commit();
    assert!(v.seg_start.is_empty());
    let check = |v: &VolumeIndex, stage: &str| {
        let e = ready(Engine { volumes: vec![v.clone()], version: 1 });
        for text in ["report", "renamed", "port 1", "padding"] {
            let q = parse(text, clock()).unwrap();
            let expected: Vec<u32> = (0..v.len() as u32)
                .filter(|&i| v.listed(i))
                .filter(|&i| {
                    let plain = crate::query::Plain { name: v.name(i), lower_name: v.lower_name(i), path: b"", lower_path: b"", size: v.sizes[i as usize], modified: v.modified[i as usize], dir: v.is_dir(i) };
                    q.matches(&plain, &|_| false)
                })
                .collect();
            let mut rs = e.search(&q, Sort { key: SortKey::Name, descending: false }, &|| false).unwrap();
            rs.ensure(&e, expected.len());
            let mut got: Vec<u32> = rs.rows.iter().map(|&(_, i)| i).collect();
            got.sort_unstable();
            assert_eq!(got, expected, "{stage} {text}");
        }
    };
    check(&v, "fresh");
    for k in (0..6000u64).step_by(7) {
        put(&mut v, 100 + k, 5, &format!("renamed {k}"), k, 0, false);
    }
    v.commit();
    assert!(!v.seg_start.is_empty());
    check(&v, "renamed");
    put(&mut v, 9001, 5, "report after renames", 1, 0, false);
    put(&mut v, 100 + 14, 5, "renamed twice", 1, 0, false);
    v.commit();
    assert_eq!(v.seg_entry.len(), 6000usize.div_ceil(7) + 2, "only segments after the first rename store their entry");
    check(&v, "renamed again");
    for k in (0..6000u64).filter(|k| k % 3 != 0) {
        v.remove(100 + k);
    }
    v.commit();
    assert!(v.seg_start.is_empty(), "removing most names compacts the buffer");
    check(&v, "compacted");
    put(&mut v, 9000, 5, "report appended", 1, 0, false);
    v.commit();
    assert!(v.seg_start.is_empty(), "a new entry keeps the implicit layout");
    check(&v, "appended");
}

#[test]
fn child_counts_include_uncommitted_moves_and_do_not_leak_into_clones() {
    let mut e = sample();
    let original = e.clone();
    assert!(names(&e, "empty:true", SortKey::Name, false).is_empty());
    put(&mut e.volumes[0], 12, 10, "main.rs", 1200, 0, false);
    assert_eq!(names(&e, "child-count:3", SortKey::Name, false), [r"C:\Projects"]);
    e.volumes[0].remove(13);
    assert_eq!(names(&e, "empty:true", SortKey::Name, false), [r"C:\Projects\src"]);
    assert!(names(&original, "empty:true", SortKey::Name, false).is_empty());
    e.volumes[0].commit();
    assert_eq!(names(&e, "empty:true", SortKey::Name, false), [r"C:\Projects\src"]);
}

#[test]
fn path_group_boundaries_match_materialized_rows_in_both_directions() {
    let mut e = sample();
    for volumes in [2, 1] {
        e.volumes.truncate(volumes);
        for text in ["", "report", "r"] {
            for descending in [false, true] {
                let query = parse(text, clock()).unwrap();
                let sort = Sort { key: SortKey::Path, descending };
                let mut rs = e.search(&query, sort, &|| false).unwrap();
                let groups = e.groups(&mut rs).unwrap();
                if volumes == 1 {
                    assert_eq!(rs.materialized(), 1);
                }
                let (_, dirs) = e.rows(&mut rs, 0, MAX_ROWS);
                let mut expected = vec![0];
                expected.extend(dirs.windows(2).enumerate().filter(|(_, w)| w[0] != w[1]).map(|(k, _)| k as u64 + 1));
                assert_eq!(groups, expected, "{volumes}, {text}, {descending}");
                assert_eq!(e.groups(&mut rs).unwrap(), expected);
            }
        }
    }
}

#[test]
fn short_ascii_extensions_merge_with_unicode_and_keep_length_boundaries() {
    let mut left = FacetCounts::default();
    let mut right = FacetCounts::default();
    for name in ["file.K", "file.1234567", "file.12345678", "file."] {
        left.add(name.as_bytes(), Meta::default(), 0);
    }
    for name in ["file.K", "file.1234567", "file.12345678", "file.\0"] {
        right.add(name.as_bytes(), Meta::default(), 0);
    }
    left.merge(right);
    assert_eq!(left.finish().extensions, [("1234567".into(), 2), ("12345678".into(), 2), ("k".into(), 2), ("".into(), 1), ("\0".into(), 1)]);
}

#[test]
fn facets_merge_case_variants_but_keep_invalid_extension_rules() {
    let mut counts = flit_core::query_attrs::FacetCounts::default();
    for name in ["a.ДОК".as_bytes(), "b.док".as_bytes(), b"a.JPG", b"a.Jpg", b"a.", b".jpg", b"x.\xffZ", b"y.\xffz", b"z.a;b", br#"z.a"b"#, b"x.123456789012345678901234567890123"] {
        counts.add(name, flit_core::Meta::default(), 0);
    }
    for _ in 0..2 {
        counts.add(b"folder.jpg", flit_core::Meta { attrs: flit_core::attr::DIR, ..Default::default() }, 0);
    }
    let facets = counts.finish();
    assert_eq!(facets.extensions, [("jpg".into(), 3), ("/".into(), 2), ("док".into(), 2), ("�z".into(), 2), ("".into(), 1)]);
    assert_eq!(facets.sizes[0], 11);
}

#[test]
fn deep_pages_match_forward_merge_and_cancel_without_advancing() {
    let volumes = [("C:", 72000), ("D:", 12000), ("E:", 9000)]
        .into_iter()
        .map(|(id, n)| {
            let mut v = VolumeIndex::new(id, format!("{id}\\").as_bytes(), b'\\');
            put(&mut v, 5, 5, ".", 0, 0, true);
            for k in 0..n {
                let name = if k % 13 == 0 { "omit".to_owned() } else { format!("entry-{}", k % 451) };
                put(&mut v, k + 100, 5, &name, k % 77, (k % 25) as i64, false);
            }
            v.commit();
            v
        })
        .collect();
    let e = ready(Engine { volumes, version: 1 });
    for text in ["", "!omit"] {
        let q = parse(text, clock()).unwrap();
        for key in [SortKey::Name, SortKey::Path, SortKey::Size, SortKey::Modified] {
            for descending in [false, true] {
                let sort = Sort { key, descending };
                let mut actual = e.search(&q, sort, &|| false).unwrap();
                let mut forward = e.search(&q, sort, &|| false).unwrap();
                let n = actual.total;
                forward.ensure(&e, n as usize);
                let calls = std::sync::atomic::AtomicUsize::new(0);
                assert!(e.rows_until(&mut actual, n / 2, n / 2 + 64, &|| calls.fetch_add(1, Relaxed) > 2).is_none());
                assert_eq!(actual.materialized(), 1);
                for start in [n - 64, n / 2, 4095, n - 4097, 6123, n - 1, 0] {
                    assert_eq!(e.rows(&mut actual, start, start + 128), e.rows(&mut forward, start, start + 128), "{sort:?} {text} {start}");
                    assert!(actual.materialized() <= MIN_CHUNK);
                }
            }
        }
    }
}

struct Asked(std::sync::Mutex<Vec<String>>);

impl Visibility for Asked {
    fn can_list(&self, v: &VolumeIndex, dir: u32) -> bool {
        let mut path = Vec::new();
        v.parent_path_into(dir, &mut Vec::new(), &mut path);
        self.0.lock().unwrap().push(String::from_utf8(path).unwrap());
        true
    }
}

#[test]
fn entries_whose_parent_has_not_arrived_are_hidden_from_a_filtered_client_and_never_judged() {
    let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
    put(&mut v, 5, 5, ".", 0, 0, true);
    put(&mut v, 20, 900, "secret.docx", 1, 0, false);
    put(&mut v, 21, 901, "Private", 0, 0, true);
    put(&mut v, 22, 21, "deep.txt", 1, 0, false);
    put(&mut v, 23, 5, "top.txt", 1, 0, false);
    v.commit();
    let mut e = Engine { volumes: vec![v], version: 1 };
    let access = Asked(Default::default());
    let found = |e: &Engine, text: &str| {
        let query = parse(text, clock()).unwrap();
        let mut rs = e.search_as(&query, Sort { key: SortKey::Name, descending: false }, Some(&access), &|| false).unwrap();
        e.rows(&mut rs, 0, 10).0.entries(true).unwrap().map(|(name, _)| String::from_utf8_lossy(name).into_owned()).collect::<Vec<_>>()
    };
    assert_eq!(found(&e, ""), ["top.txt"]);
    assert!(found(&e, "child-count:1").is_empty());
    assert!(access.0.lock().unwrap().iter().all(|path| path == r"C:\"));
    put(&mut e.volumes[0], 901, 5, "Users", 0, 0, true);
    e.volumes[0].commit();
    assert_eq!(found(&e, ""), ["deep.txt", "Private", "top.txt", "Users"]);
    assert!(access.0.lock().unwrap().contains(&r"C:\Users\Private".to_owned()));
}

#[test]
fn child_counts_of_unlistable_folders_are_not_disclosed() {
    let e = sample();
    let sort = Sort { key: SortKey::Name, descending: false };
    let count = |text: &str, access: Option<&dyn Visibility>| e.search_as(&parse(text, clock()).unwrap(), sort, access, &|| false).unwrap().total;
    for text in ["src child-count:2", "src empty:false", "src <child-count:2 | size:99>"] {
        assert_eq!(count(text, None), 1, "{text}");
        assert_eq!(count(text, Some(&Deny("src"))), 0, "{text}");
        assert_eq!(count(text, Some(&Deny("nothing"))), 1, "{text}");
    }
}

#[test]
fn folder_scopes_ignore_the_case_of_every_letter() {
    let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
    put(&mut v, 5, 5, ".", 0, 0, true);
    put(&mut v, 6, 5, "Проекты", 0, 0, true);
    put(&mut v, 7, 6, "file.txt", 1, 0, false);
    v.commit();
    let mut e = ready(Engine { volumes: vec![v], version: 1 });
    let mut query = parse("file", clock()).unwrap();
    query.paths.under = FsPath::parse(r"c:\проекты");
    let sort = Sort { key: SortKey::Name, descending: false };
    assert_eq!(e.search(&query, sort, &|| false).unwrap().total, 1);
    put(&mut e.volumes[0], 8, 6, "file2.txt", 1, 0, false);
    assert_eq!(e.search(&query, sort, &|| false).unwrap().total, 2);
}

#[test]
fn a_link_to_a_folder_is_never_listed_as_empty() {
    let mut e = sample();
    let v = &mut e.volumes[0];
    v.upsert(&IndexRecord { id: 30, parent: 5, name: b"junction", size: 0, modified: 0, attrs: attr::DIR | attr::LINK });
    put(v, 31, 5, "hollow", 0, 0, true);
    v.commit();
    for text in ["empty:true", "child-count:0", "<empty:true | size:99>", "folder: !empty:false !junction"] {
        assert_eq!(names(&e, text, SortKey::Name, false), [r"C:\hollow"], "{text}");
    }
    assert_eq!(names(&e, "junction", SortKey::Name, false), [r"C:\junction"]);
}

struct CancelsWhenAsked {
    cancelled: std::sync::atomic::AtomicBool,
    asked: std::sync::atomic::AtomicUsize,
}

impl Visibility for CancelsWhenAsked {
    fn can_list(&self, _: &VolumeIndex, _: u32) -> bool {
        self.asked.fetch_add(1, Relaxed);
        self.cancelled.store(true, Relaxed);
        true
    }
}

#[test]
fn a_cancelled_query_stops_reading_folder_permissions() {
    const FOLDERS: u64 = 20_000;
    let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
    put(&mut v, 5, 5, ".", 0, 0, true);
    for k in 0..FOLDERS {
        put(&mut v, 100 + k, 5, &format!("folder{k}"), 0, 0, true);
        put(&mut v, 100 + FOLDERS + k, 100 + k, &format!("file{k}"), 1, 0, false);
    }
    v.commit();
    let e = ready(Engine { volumes: vec![v], version: 1 });
    for text in ["", "e", "file*", "empty:false", "!<empty:true | size:99>"] {
        let access = CancelsWhenAsked { cancelled: false.into(), asked: 0.into() };
        let sort = Sort { key: SortKey::Name, descending: false };
        assert!(e.search_as(&parse(text, clock()).unwrap(), sort, Some(&access), &|| access.cancelled.load(Relaxed)).is_none(), "{text}");
        let asked = access.asked.load(Relaxed);
        assert!((1..=2 * rayon::current_num_threads()).contains(&asked), "{text}: {asked} folders were asked");
    }
}
