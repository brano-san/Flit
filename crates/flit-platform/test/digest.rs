use super::*;
use flit_core::provider::{OpCtl, Resolve};

struct TempFile(std::path::PathBuf);

impl TempFile {
    fn new(tag: &str, body: &[u8]) -> Self {
        let p = std::env::temp_dir().join(format!("flit-platform-digest-{tag}-{}", std::process::id()));
        std::fs::write(&p, body).unwrap();
        Self(p)
    }
    fn path(&self) -> FsPath {
        FsPath::parse(self.0.to_str().unwrap()).unwrap()
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn all_six_hashes_match_known_vectors() {
    let f = TempFile::new("abc", b"abc");
    let job = Job::detached(Resolve::Skip);
    let got = hash_file(&f.path(), &HashKind::ALL, &job).unwrap();
    assert_eq!(
        got,
        [
            "352441c2",
            "900150983cd24fb0d6963f7d28e17f72",
            "a9993e364706816aba3e25717850c26c9cd0d89d",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7",
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
        ]
    );
    assert_eq!((job.progress().bytes, job.progress().items), (3, 1));
}

#[test]
fn large_files_span_chunks_and_missing_files_fail() {
    let body: Vec<u8> = (0..(CHUNK * 2 + 17)).map(|i| (i % 251) as u8).collect();
    let f = TempFile::new("big", &body);
    let job = Job::detached(Resolve::Skip);
    let got = hash_file(&f.path(), &[HashKind::Crc32], &job).unwrap();
    assert_eq!(got, [format!("{:08x}", crc32fast::hash(&body))]);
    assert_eq!(job.progress().total_bytes, body.len() as u64);
    let gone = FsPath::parse(std::env::temp_dir().join("flit-platform-digest-missing").to_str().unwrap()).unwrap();
    assert!(hash_file(&gone, &[HashKind::Md5], &job).is_err());
}

#[test]
fn a_cancelled_job_stops() {
    let f = TempFile::new("cancel", b"data");
    let ctl = OpCtl::new(Some(Resolve::Skip));
    ctl.cancel();
    let job = Job::new(ctl, Box::new(|_| {}), Box::new(|_| {}));
    assert_eq!(hash_file(&f.path(), &[HashKind::Sha256], &job).unwrap_err().message, CANCELLED);
}

#[test]
fn a_backend_failure_keeps_its_code_and_never_completes_the_item() {
    struct Reject;

    impl FileDigest for Reject {
        fn new(_: HashKind) -> Result<Self, PlatformError> {
            Ok(Self)
        }

        fn update(&mut self, _: &[u8]) -> Result<(), PlatformError> {
            Err(PlatformError::new(73, "update failed"))
        }

        fn finish(self) -> Result<Vec<u8>, PlatformError> {
            Err(PlatformError::new(74, "finish failed"))
        }
    }

    for (name, data, expected) in [("update", &b"abc"[..], 73), ("finish", &b""[..], 74)] {
        let file = TempFile::new(name, data);
        for kinds in [&HashKind::ALL[..1], &HashKind::ALL[..2]] {
            let job = Job::detached(Resolve::Skip);
            let error = hash_open_file::<Reject>(File::open(&file.0).unwrap(), kinds, &job, |e| PlatformError::from_io(&e, e.to_string())).unwrap_err();
            assert_eq!(error.code, expected);
            assert_eq!(job.progress().items, 0);
        }
    }
}

#[test]
fn hashing_an_open_file_includes_bytes_already_read_by_the_caller() {
    let file = TempFile::new("cursor", b"abc");
    for kinds in [&HashKind::ALL[..1], &HashKind::ALL[..2]] {
        let mut f = File::open(&file.0).unwrap();
        f.read_exact(&mut [0]).unwrap();
        let job = Job::detached(Resolve::Skip);
        let got = hash_open_file::<Hasher>(f, kinds, &job, |e| PlatformError::from_io(&e, e.to_string())).unwrap();
        assert_eq!(got[0], "352441c2");
        let p = job.progress();
        assert_eq!((p.bytes, p.total_bytes, p.items, p.total_items), (3, 3, 1, 1));
    }
}
