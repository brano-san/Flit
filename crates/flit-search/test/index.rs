use super::*;

fn rec(id: u64, parent: u64, name: &str, dir: bool) -> IndexRecord<'_> {
    IndexRecord { id, parent, name: name.as_bytes(), size: id * 10, modified: id as i64, attrs: if dir { attr::DIR } else { 0 } }
}

fn volume() -> VolumeIndex {
    let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
    v.upsert(&rec(5, 5, ".", true));
    v
}

#[test]
fn first_commit_reuses_pending_indices_and_accepts_changes_afterwards() {
    let mut v = volume();
    v.upsert(&rec(10, 5, "old", true));
    v.upsert(&rec(11, 10, "gone", false));
    v.upsert(&rec(12, 5, "z", false));
    v.upsert(&rec(13, 5, "a", false));
    v.remove(10);
    let buffer = v.changed.as_ptr();
    assert!(v.commit());
    assert_eq!(v.perms[0].as_ptr(), buffer);
    assert_eq!(v.perms[0], brute(&v, Order::Name));
    assert_eq!(v.ranks[0], [NONE, NONE, NONE, 1, 0]);
    assert!(!v.commit());
    v.upsert(&rec(10, 5, "new", false));
    v.upsert(&rec(12, 5, "b", false));
    assert!(v.commit());
    assert_eq!(v.perms[0], brute(&v, Order::Name));
    assert_eq!(v.ranks[0], [NONE, NONE, NONE, 1, 0, 2]);
}

#[test]
fn large_name_sort_resolves_prefix_boundaries_case_and_duplicate_ties() {
    let mut v = volume();
    for (i, name) in ["abcdefgh1234z", "ABCDEFGHIJKL", "abc", "abcdefgh1234a", "abcdefgh123", "abcdefgh1234", "Abcdefgh", "abcdefgh", "abcdefgh0", "abcdefgh12", "abcdefgh2", "abcdefgh1234a", "отчёт 1", "отчёт 2", "ABCDEFGH00", "abcdefgh00"].iter().enumerate()
    {
        v.upsert(&rec(i as u64 + 10, 5, name, false));
    }
    v.commit();
    assert_eq!(v.perms[Order::Name as usize], brute(&v, Order::Name));
}

fn path(v: &VolumeIndex, id: u64) -> String {
    let mut out = Vec::new();
    v.path_into(v.lookup(id).unwrap(), false, &mut Vec::new(), &mut out);
    String::from_utf8(out).unwrap()
}

#[test]
fn attributes_keep_only_indexed_bits_and_separate_internal_markers() {
    assert_eq!(size_of::<IndexAttrs>(), 1);
    for root in [false, true] {
        for mask in 0..=u8::MAX {
            let mut attrs = IndexAttrs::new(u32::from(mask) | ROOT | attr::DELETED, root);
            let expected = u32::from(mask) & KEPT_ATTRS | if root { ROOT } else { 0 };
            assert_eq!(attrs.bits(), expected);
            attrs.set_deleted(true);
            assert_eq!(attrs.bits(), expected | attr::DELETED);
            attrs.set_deleted(false);
            assert_eq!(attrs.bits(), expected);
        }
    }
}

#[test]
fn lowercase_folds_unicode_and_keeps_invalid_bytes() {
    assert_eq!(lowercase("ÄÖ Straße ДОК".as_bytes()), "äö straße док".as_bytes());
    assert_eq!(lowercase(b"A\xFFB"), b"a\xFFb");
    assert_eq!(lowercase(&[b'X', 0xED, 0xA0, 0x80]), [b'x', 0xED, 0xA0, 0x80]);
}

#[test]
fn corrupt_parent_cycles_never_expand_into_repeated_paths() {
    let mut v = volume();
    v.upsert(&rec(10, 11, "machines", true));
    v.upsert(&rec(11, 10, "lib", true));
    v.upsert(&rec(12, 10, "kde-mimeapps.list", false));
    v.commit();
    assert_eq!(path(&v, 12), "");
    v.upsert(&rec(10, 5, "applications", true));
    v.commit();
    assert_eq!(path(&v, 12), r"C:\applications\kde-mimeapps.list");
}

