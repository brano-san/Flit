use super::*;

fn p(s: &str) -> FsPath {
    FsPath::parse(s).unwrap()
}

#[test]
fn addition_is_supported_only_for_formats_with_safe_rewriters() {
    for format in [Format::Zip, Format::SevenZ, Format::Tar, Format::TarGz] {
        assert!(format.can_add(), "{format:?}");
    }
    for format in [Format::Gz, Format::Rar, Format::Lzh] {
        assert!(!format.can_add(), "{format:?}");
    }
}

#[test]
fn formats_come_from_extensions() {
    assert_eq!(browsable(b"a.ZIP"), Some(Format::Zip));
    assert_eq!(browsable(b"a.tar.gz"), Some(Format::TarGz));
    assert_eq!(browsable(b"a.tgz"), Some(Format::TarGz));
    assert_eq!(browsable(b"a.gz"), Some(Format::Gz));
    assert_eq!(browsable(b"a.jar"), Some(Format::Zip));
    assert_eq!(browsable(b"a.lzh"), Some(Format::Lzh));
    assert_eq!(browsable(b"a.docx"), None);
    assert_eq!(format_of(b"a.jar"), Some(Format::Zip));
    assert_eq!(format_of(b"a.msix"), Some(Format::Zip));
    assert_eq!(format_of(b"a.txt"), None);
    assert_eq!(stem(b"a.tar.gz"), b"a");
    for (name, format) in [("a.tar.zst", Format::TarZst), ("a.TAR.XZ", Format::TarXz), ("a.tar.bz2", Format::TarBz2), ("a.Tar.Gz", Format::TarGz)] {
        assert_eq!(browsable(name.as_bytes()), Some(format));
        assert_eq!(stem(name.as_bytes()), b"a", "{name}");
    }
    assert_eq!(browsable(b".tar.xz"), Some(Format::Xz));
    assert_eq!(stem(b".tar.xz"), b".tar");
    assert_eq!(stem(b"photos.2024.zip"), b"photos.2024");
    assert_eq!(stem(b".zip"), b".zip");
}

#[test]
fn paths_split_at_every_archive_component() {
    assert_eq!(split(&p(r"C:\d\a.zip")), Some((p(r"C:\d\a.zip"), b"".to_vec())));
    assert_eq!(split(&p(r"C:\d\a.zip\x\y.txt")), Some((p(r"C:\d\a.zip"), b"x/y.txt".to_vec())));
    let all = splits(&p(r"\\srv\share\a.7z\b.zip\c"));
    assert_eq!(all, vec![(p(r"\\srv\share\a.7z"), b"b.zip/c".to_vec()), (p(r"\\srv\share\a.7z\b.zip"), b"c".to_vec())]);
    assert_eq!(split(&p("/home/u/a.tar.gz/x")), Some((p("/home/u/a.tar.gz"), b"x".to_vec())));
    assert_eq!(split(&p(r"C:\d\x")), None);
    assert_eq!(split(&FsPath::computer()), None);
    assert_eq!(split(&FsPath::recycle_bin()), None);
}

#[test]
fn remembered_choices_are_per_archive_and_case_blind() {
    let a = p(r"C:\remembered\A.zip");
    choose_encoding(&a, Some(Encoding::Cp866));
    set_password(&a, Some(Secret("pw".into())));
    let same = p(r"c:\REMEMBERED\a.zip");
    assert_eq!(chosen_encoding(&same), Some(Encoding::Cp866));
    assert_eq!(password(&same), Some(Secret("pw".into())));
    assert_eq!(chosen_encoding(&p(r"C:\remembered\b.zip")), None);
    assert_eq!(format!("{:?}", Secret("pw".into())), "Secret");
}

#[test]
fn operations_map_their_paths() {
    let op = ArchiveOp::Extract { archives: vec![p(r"C:\a.zip")], dest: Some(p(r"C:\out")), place: Place::Smart };
    let moved = op.map_paths(|x| FsPath::parse(&x.display().replace("C:", "D:")));
    assert_eq!(moved, Some(ArchiveOp::Extract { archives: vec![p(r"D:\a.zip")], dest: Some(p(r"D:\out")), place: Place::Smart }));
}

#[test]
fn old_unpacked_copies_are_swept_and_fresh_ones_and_loose_files_stay() {
    let root = std::env::temp_dir().join(format!("flit-sweep-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("123-1-copy-0/inner")).unwrap();
    std::fs::write(root.join("123-1-copy-0/inner/a.txt"), b"a").unwrap();
    std::fs::write(root.join("note.txt"), b"n").unwrap();
    let now = std::time::SystemTime::now();
    assert_eq!(sweep_temp(&root, TEMP_KEEP, now), 0, "copies younger than a day stay, they may still be open");
    assert!(root.join("123-1-copy-0").exists());
    assert_eq!(sweep_temp(&root, TEMP_KEEP, now + 2 * TEMP_KEEP), 1);
    assert!(!root.join("123-1-copy-0").exists());
    assert!(root.join("note.txt").exists(), "only folders Flit unpacked into are removed");
    assert_eq!(sweep_temp(&root.join("missing"), TEMP_KEEP, now), 0);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cache_keys_follow_archive_path_semantics() {
    let key = |s: &str| cache_key(&FsPath::parse(s).unwrap());
    assert_ne!(key("/A.zip"), key("/a.zip"));
    assert_eq!(key(r"C:\A.zip"), key(r"c:\a.zip"));
}
