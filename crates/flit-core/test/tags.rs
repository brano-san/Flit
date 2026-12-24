use super::*;

fn p(s: &str) -> FsPath {
    FsPath::parse(s).unwrap()
}

fn key(id: u64) -> FileKey {
    FileKey { volume: 7, id }
}

#[test]
fn store_starts_with_important_and_validates_names() {
    let mut s = TagStore::default();
    assert_eq!(s.tags, [Tag { name: "Important".into(), color: 0xE81123 }]);
    assert_eq!(s.add("  Work ", COLORS[5].1), Ok(1));
    assert_eq!(s.tags[1].name, "Work");
    for bad in ["", "   ", ".hidden", "end.", "a\"b", "tab\there", "important", &"x".repeat(65)] {
        assert!(s.add(bad, 0).is_err(), "{bad:?}");
    }
    assert!(s.add(&"ж".repeat(64), 0).is_ok());
    assert!(s.rename(1, "WORK").is_ok(), "renaming a tag to its own name in another case");
    assert_eq!(s.rename(1, "important"), Err("A tag with this name already exists"));
    assert!(s.rename(9, "Free").is_err());
    s.recolor(1, COLORS[3].1);
    assert_eq!((color_name(s.tags[1].color), color_name(0x123456)), ("Green", "Custom"));
    while s.tags.len() < MAX_TAGS {
        let n = s.tags.len();
        s.add(&format!("t{n}"), 0).unwrap();
    }
    assert_eq!(s.add("one more", 0), Err("Flit supports at most 32 tags"));
    assert_eq!(s.all(), u32::MAX);
    assert_eq!(find(&s.tags, " work "), Some(1));
}