#[test]
fn paths_follow_renames_and_moves() {
    let mut v = volume();
    v.upsert(&rec(10, 5, "Users", true));
    v.upsert(&rec(11, 10, "Ann", true));
    v.upsert(&rec(12, 11, "Notes.TXT", false));
    v.commit();
    assert_eq!(path(&v, 12), r"C:\Users\Ann\Notes.TXT");
    assert_eq!(v.lower_name(v.lookup(12).unwrap()), b"notes.txt");
    assert_eq!(v.ext(v.lookup(12).unwrap()), b"txt");
    assert!(!v.listed(v.lookup(5).unwrap()), "the root is never a result");
    v.upsert(&rec(11, 5, "Bob", true));
    v.commit();
    assert_eq!(path(&v, 12), r"C:\Bob\Notes.TXT");
    let mut dir = Vec::new();
    v.dir_into(v.lookup(12).unwrap(), &mut Vec::new(), &mut dir);
    assert_eq!(dir, br"C:\Bob");
    assert_eq!(v.live(), 3);
}

#[test]
fn orphans_resolve_when_the_parent_arrives_later() {
    let mut v = volume();
    v.upsert(&rec(21, 20, "late.txt", false));
    v.upsert(&rec(20, 5, "dir", true));
    v.commit();
    assert_eq!(path(&v, 21), r"C:\dir\late.txt");
}

#[test]
fn repeated_metadata_batches_keep_a_bounded_buffer_until_bulk_removal() {
    let mut v = volume();
    let update = |v: &mut VolumeIndex, n: u64, modified| {
        for id in 10..10 + n {
            v.upsert(&IndexRecord { modified, ..rec(id, 5, "a.txt", false) });
        }
        assert!(v.commit());
    };
    update(&mut v, 65_537, 0);
    v.shrink();
    for (modified, n) in [(1, 32_769), (2, 65_536), (3, 65_537)] {
        update(&mut v, n, modified);
        assert!(v.changed.is_empty());
        assert_eq!(v.changed.capacity(), 65_536);
    }
    for id in 10..10 + 32_769 {
        v.remove(id);
    }
    assert!(v.commit());
    assert_eq!(v.changed.capacity(), 0);
    assert_eq!(v.live(), 32_768);
}

#[test]
fn removing_one_parent_releases_the_batch_for_all_its_descendants() {
    let mut v = volume();
    v.upsert(&rec(6, 5, "dir", true));
    for id in 10..16_394 {
        v.upsert(&rec(id, 6, "a.txt", false));
    }
    v.commit();
    v.shrink();
    v.remove(6);
    assert!(v.commit());
    assert_eq!(v.live(), 0);
    assert_eq!(v.changed.capacity(), 0);
}

#[test]
fn a_large_batch_releases_removal_buffers_after_the_last_chance_to_revive_ids() {
    let mut v = volume();
    for id in 10..40_010 {
        v.upsert(&rec(id, 5, "a", false));
    }
    v.commit();
    v.build_order(Order::Size);
    v.build_order(Order::Modified);
    v.shrink();
    let old = v.lookup(10);
    for id in 10..40_010 {
        v.remove(id);
    }
    v.upsert(&rec(10, 5, "revived", false));
    assert_eq!(v.lookup(10), old);
    assert!(v.commit());
    assert_eq!(v.live(), 1);
    assert_eq!(v.removed_now.capacity(), 0);
    assert!(v.by_id.capacity() < 16);
    assert!(v.perms.iter().all(|p| p.capacity() <= 2));
    assert_eq!(v.lookup(10), old);
    assert_eq!(v.perms[0], [old.unwrap()]);
    v.upsert(&rec(11, 5, "new", false));
    assert!(v.commit());
    for order in [Order::Name, Order::Size, Order::Modified] {
        assert_eq!(v.perms[order as usize], brute(&v, order));
    }
}

