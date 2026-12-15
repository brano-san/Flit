#[cfg(windows)]
#[path = "../../../tools/measure/bench.rs"]
mod measure;

#[cfg(windows)]
fn main() -> std::io::Result<()> {
    use flit_core::digest::HashKind;
    use flit_core::provider::Resolve;
    use flit_core::FsPath;
    use flit_platform::{Fs, Job};
    use flit_platform_windows::NtFs;
    use std::io::Write;

    let mut c = criterion::Criterion::default().configure_from_args();
    let file = std::env::temp_dir().join(format!("flit-digest-bench-{}", std::process::id()));
    let path = FsPath::parse(file.to_str().ok_or(std::io::ErrorKind::InvalidInput)?).ok_or(std::io::ErrorKind::InvalidInput)?;
    let mut out = std::fs::File::create_new(&file)?;
    out.write_all(&vec![91; (8 << 20) + 17])?;
    drop(out);
    for (name, kinds) in [("sha256", &[HashKind::Sha256][..]), ("pair", &[HashKind::Crc32, HashKind::Sha256])] {
        let native = || NtFs.hash(&path, kinds, &Job::detached(Resolve::Skip)).unwrap_or_else(measure::fail);
        let portable = || flit_platform::hash_file(&path, kinds, &Job::detached(Resolve::Skip)).unwrap_or_else(measure::fail);
        assert_eq!(native(), portable());
        measure::bench(&mut c, &format!("cng_{name}"), native);
        measure::bench(&mut c, &format!("portable_{name}"), portable);
    }
    std::fs::remove_file(file)
}

#[cfg(not(windows))]
fn main() {}
