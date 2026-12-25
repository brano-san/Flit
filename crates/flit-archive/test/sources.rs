use super::*;

const PACKED: [(Format, &str, Option<&str>); 5] = [(Format::Zip, "zip", None), (Format::Zip, "zip", Some("secret")), (Format::SevenZ, "7z", None), (Format::Tar, "tar", None), (Format::TarGz, "tar.gz", None)];

fn twins(t: &Temp) -> Vec<FsPath> {
    t.write("one/x.txt", b"first");
    t.write("two/x.txt", b"second");
    t.write("two/x (2).txt", b"numbered");
    t.write("one/sub.d/in.txt", b"first folder");
    t.write("two/sub.d/in.txt", b"second folder");
    ["one/x.txt", "two/x.txt", "two/x (2).txt", "one/sub.d", "two/sub.d"].map(|rel| t.fs(rel)).to_vec()
}

fn check_twins(t: &Temp, archive: &FsPath, about: &str) {
    let dest = format!("out-{about}");
    let out = extract(archive, &t.fs(&dest), Place::Here);
    assert!(out.error.is_none(), "{about}: {:?}", out.error);
    for (rel, content) in [("x.txt", &b"first"[..]), ("x (3).txt", b"second"), ("x (2).txt", b"numbered"), ("sub.d/in.txt", b"first folder"), ("sub.d (2)/in.txt", b"second folder")] {
        assert_eq!(t.read(&format!("{dest}/{rel}")), content, "{about}: {rel}");
    }
}

#[test]
fn selected_items_with_one_name_from_different_folders_are_all_packed() {
    for (format, ext, password) in PACKED {
        let t = Temp::new("twins");
        let items = twins(&t);
        let archive = t.fs(&format!("a.{ext}"));
        compress(items, archive.clone(), format, password);
        archive::set_password(&archive, password.map(|p| Secret(p.into())));
        check_twins(&t, &archive, "packed");
        archive::set_password(&archive, None);
    }
}

#[test]
fn added_items_with_one_name_from_different_folders_are_all_packed() {
    for (format, ext, _) in PACKED.into_iter().filter(|(.., password)| password.is_none()) {
        for policy in [Resolve::Replace, Resolve::KeepBoth, Resolve::Skip] {
            let t = Temp::new("add-twins");
            let items = twins(&t);
            t.write("old/other.txt", b"other");
            t.write("old/x.txt", b"old");
            let archive = t.fs(&format!("a.{ext}"));
            compress(vec![t.fs("old/other.txt")], archive.clone(), format, None);
            let out = run(FileOp::Copy { items: items.clone(), dest: archive.clone() }, Resolve::Replace);
            assert!(out.error.is_none(), "{ext}: {:?}", out.error);
            check_twins(&t, &archive, "added");

            let archive = t.fs(&format!("b.{ext}"));
            compress(vec![t.fs("old/x.txt")], archive.clone(), format, None);
            let out = run(FileOp::Copy { items: items[..2].to_vec(), dest: archive.clone() }, policy);
            assert!(out.error.is_none(), "{ext}: {:?}", out.error);
            assert!(extract(&archive, &t.fs("met"), Place::Here).error.is_none());
            let expected: &[(&str, &[u8])] = match policy {
                Resolve::Replace => &[("x.txt", b"first"), ("x (2).txt", b"second")],
                Resolve::KeepBoth => &[("x.txt", b"old"), ("x (2).txt", b"second"), ("x (3).txt", b"first")],
                _ => &[("x.txt", b"old"), ("x (2).txt", b"second")],
            };
            for (name, content) in expected {
                assert_eq!(t.read(&format!("met/{name}")), *content, "{ext} {policy:?}: {name}");
            }
            assert_eq!(fs::read_dir(t.path("met")).unwrap().count(), expected.len(), "{ext} {policy:?}");
        }
    }
}

#[test]
fn numbers_given_to_added_items_step_over_the_names_already_in_the_archive() {
    for (format, ext, _) in PACKED.into_iter().filter(|(.., password)| password.is_none()) {
        let t = Temp::new("add-numbered");
        t.write("old/x.txt", b"old");
        t.write("old/x (2).txt", b"unrelated");
        t.write("one/x.txt", b"first");
        t.write("two/x.txt", b"second");
        for inner in ["", "in"] {
            let archive = t.fs(&format!("a{inner}.{ext}"));
            fs::create_dir_all(t.path("in")).unwrap();
            for name in ["x.txt", "x (2).txt"] {
                fs::copy(t.path("old").join(name), t.path("in").join(name)).unwrap();
            }
            compress(if inner.is_empty() { vec![t.fs("old/x.txt"), t.fs("old/x (2).txt")] } else { vec![t.fs("in")] }, archive.clone(), format, None);
            let dest = if inner.is_empty() { archive.clone() } else { archive.join(inner.as_bytes()) };
            let out = run(FileOp::Copy { items: vec![t.fs("one/x.txt"), t.fs("two/x.txt")], dest }, Resolve::Replace);
            assert!(out.error.is_none(), "{ext}: {:?}", out.error);
            let met = format!("met{inner}");
            assert!(extract(&archive, &t.fs(&met), Place::Here).error.is_none());
            let folder = t.path(&met).join(inner);
            for (name, content) in [("x.txt", &b"first"[..]), ("x (2).txt", b"unrelated"), ("x (3).txt", b"second")] {
                assert_eq!(fs::read(folder.join(name)).unwrap(), content, "{ext} {inner}: {name}");
            }
            assert_eq!(fs::read_dir(folder).unwrap().count(), 3, "{ext} {inner}");
        }
    }
}

#[cfg(unix)]
#[test]
fn names_that_differ_only_by_case_are_not_renumbered() {
    let t = Temp::new("case");
    t.write("src/readme", b"small");
    t.write("src/README", b"large");
    compress(vec![t.fs("src/readme"), t.fs("src/README")], t.fs("a.tar"), Format::Tar, None);
    assert!(extract(&t.fs("a.tar"), &t.fs("out"), Place::Here).error.is_none());
    assert_eq!((t.read("out/readme"), t.read("out/README")), (b"small".to_vec(), b"large".to_vec()));
}

#[cfg(unix)]
#[test]
fn numbered_names_step_over_broken_links() {
    let t = Temp::new("dangling");
    let link = |rel: &str| std::os::unix::fs::symlink("nowhere", t.path(rel)).unwrap();
    t.write("src/a.txt", b"new");
    compress(vec![t.fs("src/a.txt")], t.fs("a.zip"), Format::Zip, None);
    t.write("out/a.txt", b"old");
    link("out/a (2).txt");
    let out = run(FileOp::Archive(ArchiveOp::Extract { archives: vec![t.fs("a.zip")], dest: Some(t.fs("out")), place: Place::Here }), Resolve::KeepBoth);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!((t.read("out/a.txt"), t.read("out/a (3).txt")), (b"old".to_vec(), b"new".to_vec()));
    link("a (2).zip");
    let options = Compression { format: Format::Zip, level: 1, ..Compression::default() };
    let out = run(FileOp::Archive(ArchiveOp::Compress { items: vec![t.fs("src/a.txt")], archive: t.fs("a.zip"), options }), Resolve::KeepBoth);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.items[0].1, t.fs("a (3).zip"));
    for rel in ["out/a (2).txt", "a (2).zip"] {
        assert_eq!(fs::read_link(t.path(rel)).unwrap(), Path::new("nowhere"));
    }
}