#[test]
fn removing_a_directory_removes_its_subtree() {
    let mut v = volume();
    v.upsert(&rec(10, 5, "a", true));
    v.upsert(&rec(11, 10, "b", true));
    v.upsert(&rec(12, 11, "c.txt", false));
    v.upsert(&rec(13, 5, "keep.txt", false));
    v.commit();
    v.remove(10);
    v.commit();
    assert_eq!(v.live(), 1);
    assert!(v.lookup(12).is_none());
    assert_eq!(v.perms[Order::Name as usize].len(), 1);
    assert_eq!(v.name(v.perms[Order::Name as usize][0]), b"keep.txt");
}

#[test]
fn rename_reported_as_remove_then_add_keeps_children() {
    let mut v = volume();
    v.upsert(&rec(10, 5, "old", true));
    v.upsert(&rec(11, 10, "child.txt", false));
    v.commit();
    v.remove(10);
    v.upsert(&rec(10, 5, "new", true));
    v.commit();
    assert_eq!(path(&v, 11), r"C:\new\child.txt");
    assert_eq!(v.live(), 2);
}

fn brute(v: &VolumeIndex, order: Order) -> Vec<u32> {
    let mut all: Vec<u32> = (0..v.len() as u32).filter(|&i| v.listed(i)).collect();
    all.sort_by(|&a, &b| v.cmp_name(a, b));
    let rank: std::collections::HashMap<u32, usize> = all.iter().enumerate().map(|(r, &i)| (i, r)).collect();
    let chain = |i: u32| {
        let mut c = Vec::new();
        let mut p = v.parents[i as usize];
        while p != NONE && v.listed(p) {
            c.push(rank[&p]);
            p = v.parents[p as usize];
        }
        c.reverse();
        c
    };
    match order {
        Order::Name => {}
        Order::Size => all.sort_by_key(|&i| (v.sizes[i as usize], rank[&i])),
        Order::Modified => all.sort_by_key(|&i| (v.modified[i as usize], rank[&i])),
        Order::Path => all.sort_by_key(|&i| (chain(i), rank[&i])),
    }
    all
}

#[test]
fn incremental_permutations_match_a_full_sort() {
    let mut seed = 0x9E3779B97F4A7C15u64;
    let mut rnd = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let names = ["alpha", "Beta", "beta", "gamma", "Ärger", "zeta", "a", "file10", "file2", "Ω"];
    let mut v = volume();
    let mut next = 100u64;
    let mut dirs = vec![5u64];
    for round in 0..40 {
        for _ in 0..30 {
            match rnd(10) {
                0..=5 => {
                    let dir = rnd(4) == 0;
                    let parent = dirs[rnd(dirs.len() as u64) as usize];
                    let name = format!("{}{}", names[rnd(names.len() as u64) as usize], rnd(5));
                    let r = IndexRecord { id: next, parent, name: name.as_bytes(), size: rnd(50), modified: rnd(20) as i64, attrs: if dir { attr::DIR } else { 0 } };
                    v.upsert(&r);
                    if dir {
                        dirs.push(next);
                    }
                    next += 1;
                }
                6 | 7 if next > 100 => {
                    let id = 100 + rnd(next - 100);
                    if let Some(i) = v.lookup(id) {
                        let dir = v.is_dir(i);
                        let parent = if dir { v.parent_id(i) } else { dirs[rnd(dirs.len() as u64) as usize] };
                        let name = names[rnd(names.len() as u64) as usize].to_uppercase();
                        v.upsert(&IndexRecord { id, parent, name: name.as_bytes(), size: rnd(50), modified: rnd(20) as i64, attrs: if dir { attr::DIR } else { 0 } });
                    }
                }
                _ if next > 100 => v.remove(100 + rnd(next - 100)),
                _ => {}
            }
        }
        v.commit();
        for order in [Order::Name, Order::Size, Order::Modified, Order::Path] {
            v.build_order(order);
            let expected = brute(&v, order);
            let got = &v.perms[order as usize];
            assert_eq!(got, &expected, "round {round} {order:?}");
            for (pos, &i) in got.iter().enumerate() {
                assert_eq!(v.ranks[order as usize][i as usize], pos as u32);
            }
        }
    }
}

