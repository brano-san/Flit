use super::*;
use std::fs;

#[test]
#[ignore]
fn repeated_space_map_kinds() {
    let _guard = crate::IO_PROBE.lock().unwrap();
    let mut report = Report::new();
    let mut ids = HashMap::new();
    let mut classify = || {
        for i in 0..100_000 {
            let name = [b"a.png", b"b.JPG", b"c.jpg", b"d.PNG"][i % 4];
            assert_eq!(kind(name, &mut report.kinds, &mut ids), [3, 4, 4, 3][i % 4]);
        }
    };
    classify();
    let (calls, bytes) = crate::allocations::count(classify);
    println!("space map kinds calls={calls} bytes={bytes}");
}

#[test]
fn space_map_sums_nested_files_limits_tiny_tiles_and_cancels() {
    let root = std::env::temp_dir().join(format!("flit-map-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    fs::create_dir(&root).unwrap();
    let dir = root.join("photos");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("a"), [0; 80]).unwrap();
    fs::write(dir.join("b"), [0; 20]).unwrap();
    fs::hard_link(dir.join("a"), dir.join("alias")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&root, dir.join("loop")).unwrap();
    for i in 0..300 {
        fs::write(root.join(i.to_string()), [1]).unwrap();
    }
    let ctl = OpCtl::new(None);
    let path = FsPath::parse(root.to_str().unwrap()).unwrap();
    let mut progress = (0, 0);
    let result = scan(&path, &ctl, |n, b| progress = (n, b)).unwrap();
    assert_eq!(progress, (302, 400));
    assert_eq!(result.items[0].bytes, 400);
    let first = result.children(0)[0];
    assert_eq!(result.items[first as usize].bytes, 100);
    assert_eq!(result.children(first).len(), 2);
    assert_eq!(result.children(0).len(), 301);
    assert!(!result.partial);
    assert!(scan(&path.join(b"missing"), &ctl, |_, _| {}).is_err());
    ctl.cancel();
    assert_eq!(scan(&path, &ctl, |_, _| {}).unwrap_err().kind(), io::ErrorKind::Interrupted);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn space_map_groups_case_variants_but_not_unnamed_extensions() {
    let mut r = Report::new();
    let mut ids = HashMap::new();
    let a = kind(b"Book.PDF", &mut r.kinds, &mut ids);
    assert_eq!(a, kind(b"file.pdf", &mut r.kinds, &mut ids));
    assert_ne!(a, kind(b"file.txt", &mut r.kinds, &mut ids));
    assert_eq!(kind(b".profile", &mut r.kinds, &mut ids), 1);
    assert_eq!(kind(b"README", &mut r.kinds, &mut ids), 1);
    r.push(0, b"Book.PDF", a, 42);
    r.push(0, b"file.pdf", a, 0);
    r.finish(&OpCtl::new(None));
    let sum = &r.kinds[r.ranking[0] as usize];
    assert_eq!((sum.files, sum.bytes), (2, 42));
}
