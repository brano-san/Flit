use super::{u16le, u32le, Dir, Image};
use crate::cert::pkcs7;
use crate::der::short_name;
use crate::{Field, Found, Section};
use std::io::{Read, Seek};

const MAX_CERTIFICATE: usize = 8 << 20;

pub(super) fn read<R: Read + Seek>(img: &mut Image<'_, R>, dir: Dir, found: &mut Found) {
    let offset = u64::from(dir.rva);
    let size = (dir.size as usize).min(MAX_CERTIFICATE);
    if size < 8 || offset.checked_add(size as u64).is_none_or(|end| end > img.len) {
        return;
    }
    let Some(blob) = crate::read_at(img.r, offset, size) else { return };
    let (Some(length), Some(kind)) = (u32le(&blob, 0), u16le(&blob, 6)) else { return };
    if length < 8 {
        return;
    }
    let body = blob.get(8..(length as usize).min(blob.len())).unwrap_or_default();
    describe(if kind == 2 { parse(body) } else { None }, found);
}

pub(super) fn describe(signed: Option<Signed>, found: &mut Found) {
    let Some(signed) = signed else {
        found.field(Section::Signature, Field::Signature, "Embedded signature");
        return;
    };
    let value = if signed.digests.is_empty() { "Embedded Authenticode signature".to_owned() } else { format!("Embedded Authenticode signature ({})", signed.digests.join(", ")) };
    found.field(Section::Signature, Field::Signature, value);
    if let Some(signer) = signed.signer {
        found.field(Section::Signature, Field::Signer, signer);
    }
    if let Some(at) = signed.signed_at {
        found.field(Section::Signature, Field::SignedAt, at);
    }
}

pub(super) struct Signed {
    pub(super) digests: Vec<&'static str>,
    pub(super) signer: Option<String>,
    pub(super) signed_at: Option<String>,
}

pub(super) fn parse(der: &[u8]) -> Option<Signed> {
    let data = pkcs7::signed_data(der)?;
    let info = data.signers.first()?;
    let mut digests: Vec<&'static str> = info.digest.into_iter().collect();
    for nested in info.nested() {
        if let Some(name) = nested.signers.first().and_then(|s| s.digest) {
            if !digests.contains(&name) {
                digests.push(name);
            }
        }
    }
    let signer = info.certificate(&data.certificates).and_then(|c| short_name(c.subject));
    Some(Signed { digests, signer, signed_at: info.signed_at() })
}