#[test]
fn compaction_reuses_offsets_after_deleting_and_renaming_mixed_case_files() {
    let mut v = volume();
    for (i, name) in ["Gone", "İ.txt", "keep.txt", "old"].iter().enumerate() {
        v.upsert(&rec(10 + i as u64, 5, name, false));
    }
    v.commit();
    let removed = v.lookup(10).unwrap();
    v.remove(10);
    v.upsert(&rec(13, 5, "New", false));
    let offsets = (v.name_off.as_ptr(), v.lower_off.as_ptr());
    v.compact();
    assert_eq!((v.name_off.as_ptr(), v.lower_off.as_ptr()), offsets);
    assert_eq!(v.name(removed), b"");
    assert_eq!(v.lower_name(removed), b"");
    assert_eq!(v.name(v.lookup(11).unwrap()), "İ.txt".as_bytes());
    assert_eq!(v.lower_name(v.lookup(11).unwrap()), "i\u{307}.txt".as_bytes());
    assert_eq!(v.name(v.lookup(12).unwrap()), b"keep.txt");
    assert_eq!(v.name(v.lookup(13).unwrap()), b"New");
    assert_eq!(v.dead_bytes, 0);
    v.commit();
    v.upsert(&rec(14, 5, "After", false));
    v.commit();
    assert_eq!(path(&v, 14), r"C:\After");
}

#[test]
fn local_reorders_keep_every_inverse_rank_across_ties_moves_and_replacements() {
    let mut v = volume();
    for i in 0..250 {
        v.upsert(&IndexRecord { size: i % 4, modified: (i % 7) as i64, ..rec(100 + i, 5, &format!("Документ {i:03}"), false) });
    }
    v.commit();
    for round in 0..50 {
        for order in [Order::Name, Order::Size, Order::Modified, Order::Path] {
            v.build_order(order);
            let expected = brute(&v, order);
            let mut ranks = vec![NONE; v.len()];
            for (p, &i) in expected.iter().enumerate() {
                ranks[i as usize] = p as u32;
            }
            assert_eq!(v.perms[order as usize], expected, "{order:?} {round}");
            assert_eq!(v.ranks[order as usize], ranks, "{order:?} {round}");
        }
        let id = 100 + (round * 67) % 250;
        match round % 5 {
            0 => v.upsert(&IndexRecord { size: (id - 100) % 4, modified: ((id - 100) % 7) as i64, attrs: attr::HIDDEN, ..rec(id, 5, &format!("Документ {:03}", id - 100), false) }),
            1 => v.upsert(&rec(id, 5, "a", false)),
            2 => v.upsert(&rec(id, 5, "я", false)),
            3 => {
                v.remove(id);
                v.upsert(&rec(1000 + round, 5, "middle", false));
            }
            _ => {
                for j in 0..8 {
                    v.upsert(&IndexRecord { size: 0, modified: -1, ..rec(220 + j, 5, &format!("Документ {}", 500 - j - round), false) });
                }
            }
        }
        assert!(v.commit());
    }
}

