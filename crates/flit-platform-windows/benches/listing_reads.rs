#[cfg(windows)]
fn main() -> std::io::Result<()> {
    use flit_core::sort::CaseMode;
    use flit_core::{FsPath, ListingBuilder};
    use flit_platform::Fs;
    use flit_platform_windows::NtFs;

    let root = std::env::temp_dir().join(format!("flit-listing-{}", std::process::id()));
    let path = FsPath::parse(root.to_str().ok_or(std::io::ErrorKind::InvalidInput)?).ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::create_dir(&root)?;
    for i in 0..10_000 {
        std::fs::write(root.join(format!("file_{i:05}.txt")), [])?;
    }
    let mut batches = 0;
    let mut count = |_: &ListingBuilder<'_>| {
        batches += 1;
        true
    };
    let mut builder = ListingBuilder::new(CaseMode::Insensitive, &mut count);
    NtFs.read_dir(&path, &mut builder).map_err(|e| std::io::Error::other(format!("{e:?}")))?;
    assert_eq!(builder.listing.len(), 10_000);
    drop(builder);
    println!("listing_10k batches={batches}");
    std::fs::remove_dir_all(root)
}

#[cfg(not(windows))]
fn main() {}
