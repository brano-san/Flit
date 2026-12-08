use super::*;

fn status(path: &std::path::Path) -> Option<String> {
    let path = FsPath::parse(&path.to_string_lossy())?;
    rows(&path).into_iter().find(|(label, _)| label == S::FileinfoSignatureStatus.t()).map(|(_, value)| value)
}

fn windows_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
}

#[test]
fn system_libraries_are_signed_through_the_windows_catalog_or_embedded() {
    let kernel = status(&windows_dir().join("System32").join("kernel32.dll"));
    assert!(kernel == Some(S::FileinfoSignatureCatalog.t().to_owned()) || kernel == Some(S::FileinfoSignatureValid.t().to_owned()), "{kernel:?}");
}

#[test]
fn a_changed_or_unsigned_file_never_reads_as_valid() {
    let dir = std::env::temp_dir().join(format!("flit-signature-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let plain = dir.join("plain.exe");
    let _ = std::fs::write(&plain, b"MZ not really a program");
    assert_eq!(status(&plain), Some(S::FileinfoSignatureNone.t().to_owned()));
    if let Ok(mut bytes) = std::fs::read(windows_dir().join("explorer.exe")) {
        let middle = bytes.len() / 2;
        bytes[middle] ^= 0x5A;
        let changed = dir.join("changed.exe");
        let _ = std::fs::write(&changed, &bytes);
        let seen = status(&changed);
        assert!(seen != Some(S::FileinfoSignatureValid.t().to_owned()) && seen != Some(S::FileinfoSignatureCatalog.t().to_owned()), "{seen:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