#[test]
fn block_moves_across_most_of_the_index_preserve_all_ranks_and_tombstones() {
    let mut v = volume();
    for i in 0..100 {
        v.upsert(&rec(100 + i, 5, &format!("file{i:02}"), false));
    }
    v.commit();
    v.remove(150);
    v.commit();
    let orders = [Order::Name, Order::Size, Order::Modified];
    for order in orders {
        v.build_order(order);
    }
    for (prefix, size) in [("file94-", 1940), ("file03-", 1030), ("zzz", 9999), ("aaa", 0)] {
        for i in 0..5 {
            v.upsert(&IndexRecord { size, modified: size as i64, ..rec(100 + i, 5, &format!("{prefix}{}", 4 - i), false) });
        }
        assert!(v.commit());
        for order in orders {
            let expected = brute(&v, order);
            let mut ranks = vec![NONE; v.len()];
            for (p, &i) in expected.iter().enumerate() {
                ranks[i as usize] = p as u32;
            }
            assert_eq!(v.perms[order as usize], expected, "{order:?} {prefix}");
            assert_eq!(v.ranks[order as usize], ranks, "{order:?} {prefix}");
        }
    }
}

#[test]
fn compaction_drops_dead_names_and_bumps_the_epoch() {
    let mut v = volume();
    let long = "x".repeat(200);
    for k in 0..6000u64 {
        v.upsert(&rec(100 + k, 5, &format!("{long}{k}"), false));
    }
    v.commit();
    let before = v.lower.len();
    for k in 0..6000u64 {
        if k % 2 == 0 {
            v.remove(100 + k);
        } else {
            v.upsert(&rec(100 + k, 5, &format!("short{k}"), false));
        }
    }
    v.commit();
    assert_eq!(v.epoch, 1);
    assert!(v.lower.len() < before / 10, "{} vs {before}", v.lower.len());
    assert_eq!(path(&v, 101), r"C:\short1");
    assert!(v.seg_start.is_empty(), "compaction lays names out in entry order again");
}

#[test]
fn names_already_in_lower_case_are_kept_once() {
    let mut v = VolumeIndex::new("C:", b"C:", b'/');
    v.upsert(&IndexRecord { id: 5, parent: 5, name: b".", size: 0, modified: 0, attrs: attr::DIR });
    v.upsert(&IndexRecord { id: 6, parent: 5, name: b"readme.md", size: 0, modified: 0, attrs: 0 });
    v.upsert(&IndexRecord { id: 7, parent: 5, name: "README.md".as_bytes(), size: 0, modified: 0, attrs: 0 });
    v.upsert(&IndexRecord { id: 8, parent: 5, name: "ДОК".as_bytes(), size: 0, modified: 0, attrs: 0 });
    v.commit();
    assert_eq!(v.names, ["README.md".as_bytes(), "ДОК".as_bytes()].concat());
    let named = |v: &VolumeIndex, id| v.name(v.lookup(id).unwrap()).to_vec();
    assert_eq!((named(&v, 6), named(&v, 7), named(&v, 8)), (b"readme.md".to_vec(), b"README.md".to_vec(), "ДОК".as_bytes().to_vec()));
    v.upsert(&IndexRecord { id: 6, parent: 5, name: b"Readme.md", size: 0, modified: 0, attrs: 0 });
    v.commit();
    assert_eq!(named(&v, 6), b"Readme.md");
}

