use crate::fileops::std_path;
use flit_core::digest::HashKind;
use flit_core::FsPath;
use flit_platform::{FileDigest, Job, PlatformError};
use std::fs::File;
use std::os::windows::io::AsRawHandle;
use windows::Win32::Security::Cryptography::*;

enum Digest {
    Crc(crc32fast::Hasher),
    Cng(BCRYPT_HASH_HANDLE, usize),
}

fn status(st: windows::Win32::Foundation::NTSTATUS) -> Result<(), PlatformError> {
    if st.is_ok() {
        Ok(())
    } else {
        Err(PlatformError::new(st.0 as i64, flit_core::i18n::S::ErrorsEngineHashFailed.en()))
    }
}

impl FileDigest for Digest {
    const PARALLEL_READ: bool = true;

    fn new(kind: HashKind) -> Result<Self, PlatformError> {
        let (alg, len) = match kind {
            HashKind::Crc32 => return Ok(Digest::Crc(crc32fast::Hasher::new())),
            HashKind::Md5 => (BCRYPT_MD5_ALG_HANDLE, 16),
            HashKind::Sha1 => (BCRYPT_SHA1_ALG_HANDLE, 20),
            HashKind::Sha256 => (BCRYPT_SHA256_ALG_HANDLE, 32),
            HashKind::Sha384 => (BCRYPT_SHA384_ALG_HANDLE, 48),
            HashKind::Sha512 => (BCRYPT_SHA512_ALG_HANDLE, 64),
        };
        let mut h = BCRYPT_HASH_HANDLE::default();
        status(unsafe { BCryptCreateHash(alg, &mut h, None, None, 0) })?;
        Ok(Digest::Cng(h, len))
    }

    fn update(&mut self, data: &[u8]) -> Result<(), PlatformError> {
        match self {
            Digest::Crc(c) => {
                c.update(data);
                Ok(())
            }
            Digest::Cng(h, _) => status(unsafe { BCryptHashData(*h, data, 0) }),
        }
    }

    fn finish(self) -> Result<Vec<u8>, PlatformError> {
        let bytes = match &self {
            Digest::Crc(c) => c.clone().finalize().to_be_bytes().to_vec(),
            Digest::Cng(h, len) => {
                let mut out = vec![0u8; *len];
                status(unsafe { BCryptFinishHash(*h, &mut out, 0) })?;
                out
            }
        };
        Ok(bytes)
    }
}

impl Drop for Digest {
    fn drop(&mut self) {
        if let Digest::Cng(h, _) = self {
            unsafe {
                let _ = BCryptDestroyHash(*h);
            }
        }
    }
}

pub fn hash_file(file: &FsPath, kinds: &[HashKind], job: &Job) -> Result<Vec<String>, PlatformError> {
    let io = |e: std::io::Error| PlatformError::from_io(&e, flit_core::fmt::io_reason(&e));
    let f = File::open(std_path(file)).map_err(io)?;
    crate::io_priority::idle(windows::Win32::Foundation::HANDLE(f.as_raw_handle()));
    flit_platform::hash_open_file::<Digest>(f, kinds, job, io)
}

#[cfg(test)]
#[path = "../test/digest.rs"]
mod tests;
