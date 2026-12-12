use super::*;

#[test]
fn space_map_sums_nested_files_limits_tiny_tiles_and_cancels() {
    let root = std::env::temp_dir().join(format!("flit-map-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    fs::create_dir(&root).unwrap();
    let dir = root.join("photos");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("a"), [0; 80]).unwrap();
    fs::write(dir.join("b"), [0; 20]).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&root, dir.join("loop")).unwrap();
    for i in 0..300 {
        fs::write(root.join(i.to_string()), [1]).unwrap();
    }
    let ctl = OpCtl::new(None);
    let result = scan(&root, &ctl).unwrap();
    assert_eq!(result.items[0].bytes, 100);
    assert_eq!(result.items.len(), LIMIT + 1);
    assert_eq!(result.items.iter().map(|i| i.bytes).sum::<u64>(), 400);
    assert!(!result.partial);
    assert!(scan(&root.join("missing"), &ctl).is_err());
    ctl.cancel();
    assert_eq!(scan(&root, &ctl).unwrap_err().kind(), io::ErrorKind::Interrupted);
    fs::remove_dir_all(&root).unwrap();
}
