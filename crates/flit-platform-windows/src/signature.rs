use flit_core::i18n::S;
use flit_core::FsPath;
use std::os::windows::io::AsRawHandle;
use windows::core::{w, HRESULT, PCWSTR};
use windows::Win32::Foundation::{FILETIME, HANDLE, HWND};
use windows::Win32::Security::Cryptography::Catalog::{CryptCATAdminAcquireContext2, CryptCATAdminCalcHashFromFileHandle2, CryptCATAdminEnumCatalogFromHash, CryptCATAdminReleaseCatalogContext, CryptCATAdminReleaseContext, CryptCATCatalogInfoFromContext, CATALOG_INFO};
use windows::Win32::Security::Cryptography::{CertGetNameStringW, CERT_CONTEXT, CERT_NAME_ISSUER_FLAG, CERT_NAME_SIMPLE_DISPLAY_TYPE};
use windows::Win32::Security::WinTrust::{
    WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_CATALOG_INFO, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_DATA_UNION_CHOICE, WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL,
    WTD_CHOICE_CATALOG, WTD_CHOICE_FILE, WTD_REVOCATION_CHECK_NONE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
};

const MAX_BYTES: u64 = 1 << 30;
const NO_SIGNATURE: [u32; 4] = [0x800B_0100, 0x800B_0003, 0x800B_0001, 0x8009_6002];
const BAD_DIGEST: u32 = 0x8009_6010;
const UNTRUSTED: [u32; 4] = [0x800B_0109, 0x800B_010A, 0x800B_010D, 0x800B_0004];
const EXPIRED: u32 = 0x800B_0101;
const DISTRUSTED: [u32; 2] = [0x800B_0111, 0x800B_010C];

#[derive(Default)]
struct Outcome {
    status: u32,
    signer: String,
    issuer: String,
    at: i64,
}

pub(crate) fn rows(path: &FsPath) -> Vec<(String, String)> {
    let file = crate::fileops::std_path(path);
    let Ok(handle) = std::fs::File::open(&file) else { return Vec::new() };
    if handle.metadata().map_or(true, |m| m.len() > MAX_BYTES || !m.is_file()) {
        return Vec::new();
    }
    let wide = path.to_wide(false);
    let embedded = unsafe { embedded(&wide, HANDLE(handle.as_raw_handle())) };
    let (outcome, catalog) = match embedded {
        Some(o) if !NO_SIGNATURE.contains(&o.status) => (o, false),
        _ => match unsafe { catalog(&wide, HANDLE(handle.as_raw_handle())) } {
            Some(o) => (o, true),
            None => return vec![(S::FileinfoSignatureStatus.t().to_owned(), S::FileinfoSignatureNone.t().to_owned())],
        },
    };
    describe(&outcome, catalog)
}

fn describe(o: &Outcome, catalog: bool) -> Vec<(String, String)> {
    let status = match o.status {
        0 if catalog => S::FileinfoSignatureCatalog.t().to_owned(),
        0 => S::FileinfoSignatureValid.t().to_owned(),
        BAD_DIGEST => S::FileinfoSignatureModified.t().to_owned(),
        EXPIRED => S::FileinfoSignatureExpired.t().to_owned(),
        s if UNTRUSTED.contains(&s) => S::FileinfoSignatureUntrusted.t().to_owned(),
        s if DISTRUSTED.contains(&s) => S::FileinfoSignatureDistrusted.t().to_owned(),
        s => flit_core::tr!(S::FileinfoSignatureInvalid, code = format!("0x{s:08X}")),
    };
    let mut rows = vec![(S::FileinfoSignatureStatus.t().to_owned(), status)];
    if !o.signer.is_empty() {
        rows.push((S::FileinfoSignatureSigner.t().to_owned(), o.signer.clone()));
    }
    if !o.issuer.is_empty() && o.issuer != o.signer {
        rows.push((S::FileinfoSignatureIssuer.t().to_owned(), o.issuer.clone()));
    }
    if o.at > 0 {
        let mut at = String::new();
        flit_core::fmt::datetime(&mut at, o.at, <crate::Windows as flit_platform::SystemPlatform>::utc_offset_minutes());
        rows.push((S::FileinfoSignatureSignedAt.t().to_owned(), at));
    }
    rows
}

unsafe fn embedded(path: &[u16], file: HANDLE) -> Option<Outcome> {
    let mut info = WINTRUST_FILE_INFO { cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32, pcwszFilePath: PCWSTR(path.as_ptr()), hFile: file, ..Default::default() };
    verify(WTD_CHOICE_FILE, WINTRUST_DATA_0 { pFile: &mut info })
}