#[test]
#[cfg_attr(debug_assertions, ignore)]
fn a_single_change_commits_without_touching_every_record() {
    let mut v = volume();
    for d in 0..1000u64 {
        v.upsert(&rec(10 + d, 5, &format!("Folder {d}"), true));
    }
    for i in 0..1_000_000u64 {
        let name = format!("file-{}-{}.txt", i % 7919, i);
        v.upsert(&IndexRecord { id: 100_000 + i, parent: 10 + i % 1000, name: name.as_bytes(), size: i % 5000, modified: (i % 977) as i64, attrs: 0 });
    }
    v.commit();
    for order in [Order::Size, Order::Modified, Order::Path] {
        v.build_order(order);
    }
    let mut times: Vec<f64> = (0..7u64)
        .map(|k| {
            v.upsert(&IndexRecord { id: 10_000_000 + k, parent: 10 + k, name: b"Fresh.txt", size: 1, modified: 1, attrs: 0 });
            let t = std::time::Instant::now();
            v.commit();
            t.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    times.sort_by(f64::total_cmp);
    assert!(times[3] < 8.0, "one new file took {:.1} ms to commit into 1M records", times[3]);
}

#[test]
fn a_record_removed_and_restored_before_commit_leaves_no_dead_bytes() {
    let mut v = volume();
    v.upsert(&rec(10, 5, "kept.txt", false));
    v.commit();
    v.remove(10);
    v.upsert(&rec(10, 5, "kept.txt", false));
    assert_eq!(v.dead_bytes, 0);
    v.remove(10);
    v.upsert(&rec(10, 5, "renamed.txt", false));
    assert_eq!(v.dead_bytes, "kept.txt".len() + 1);
}

#[test]
fn a_folder_removed_and_restored_before_commit_needs_no_cascade() {
    let mut v = volume();
    v.upsert(&rec(10, 5, "a", true));
    v.upsert(&rec(11, 5, "b", true));
    v.upsert(&rec(12, 10, "c.txt", false));
    v.commit();
    v.remove(10);
    v.remove(11);
    v.upsert(&rec(10, 5, "a", true));
    assert_eq!(v.removed_dirs, 1);
    v.upsert(&rec(11, 5, "b", true));
    assert_eq!(v.removed_dirs, 0);
    v.commit();
    assert_eq!(path(&v, 12), r"C:\a\c.txt");
    v.remove(10);
    v.commit();
    assert_eq!(v.removed_dirs, 0);
    assert!(v.lookup(12).is_none());
}

#[test]
fn operation_staging_names_never_enter_the_index() {
    let mut v = volume();
    v.upsert(&rec(10, 5, "report.txt", false));
    v.commit();
    assert!(v.lookup(10).is_some());
    v.upsert(&rec(10, 5, ".flit-deleting-12-ab-cd", false));
    v.upsert(&rec(11, 5, ".flit-stage-7-1.flit-partial", true));
    v.upsert(&rec(12, 5, ".flit-deleting-notes", false));
    v.commit();
    assert!(v.lookup(10).is_none());
    assert!(v.lookup(11).is_none());
    assert_eq!(path(&v, 12), r"C:\.flit-deleting-notes");
}

#[test]
fn separated_renames_shift_the_middle_and_repair_both_ends() {
    let mut v = volume();
    let insert = |v: &mut VolumeIndex, id, key| {
        v.upsert(&IndexRecord { size: key, modified: key as i64, ..rec(id, 5, &format!("file{key:05}"), false) });
    };
    for id in 100..500 {
        insert(&mut v, id, id * 10);
    }
    v.commit();
    v.remove(251);
    v.commit();
    let orders = [Order::Name, Order::Size, Order::Modified];
    for order in orders {
        v.build_order(order);
    }
    for base in [4201, 1001, 4300, 1500] {
        for (n, id) in [101, 120, 142, 165].into_iter().enumerate() {
            insert(&mut v, id, base + 91 * n as u64);
        }
        v.commit();
        for order in orders {
            let expected = brute(&v, order);
            assert_eq!(v.perms[order as usize], expected);
            let mut ranks = vec![NONE; v.len()];
            for (pos, &i) in expected.iter().enumerate() {
                ranks[i as usize] = pos as u32;
            }
            assert_eq!(v.ranks[order as usize], ranks);
        }
    }
}

#[test]
fn path_order_survives_metadata_changes_but_tracks_moves_and_name_order() {
    let mut v = volume();
    for row in [rec(10, 5, "a", true), rec(11, 5, "b", true), rec(12, 10, "x", false), rec(13, 11, "y", false)] {
        v.upsert(&row);
    }
    v.build_order(Order::Path);
    let counts = v.child_counts(&|| false).unwrap();
    let expected = v.perms[Order::Path as usize].clone();
    v.upsert(&IndexRecord { size: 999, modified: 8, attrs: attr::HIDDEN, ..rec(12, 10, "x", false) });
    v.commit();
    assert!(v.has_order(Order::Path));
    assert_eq!(v.perms[Order::Path as usize], expected);
    assert!(Arc::ptr_eq(&counts, &v.child_counts(&|| false).unwrap()));
    v.upsert(&rec(10, 5, "c", true));
    v.commit();
    assert!(!v.has_order(Order::Path));
    assert!(Arc::ptr_eq(&counts, &v.child_counts(&|| false).unwrap()));
    v.build_order(Order::Path);
    assert_ne!(v.perms[Order::Path as usize], expected);
    v.upsert(&rec(12, 11, "x", false));
    v.commit();
    assert!(!v.has_order(Order::Path));
    assert!(!Arc::ptr_eq(&counts, &v.child_counts(&|| false).unwrap()));
    v.build_order(Order::Path);
    for id in [14, 15] {
        v.upsert(&rec(id, 12, "child", false));
        v.commit();
        assert!(!v.has_order(Order::Path));
        v.build_order(Order::Path);
        v.remove(id);
        v.commit();
        assert!(!v.has_order(Order::Path));
        v.build_order(Order::Path);
    }
}

#[test]
fn root_transitions_and_late_parents_refresh_path_order_and_live_counts() {
    let mut v = volume();
    v.upsert(&rec(10, 5, "a", true));
    v.upsert(&rec(11, 10, "x", false));
    v.upsert(&rec(12, 20, "orphan", false));
    v.build_order(Order::Path);
    v.upsert(&rec(10, 10, ".", true));
    v.commit();
    assert_eq!(v.live(), 2);
    assert_eq!(v.parents[v.lookup(10).unwrap() as usize], NONE);
    assert!(!v.has_order(Order::Path));
    v.build_order(Order::Path);
    v.upsert(&rec(10, 5, "a", true));
    v.commit();
    assert_eq!(v.live(), 3);
    assert!(!v.has_order(Order::Path));
    v.build_order(Order::Path);
    v.upsert(&rec(20, 5, "late", true));
    v.commit();
    assert!(!v.has_order(Order::Path));
    assert_eq!(v.child_counts(&|| false).unwrap()[v.lookup(20).unwrap() as usize], 1);
}

#[test]
fn distant_neighbor_swaps_and_partial_repairs_keep_inverse_ranks() {
    let mut v = volume();
    let update = |v: &mut VolumeIndex, id, key| {
        v.upsert(&IndexRecord { size: key, modified: key as i64, ..rec(id, 5, &format!("item{id:03}"), false) });
    };
    for id in 10..110 {
        update(&mut v, id, id * 10);
    }
    for order in [Order::Size, Order::Modified] {
        v.build_order(order);
    }
    for changes in [[(10, 111), (60, 589), (109, 1079)], [(10, 100), (60, 0), (109, 1090)], [(15, 161), (16, 149), (109, 0)]] {
        for (id, key) in changes {
            update(&mut v, id, key);
        }
        v.commit();
        for order in [Order::Size, Order::Modified] {
            let expected = brute(&v, order);
            assert_eq!(v.perms[order as usize], expected);
            for (p, &i) in expected.iter().enumerate() {
                assert_eq!(v.ranks[order as usize][i as usize], p as u32);
            }
        }
    }
}

#[test]
fn unchanged_records_skip_touch_but_orphans_and_revivals_do_not() {
    let mut v = volume();
    let file = rec(7, 5, "file", false);
    v.upsert(&file);
    assert!(v.commit());
    v.upsert(&file);
    v.upsert(&rec(5, 5, ".", true));
    assert!(!v.commit());
    v.remove(7);
    v.upsert(&file);
    assert!(v.commit());
    assert!(v.knows(7));
    let orphan = rec(8, 9, "orphan", false);
    v.upsert(&orphan);
    v.commit();
    v.upsert(&orphan);
    assert_eq!(v.pending(), 1);
    v.upsert(&rec(9, 5, "parent", true));
    v.commit();
    assert_eq!(v.parents[v.lookup(8).unwrap() as usize], v.lookup(9).unwrap());
}
