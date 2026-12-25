use super::*;
use std::os::unix::fs::PermissionsExt;

fn mode(path: PathBuf) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

fn set(t: &Temp, rel: &str, mode: u32) -> FsPath {
    t.write(rel, rel.as_bytes());
    fs::set_permissions(t.path(rel), fs::Permissions::from_mode(mode)).unwrap();
    t.fs(rel)
}

fn reference(t: &Temp, mode: u32) -> u32 {
    use std::os::unix::fs::OpenOptionsExt;
    let path = t.path(&format!("reference-{mode:o}"));
    let _ = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(mode).open(&path).unwrap();
    self::mode(path)
}

fn unix_rar(t: &Temp) -> FsPath {
    let entry = |name, mode: u32| rar::Packed { host: 3, attr: 0o100_000 | mode, ..rar::packed(name, b"content") };
    t.write("a.rar", &rar::volume(0, &[entry("run.sh", 0o755), entry("open.txt", 0o666), entry("all.sh", 0o777), entry("private.key", 0o600)], false));
    t.fs("a.rar")
}

#[test]
fn an_item_opened_inside_an_archive_is_not_executable_and_a_copied_one_is() {
    let t = Temp::new("open-modes");
    let script = set(&t, "run.sh", 0o755);
    let mut archives = vec![unix_rar(&t)];
    for (format, ext) in [(Format::Zip, "zip"), (Format::SevenZ, "7z"), (Format::Tar, "tar"), (Format::TarGz, "tar.gz")] {
        let archive = t.fs(&format!("a.{ext}"));
        compress(vec![script.clone()], archive.clone(), format, None);
        archives.push(archive);
    }
    for archive in archives {
        let item = archive.join(b"run.sh");
        let opened = run(FileOp::Archive(ArchiveOp::Open { item: item.clone() }), Resolve::Skip);
        assert!(opened.error.is_none(), "{archive:?}: {:?}", opened.error);
        let path = std_path(&opened.items[0].1);
        let opened = mode(path.clone());
        let _ = fs::remove_dir_all(path.parent().unwrap());
        assert_eq!(opened, reference(&t, 0o644), "{archive:?}");
        assert!(run(FileOp::Copy { items: vec![item], dest: t.fs("copied") }, Resolve::Replace).error.is_none());
        assert_eq!(mode(t.path("copied/run.sh")), reference(&t, 0o755), "{archive:?}");
        fs::remove_file(t.path("copied/run.sh")).unwrap();
    }
}

#[test]
fn files_from_a_unix_rar_respect_the_umask() {
    let t = Temp::new("rar-umask");
    assert!(extract(&unix_rar(&t), &t.fs("out"), Place::Here).error.is_none());
    for (name, archived) in [("run.sh", 0o755), ("open.txt", 0o666), ("all.sh", 0o777), ("private.key", 0o600)] {
        assert_eq!(mode(t.path("out").join(name)), reference(&t, archived), "{name}");
    }
}

#[test]
fn unix_permissions_survive_packing_adding_and_extracting() {
    for (format, ext, password) in [(Format::Zip, "zip", None), (Format::Zip, "zip", Some("secret")), (Format::SevenZ, "7z", None), (Format::Tar, "tar", None), (Format::TarGz, "tar.gz", None)] {
        let t = Temp::new("modes");
        let items = vec![set(&t, "run.sh", 0o755), set(&t, "plain.txt", 0o644), set(&t, "private.key", 0o600), set(&t, "locked.txt", 0o444), set(&t, "setuid", 0o4755)];
        fs::create_dir(t.path("folder")).unwrap();
        fs::set_permissions(t.path("folder"), fs::Permissions::from_mode(0o750)).unwrap();
        let archive = t.fs(&format!("a.{ext}"));
        compress([items, vec![t.fs("folder")]].concat(), archive.clone(), format, password);
        if password.is_none() {
            let later = set(&t, "later.sh", 0o755);
            assert!(run(FileOp::Copy { items: vec![later], dest: archive.clone() }, Resolve::Replace).error.is_none());
        }
        let index = {
            archive::set_password(&archive, password.map(|p| Secret(p.into())));
            index::open(&archive, 0).unwrap()
        };
        let stored = |name: &str| index.items.iter().find(|i| i.path == name).unwrap().mode;
        assert_eq!((stored("run.sh"), stored("private.key"), stored("folder")), (Some(0o755), Some(0o600), Some(0o750)), "{ext}");
        let out = extract(&archive, &t.fs("out"), Place::Here);
        archive::set_password(&archive, None);
        assert!(out.error.is_none(), "{ext}: {:?}", out.error);
        for (name, expected) in [("run.sh", 0o755), ("plain.txt", 0o644), ("private.key", 0o600), ("locked.txt", 0o644), ("setuid", 0o755)] {
            assert_eq!(mode(t.path("out").join(name)), reference(&t, expected), "{ext}: {name}");
        }
        if password.is_none() {
            assert_eq!(mode(t.path("out/later.sh")), reference(&t, 0o755), "{ext}");
        }
    }
}

#[test]
fn an_archived_setuid_bit_is_not_restored_and_an_unknown_mode_stays_readable() {
    let t = Temp::new("setuid");
    let mut tar = tar::Builder::new(fs::File::create(t.path("a.tar")).unwrap());
    for (name, mode) in [("setuid", 0o4755), ("zero", 0)] {
        let mut header = tar::Header::new_gnu();
        header.set_size(1);
        header.set_mode(mode);
        tar.append_data(&mut header, name, &b"x"[..]).unwrap();
    }
    tar.into_inner().unwrap();
    assert!(extract(&t.fs("a.tar"), &t.fs("out"), Place::Here).error.is_none());
    t.write("usual", b"x");
    assert_eq!(mode(t.path("out/setuid")) & 0o7111, 0o111);
    assert_eq!(mode(t.path("out/zero")), mode(t.path("usual")));
}
