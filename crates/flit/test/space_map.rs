use super::*;
use flit_core::ui::space_map::{Report, Totals};
use std::fs;
use std::path::PathBuf;

struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Self {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("flit-map-{name}-{}-{stamp}", std::process::id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn path(&self) -> FsPath {
        FsPath::parse(self.0.to_str().unwrap()).unwrap()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore]
fn repeated_space_map_kinds() {
    let _guard = crate::IO_PROBE.lock().unwrap();
    let mut known = Extensions::default();
    let mut fresh = Vec::new();
    let mut classify = || {
        for i in 0..100_000 {
            let name = [b"a.png", b"b.JPG", b"c.jpg", b"d.PNG"][i % 4];
            assert_eq!(known.kind(name, &mut fresh), [3, 4, 4, 3][i % 4]);
        }
    };
    classify();
    let (calls, bytes) = crate::allocations::count(classify);
    println!("space map kinds calls={calls} bytes={bytes}");
}

#[test]
fn a_scan_counts_nested_files_once_and_reports_missing_and_cancelled_folders() {
    let root = Temp::new("sums");
    let dir = root.0.join("photos");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("a"), [0; 80]).unwrap();
    fs::write(dir.join("b"), [0; 20]).unwrap();
    fs::hard_link(dir.join("a"), dir.join("alias")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&root.0, dir.join("loop")).unwrap();
    for i in 0..300 {
        fs::write(root.0.join(i.to_string()), [1]).unwrap();
    }
    let ctl = OpCtl::new(None);
    let mut r = Report::new();
    scan(&root.path(), &ctl, |batch| r.apply(batch)).unwrap();
    r.measure_logical(true);
    r.sort(0);
    let Totals { bytes, files, .. } = r.totals(0);
    assert_eq!((bytes, files), (400, 302));
    let first = r.children(0)[0];
    assert_eq!(r.totals(first).bytes, 100);
    assert_eq!(r.children(first).len(), 2);
    assert_eq!(r.children(0).len(), 301);
    assert!(!r.partial && !r.folded);
    assert!(scan(&root.path().join(b"missing"), &ctl, |_| {}).is_err());
    ctl.cancel();
    assert_eq!(scan(&root.path(), &ctl, |_| {}).unwrap_err().kind(), io::ErrorKind::Interrupted);
}

#[test]
fn a_large_file_reports_the_space_it_takes_on_disk() {
    let root = Temp::new("disk");
    fs::write(root.0.join("full"), vec![7u8; 300_000]).unwrap();
    let mut r = Report::new();
    scan(&root.path(), &OpCtl::new(None), |batch| r.apply(batch)).unwrap();
    let total = r.totals(0);
    assert_eq!(total.bytes, 300_000);
    assert!((290_000..=400_000).contains(&total.disk), "{total:?}");
}

#[test]
fn extensions_join_case_variants_and_keep_names_without_one_apart() {
    let mut known = Extensions::default();
    let mut fresh = Vec::new();
    let a = known.kind(b"Book.PDF", &mut fresh);
    assert_eq!(a, known.kind(b"file.pdf", &mut fresh));
    assert_ne!(a, known.kind(b"file.txt", &mut fresh));
    assert_eq!(known.kind(b".profile", &mut fresh), NO_EXTENSION);
    assert_eq!(known.kind(b"README", &mut fresh), NO_EXTENSION);
    assert_eq!(fresh, ["pdf", "txt"]);
}

#[test]
fn only_paths_that_are_gone_are_reported_missing() {
    let root = Temp::new("gone");
    fs::write(root.0.join("here"), b"1").unwrap();
    let base = root.path();
    assert_eq!(missing(vec![(3, base.join(b"here")), (5, base.join(b"gone"))]), [5]);
}
