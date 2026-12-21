use super::*;
use std::hash::BuildHasher;

#[test]
fn numbered_extensions_distribute_across_short_key_buckets() {
    let mut counts = FacetCounts::default();
    for i in 0..4096 {
        counts.add(format!("part.{i:07}").as_bytes(), Default::default(), 0);
    }
    let mut buckets = [false; 4096];
    for key in counts.short.keys() {
        buckets[(counts.short.hasher().hash_one(key) & 4095) as usize] = true;
    }
    let used = buckets.iter().filter(|&&b| b).count();
    assert!(used > 1024, "{used} buckets for 4096 numbered extensions");
    let extensions = counts.finish().extensions;
    assert_eq!(extensions.len(), 128);
    assert_eq!(extensions[127], ("0000127".into(), 1));
}

#[test]
fn merging_small_tables_promotes_all_keys_once_and_combines_repeats() {
    let mut a = FacetCounts::default();
    let mut b = FacetCounts::default();
    for id in 0..24 {
        a.add(format!("item.{id:07}").as_bytes(), Default::default(), 0);
        b.add(format!("item.{:07}", id + 16).as_bytes(), Default::default(), 0);
    }
    assert_eq!((a.common.len(), b.common.len()), (24, 24));
    a.merge(b);
    assert!(a.common.is_empty());
    assert_eq!(a.short.len(), 40);
    a.add(b"item.0000023", Default::default(), 0);
    let counts = a.finish().extensions;
    assert_eq!(counts[0], ("0000023".into(), 3));
    assert_eq!(counts.iter().map(|(_, n)| n).sum::<u64>(), 49);
}

#[test]
fn merging_large_facet_tables_stops_before_consuming_all_keys() {
    for width in [7, 8] {
        let mut a = FacetCounts::default();
        let mut b = FacetCounts::default();
        for id in 0..10_000 {
            let name = format!("part.{id:0width$}");
            a.add(name.as_bytes(), Default::default(), 0);
            b.add(name.as_bytes(), Default::default(), 0);
        }
        let calls = std::cell::Cell::new(0);
        let result = a.try_merge(b, &|| {
            calls.set(calls.get() + 1);
            calls.get() == 2
        });
        assert_eq!(result, None);
        assert_eq!(a.short.values().chain(a.ext.values()).sum::<u64>(), 14_096);
    }
}

#[test]
fn unicode_short_keys_merge_before_ranking_against_long_extensions() {
    let mut counts = FacetCounts::default();
    for id in 0..256 {
        counts.add(format!("part.{id:07}").as_bytes(), Default::default(), 0);
    }
    for name in ["part.K", "part.K", "part.12345678", "part.12345678", "part.12345678"] {
        counts.add(name.as_bytes(), Default::default(), 0);
    }
    let extensions = counts.finish().extensions;
    assert_eq!(extensions[..2], [("12345678".into(), 3), ("k".into(), 2)]);
    assert_eq!(extensions[127], ("0000125".into(), 1));
}

#[test]
fn top_counts_matches_complete_sort_across_ties_and_limits() {
    let counts: Vec<_> = (0..2048).rev().map(|i| (i, i * 31 % 7)).collect();
    let mut sorted = counts.clone();
    sorted.sort_by_key(|&(key, count)| (std::cmp::Reverse(count), key));
    for limit in [0, 1, 5, 128, 256, 2047, 2048, 2049] {
        assert_eq!(top_counts(counts.clone(), limit), sorted[..limit.min(sorted.len())]);
    }
}
