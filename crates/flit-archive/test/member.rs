use super::*;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("flit-archive-member-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const PAGES: [(&str, &[u8]); 3] = [("comic/002.jpg", b"second page"), ("comic/001.jpg", b"first"), ("ComicInfo.xml", b"<ComicInfo/>")];

fn listed(path: &Path) -> Vec<(String, u64)> {
    let mut v: Vec<_> = members(path).unwrap().into_iter().map(|m| (m.name.replace('\\', "/"), m.size)).collect();
    v.sort();
    v
}

fn check(path: &Path) {
    assert_eq!(listed(path), vec![("ComicInfo.xml".to_owned(), 12), ("comic/001.jpg".to_owned(), 5), ("comic/002.jpg".to_owned(), 11)]);
    let names = members(path).unwrap();
    let second = names.iter().find(|m| m.name.ends_with("002.jpg")).unwrap();
    assert_eq!(read_member(path, &second.name, 64).unwrap(), b"second page");
    assert_eq!(read_member(path, "ComicInfo.xml", 64).unwrap(), b"<ComicInfo/>");
    assert!(read_member(path, &second.name, 4).is_err());
    assert!(read_member(path, "missing.jpg", 64).is_err());
}

#[test]
fn members_are_listed_and_read_from_zip_tar_7z_and_rar() {
    let s = Scratch::new("formats");

    let zip_path = s.0.join("a.cbr");
    let mut z = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
    z.add_directory("comic/", zip::write::SimpleFileOptions::default()).unwrap();
    for (name, data) in PAGES {
        z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(data).unwrap();
    }
    z.finish().unwrap();
    check(&zip_path);

    let tar_path = s.0.join("a.cbt");
    let mut t = tar::Builder::new(fs::File::create(&tar_path).unwrap());
    for (name, data) in PAGES {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        t.append_data(&mut h, name, data).unwrap();
    }
    t.into_inner().unwrap().flush().unwrap();
    check(&tar_path);

    let sz_path = s.0.join("a.cb7");
    let mut w = sevenz_rust2::ArchiveWriter::create(&sz_path).unwrap();
    let entries = PAGES.iter().map(|(name, _)| sevenz_rust2::ArchiveEntry::new_file(name)).collect();
    let readers = PAGES.iter().map(|(_, data)| sevenz_rust2::SourceReader::from(*data)).collect();
    w.push_archive_entries(entries, readers).unwrap();
    w.finish().unwrap();
    check(&sz_path);

    let rar_path = s.0.join("a.rar");
    let rar: Vec<(&str, &[u8], bool)> = vec![("comic", b"", true), ("comic\\002.jpg", PAGES[0].1, false), ("comic\\001.jpg", PAGES[1].1, false), ("ComicInfo.xml", PAGES[2].1, false)];
    fs::write(&rar_path, crate::tests::raw_rar(&rar)).unwrap();
    check(&rar_path);
}

#[test]
fn solid_data_before_the_member_counts_against_the_cap() {
    let s = Scratch::new("solid");
    let path = s.0.join("solid.7z");
    let big = vec![7u8; 4096];
    let mut w = sevenz_rust2::ArchiveWriter::create(&path).unwrap();
    let entries = vec![sevenz_rust2::ArchiveEntry::new_file("big.bin"), sevenz_rust2::ArchiveEntry::new_file("small.txt")];
    let readers = vec![sevenz_rust2::SourceReader::from(big.as_slice()), sevenz_rust2::SourceReader::from(&b"tiny"[..])];
    w.push_archive_entries(entries, readers).unwrap();
    w.finish().unwrap();
    assert!(read_member(&path, "small.txt", 1024).is_err());
    assert_eq!(read_member(&path, "small.txt", 8192).unwrap(), b"tiny");
}

#[test]
fn damaged_and_foreign_files_fail_cleanly() {
    let s = Scratch::new("damaged");
    let path = s.0.join("x.cbz");
    fs::write(&path, b"PK\x03\x04 not really a zip").unwrap();
    assert!(members(&path).is_err());
    assert!(read_member(&path, "a", 10).is_err());
    fs::write(&path, b"plain text").unwrap();
    assert!(members(&path).is_err());
}