#[test]
fn deleting_a_tag_shifts_masks_and_drops_untagged_files() {
    let mut s = TagStore::default();
    s.add("A", 0).unwrap();
    s.add("B", 0).unwrap();
    assert_eq!(s.update(key(1), p(r"C:\t\one"), |m| m | 0b010), 0b010);
    assert_eq!(s.update(key(2), p(r"C:\t\two"), |m| m | 0b101), 0b101);
    assert_eq!(s.update(key(3), p(r"C:\t\three"), |_| u32::MAX), 0b111, "masks keep only existing tags");
    assert_eq!(s.update(key(3), p(r"C:\t\three"), |m| m & !0b001), 0b110);
    assert!(s.delete(1));
    assert!(!s.delete(5));
    assert_eq!(s.tags.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Important", "B"]);
    assert!(!s.files.contains_key(&key(1)));
    assert_eq!(s.files[&key(2)].mask, 0b11);
    assert_eq!(s.files[&key(3)].mask, 0b10);
    assert_eq!(s.update(key(3), p(r"C:\t\three"), |_| 0), 0);
    assert!(!s.files.contains_key(&key(3)));
    assert_eq!((remove_bit(0b1011, 0), remove_bit(0b1011, 2), remove_bit(1 << 31, 31), remove_bit(u32::MAX, 31)), (0b101, 0b111, 0, u32::MAX >> 1));
    assert_eq!(bits(0b1001_0010).collect::<Vec<_>>(), [1, 4, 7]);
}

#[test]
fn published_tags_answer_lookups_by_key_and_volume() {
    let mut s = TagStore::default();
    s.add("Work", 0).unwrap();
    s.update(key(1), p(r"C:\t\one"), |_| 0b11);
    s.update(FileKey { volume: 9, id: 1 }, p(r"D:\t\$Recycle.Bin\S-1\$R1"), |_| 0b10);
    s.update(key(4), p(r"C:\t\gone"), |_| 0b01);
    let mut seen = FxHashMap::default();
    seen.insert(key(1), (Meta { size: 5, ..Meta::default() }, true));
    seen.insert(key(4), (Meta::default(), false));
    let t = Tags::new(3, &s, &seen);
    assert_eq!((t.version, t.defs.len()), (3, 2));
    assert_eq!((t.mask(key(1)), t.mask(key(2)), t.mask(FileKey { volume: 9, id: 1 })), (0b11, 0, 0b10));
    assert!(t.any() && t.has_volume(7) && t.has_volume(9) && !t.has_volume(8));
    assert!(t.may_tag(7, 4) && t.may_tag(9, 1) && !t.may_tag(7, 2) && !t.may_tag(8, 1));
    let mut big = TagStore::default();
    big.update(FileKey { volume: 7, id: (0xABCD << 32) | 4 }, p("/t/a"), |_| 1);
    assert!(Tags::new(1, &big, &seen).may_tag(7, 4), "only the low half of an id is looked up");
    assert_eq!((t.count(0), t.count(1)), (2, 2));
    let present = |s: &str| t.files.iter().find(|f| f.path.display() == s).map(|f| (f.present, f.meta.size));
    assert_eq!(present(r"C:\t\one"), Some((true, 5)));
    assert_eq!(present(r"C:\t\gone"), Some((false, 0)));
    assert_eq!(present(r"D:\t\$Recycle.Bin\S-1\$R1"), Some((false, 0)), "deleted files are not offered");
    assert!(!Tags::default().any());
    let cell = TagCell::default();
    let shared = Arc::new(t);
    cell.clone().set(shared.clone());
    assert!(Arc::ptr_eq(&cell.get(), &shared));
}

#[test]
fn tag_queries_quote_names_and_are_detected() {
    assert_eq!(query_for("Work"), "tag:Work");
    assert_eq!(query_for("Long name"), "tag:\"Long name\"");
    for yes in ["tag:x", "report TAG:", "a !tag:\"b c\"", "  Tag:Work  "] {
        assert!(has_tag_term(yes), "{yes}");
    }
    for no in ["", "tags", "\"a tag:x\"", "notag:x", "ta"] {
        assert!(!has_tag_term(no), "{no}");
    }
}

#[test]
fn published_counts_follow_overlapping_masks_and_tag_removal() {
    let mut store = TagStore::default();
    for k in 1..MAX_TAGS {
        store.add(&format!("t{k}"), 0).unwrap();
    }
    for (n, mask) in [u32::MAX, 1 << 31, 0x5555_5555, 0xAAAA_AAAA].into_iter().enumerate() {
        store.update(key(n as u64), p(&format!(r"C:\tags\{n}")), |_| mask);
    }
    let before = Tags::new(1, &store, &Default::default());
    assert_eq!(before.count(31), 3);
    assert_eq!(before.count(0), 2);
    assert!(store.delete(0));
    let after = Tags::new(2, &store, &Default::default());
    assert_eq!(after.count(31), 0);
    assert_eq!(after.count(30), 3);
    assert_eq!(before.count(31), 3);
    assert_eq!(bits(u32::MAX).collect::<Vec<_>>(), (0..MAX_TAGS).collect::<Vec<_>>());
}

#[test]
fn moves_out_of_a_drive_root_keep_the_rest_of_the_path() {
    assert_eq!(moved_path(&p(r"c:\a\b.txt"), &p(r"c:\"), &p(r"d:\x")), Some(p(r"d:\x\a\b.txt")));
    assert_eq!(moved_path(&p(r"c:\a\b.txt"), &p(r"c:\a"), &p(r"d:\")), Some(p(r"d:\b.txt")));
    assert_eq!(moved_path(&p(r"c:\ab"), &p(r"c:\a"), &p(r"d:\x")), None);
}

#[test]
fn unix_moves_match_paths_by_exact_case() {
    assert_eq!(moved_path(&p("/h/Foo/a"), &p("/h/foo"), &p("/x")), None);
    assert_eq!(moved_path(&p("/h/foo/a"), &p("/h/foo"), &p("/x/bar")), Some(p("/x/bar/a")));
    assert_eq!(moved_path(&p("/h/a"), &p("/"), &p("/x")), Some(p("/x/h/a")));
}

fn path_file(path: &FsPath) -> u64 {
    let spelled = if path.case_sensitive() { path.as_bytes().to_vec() } else { path.as_bytes().to_ascii_lowercase() };
    crate::hash::hash(&spelled) >> 1
}

fn file_at(path: &FsPath) -> Option<FileKey> {
    let id = path_file(path);
    (!id.is_multiple_of(5)).then(|| key(id))
}

fn move_one_by_one(store: &mut TagStore, pairs: &[(FsPath, FsPath)], copy: bool) -> Moved {
    let mut out = Moved::default();
    for (from, to) in pairs {
        let mut hits: Vec<(FileKey, Tagged)> = store.files.iter().filter_map(|(k, t)| Some((*k, Tagged { mask: t.mask, path: moved_path(&t.path, from, to)? }))).collect();
        hits.sort_by_key(|(k, _)| (k.volume, k.id));
        out.any |= !hits.is_empty();
        for (key, t) in hits {
            let now = file_at(&t.path);
            if !copy && now != Some(key) {
                store.files.remove(&key);
                out.left.push(key);
            }
            let Some(now) = now else { continue };
            let mask = store.update(now, t.path.clone(), |m| m | t.mask);
            out.files.push((t.path, mask));
        }
    }
    out
}

#[test]
fn moving_many_files_at_once_tags_the_same_files_as_moving_them_one_by_one() {
    let mut random = crate::path_index::tests::Random::new(3);
    let mut chained = 0;
    for round in 0..3000 {
        let mut store = TagStore::default();
        store.add("A", 0).unwrap();
        store.add("B", 0).unwrap();
        for n in 0..1 + random.below(12) {
            let path = random.path();
            let id = if random.below(2) == 0 { path_file(&path) } else { n as u64 };
            store.files.insert(key(id), Tagged { mask: 1 + random.below(7) as u32, path });
        }
        let mut pairs: Vec<(FsPath, FsPath)> = Vec::new();
        for _ in 0..1 + random.below(8) {
            let from = pairs.last().filter(|_| random.below(2) == 0).map_or_else(|| random.path(), |(_, to)| to.clone());
            pairs.push((from, random.path()));
        }
        let (before, copy) = (store.files.clone(), random.below(2) == 0);
        let mut expected_store = TagStore { tags: store.tags.clone(), files: before.clone() };
        let expected = move_one_by_one(&mut expected_store, &pairs, copy);
        let moved = store.move_files(&pairs, copy, file_at);
        assert_eq!((moved.files, moved.left, moved.any), (expected.files.clone(), expected.left, expected.any), "round {round}: {before:?} {pairs:?} copy {copy}");
        assert_eq!(store.files, expected_store.files, "round {round}: {before:?} {pairs:?} copy {copy}");
        chained += usize::from(expected.files.len() > before.len());
    }
    assert!(chained > 100, "files must move more than once: {chained}");
}