unsafe fn catalog(path: &[u16], file: HANDLE) -> Option<Outcome> {
    for algorithm in [w!("SHA256"), w!("SHA1")] {
        let mut admin = 0isize;
        if CryptCATAdminAcquireContext2(&mut admin, None, algorithm, None, None).is_err() {
            continue;
        }
        let found = member(admin, path, file);
        let _ = CryptCATAdminReleaseContext(admin, 0);
        if found.is_some() {
            return found;
        }
    }
    None
}

unsafe fn member(admin: isize, path: &[u16], file: HANDLE) -> Option<Outcome> {
    let mut len = 0u32;
    let _ = CryptCATAdminCalcHashFromFileHandle2(admin, file, &mut len, None, None);
    if len == 0 || len > 64 {
        return None;
    }
    let mut hash = vec![0u8; len as usize];
    CryptCATAdminCalcHashFromFileHandle2(admin, file, &mut len, Some(hash.as_mut_ptr()), None).ok()?;
    let context = CryptCATAdminEnumCatalogFromHash(admin, &hash, None, None);
    if context == 0 {
        return None;
    }
    let mut cat = CATALOG_INFO { cbStruct: size_of::<CATALOG_INFO>() as u32, ..Default::default() };
    let outcome = if CryptCATCatalogInfoFromContext(context, &mut cat, 0).is_ok() {
        let digits = b"0123456789ABCDEF";
        let mut tag = Vec::with_capacity(hash.len() * 2 + 1);
        for &b in &hash {
            tag.push(u16::from(digits[usize::from(b >> 4)]));
            tag.push(u16::from(digits[usize::from(b & 15)]));
        }
        tag.push(0);
        let mut info = WINTRUST_CATALOG_INFO {
            cbStruct: size_of::<WINTRUST_CATALOG_INFO>() as u32,
            pcwszCatalogFilePath: PCWSTR(cat.wszCatalogFile.as_ptr()),
            pcwszMemberTag: PCWSTR(tag.as_ptr()),
            pcwszMemberFilePath: PCWSTR(path.as_ptr()),
            hMemberFile: file,
            pbCalculatedFileHash: hash.as_mut_ptr(),
            cbCalculatedFileHash: len,
            hCatAdmin: admin,
            ..Default::default()
        };
        verify(WTD_CHOICE_CATALOG, WINTRUST_DATA_0 { pCatalog: &mut info })
    } else {
        None
    };
    let _ = CryptCATAdminReleaseCatalogContext(admin, context, 0);
    outcome
}

unsafe fn verify(choice: WINTRUST_DATA_UNION_CHOICE, subject: WINTRUST_DATA_0) -> Option<Outcome> {
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: choice,
        Anonymous: subject,
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE,
        ..Default::default()
    };
    let status = HRESULT(WinVerifyTrust(HWND::default(), &mut action, (&raw mut data).cast())).0 as u32;
    let mut outcome = Outcome { status, ..Default::default() };
    if !data.hWVTStateData.is_invalid() {
        signer(data.hWVTStateData, &mut outcome);
    }
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    let _ = WinVerifyTrust(HWND::default(), &mut action, (&raw mut data).cast());
    Some(outcome)
}

unsafe fn signer(state: HANDLE, outcome: &mut Outcome) {
    let provider = WTHelperProvDataFromStateData(state);
    if provider.is_null() {
        return;
    }
    let signer = WTHelperGetProvSignerFromChain(provider, 0, false, 0);
    let Some(signer) = signer.as_ref() else { return };
    if let Some(chain) = (signer.csCertChain > 0).then_some(signer.pasCertChain).and_then(|c| c.as_ref()) {
        outcome.signer = name(chain.pCert, 0);
        outcome.issuer = name(chain.pCert, CERT_NAME_ISSUER_FLAG);
    }
    if let Some(stamp) = (signer.csCounterSigners > 0).then_some(signer.pasCounterSigners).and_then(|c| c.as_ref()) {
        outcome.at = ticks(stamp.sftVerifyAsOf);
    }
}

unsafe fn name(cert: *const CERT_CONTEXT, flags: u32) -> String {
    if cert.is_null() {
        return String::new();
    }
    let mut buf = [0u16; 256];
    let n = CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, flags, None, Some(&mut buf)) as usize;
    String::from_utf16_lossy(&buf[..n.saturating_sub(1).min(buf.len())]).trim().to_owned()
}

fn ticks(t: FILETIME) -> i64 {
    ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) as i64
}

#[cfg(test)]
#[path = "../test/signature.rs"]
mod tests;
