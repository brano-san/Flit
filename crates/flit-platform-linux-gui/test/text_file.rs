use super::*;
use crate::temp::Temp;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

#[test]
fn a_written_file_keeps_its_links_and_permissions_and_leaves_no_temporary_files() {
    let t = Temp::new("text-file");
    let (real, link) = (t.path().join("dotfiles/list"), t.path().join("config/list"));
    let content = |p: &Path| std::fs::read_to_string(p).unwrap();
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    symlink("../dotfiles/list", &link).unwrap();
    write(&link, "created through a link to a missing file").unwrap();
    assert_eq!(content(&real), "created through a link to a missing file");
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o640)).unwrap();
    write(&link, "replaced").unwrap();
    assert!(link.symlink_metadata().unwrap().is_symlink());
    assert_eq!((content(&real).as_str(), real.metadata().unwrap().mode() & 0o777), ("replaced", 0o640));
    assert_eq!(std::fs::read_dir(real.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn only_a_missing_file_reads_as_absent() {
    let t = Temp::new("text-file-read");
    assert_eq!(read(&t.path().join("none")).unwrap(), None);
    let broken = t.path().join("latin1");
    std::fs::write(&broken, b"caf\xE9").unwrap();
    assert_eq!(read(&broken).unwrap_err().kind(), ErrorKind::InvalidData);
    assert!(read(t.path()).is_err());
}
