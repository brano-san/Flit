#[cfg(target_os = "linux")]
#[path = "../../../tools/measure/allocations.rs"]
mod allocations;

#[cfg(target_os = "linux")]
fn main() -> std::io::Result<()> {
    use flit_core::FsPath;
    use flit_platform::Fs;
    use flit_platform_linux::LinuxFs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let t = std::env::temp_dir().join(format!("flit-enumeration-{}", std::process::id()));
    let path = FsPath::parse(t.to_str().ok_or(std::io::ErrorKind::InvalidInput)?).ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::create_dir(&t)?;
    for i in 0..256 {
        let folder = t.join(format!("root/{i:03}"));
        std::fs::create_dir_all(&folder)?;
        std::fs::write(folder.join("item"), [0; 10])?;
        if i % 2 == 0 {
            std::fs::write(folder.join(".hidden"), b"item\n")?;
        }
    }
    let items = [(0, b"root".to_vec())];
    let reports = AtomicUsize::new(0);
    let (calls, bytes) = allocations::count(|| {
        LinuxFs.dir_sizes(&path, &items, &|| true, &|_, stats| {
            assert_eq!((stats.folders, stats.files, stats.size, stats.partial), (256, 384, 3200, false));
            reports.fetch_add(1, Ordering::Relaxed);
        });
    });
    assert_eq!(reports.load(Ordering::Relaxed), 1);
    println!("folder_sizes_256 calls={calls} bytes={bytes} path_bytes={}", t.as_os_str().len());
    std::fs::remove_dir_all(t)
}

#[cfg(not(target_os = "linux"))]
fn main() {}
