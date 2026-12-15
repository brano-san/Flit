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
fn zip_member_lookup_preserves_lossy_names_and_first_match() {
    let s = Scratch::new("lossy");
    let path = s.0.join("names.zip");
    let zip = crate::tests::raw_zip(&[(b"\xff.txt", b"first", 0), (b"\xfe.txt", b"second", 0)]);
    fs::write(&path, zip).unwrap();
    assert_eq!(members(&path).unwrap().iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["�.txt", "�.txt"]);
    assert_eq!(read_member(&path, "�.txt", 10).unwrap(), b"first");
}

#[test]
fn tar_skips_reuse_buffered_blocks_and_keep_the_logical_position() {
    let s = Scratch::new("skip");
    let path = s.0.join("blocks");
    let data: Vec<u8> = (0..64).collect();
    fs::write(&path, data).unwrap();
    let mut reader = ArchiveReader::new(BufReader::with_capacity(16, File::open(path).unwrap()));
    let mut buf = [0; 4];
    reader.read_exact(&mut buf).unwrap();
    assert_eq!(reader.seek(SeekFrom::Start(8)).unwrap(), 8);
    assert_eq!(reader.file.buffer().len(), 8);
    reader.read_exact(&mut buf).unwrap();
    assert_eq!(buf, [8, 9, 10, 11]);
    assert_eq!(reader.seek(SeekFrom::Current(4)).unwrap(), 16);
    reader.read_exact(&mut buf).unwrap();
    assert_eq!(reader.seek(SeekFrom::Current(25)).unwrap(), 45);
    reader.read_exact(&mut buf).unwrap();
    assert_eq!(buf, [45, 46, 47, 48]);
    assert_eq!(reader.seek(SeekFrom::Current(-9)).unwrap(), 40);
    assert_eq!(reader.seek(SeekFrom::End(-2)).unwrap(), 62);
    assert_eq!(reader.read(&mut buf).unwrap(), 2);
    assert_eq!(reader.stream_position().unwrap(), 64);
}

fn truncated_tar(s: &Scratch) -> PathBuf {
    let path = s.0.join("truncated.tar");
    let mut tar = tar::Builder::new(File::create(&path).unwrap());
    let mut header = tar::Header::new_gnu();
    header.set_size(65537);
    header.set_mode(0o644);
    tar.append_data(&mut header, "large", io::repeat(7).take(65537)).unwrap();
    tar.into_inner().unwrap().set_len(16384).unwrap();
    path
}

#[test]
fn tar_member_rejects_a_short_payload_even_when_the_header_fits_the_limit() {
    let s = Scratch::new("short-member");
    let path = truncated_tar(&s);
    assert!(read_member(&path, "large", 65537).is_err());
}

#[test]
fn tar_index_rejects_a_skip_past_the_end_of_a_truncated_file() {
    let s = Scratch::new("truncated");
    let path = truncated_tar(&s);
    let archive = flit_core::FsPath::parse(path.to_str().unwrap()).unwrap();
    assert!(crate::preview(&archive).is_err());
}

#[test]
fn tar_members_after_empty_large_and_extended_entries_remain_readable() {
    let s = Scratch::new("tar-sizes");
    let path = s.0.join("sizes.tar");
    let long = format!("{}tail.txt", "folder/".repeat(24));
    let mut tar = tar::Builder::new(File::create(&path).unwrap());
    for (name, size) in [("empty", 0), ("small", 7), ("large", 65537), (&long, 12), ("last", 3)] {
        let mut header = tar::Header::new_gnu();
        header.set_size(size);
        header.set_mode(0o644);
        tar.append_data(&mut header, name, io::repeat(size as u8).take(size)).unwrap();
    }
    drop(tar.into_inner().unwrap());
    let items = members(&path).unwrap();
    assert_eq!(items.iter().map(|m| m.size).collect::<Vec<_>>(), [0, 7, 65537, 12, 3]);
    assert_eq!(read_member(&path, &long, 12).unwrap(), [12; 12]);
    assert_eq!(read_member(&path, "last", 3).unwrap(), [3; 3]);
    assert!(read_member(&path, "large", 65536).is_err());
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
