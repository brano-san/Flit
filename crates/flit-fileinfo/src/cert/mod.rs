use crate::der::{distinguished, hex, items, one, short_name, INTEGER, OCTETS, OID, SEQUENCE};
use crate::{Field, Found, Section};
use std::fs::File;
use std::path::Path;

pub(crate) mod pkcs7;
pub(crate) mod x509;

const MAX_FILE: usize = 8 << 20;
const MAX_BLOBS: usize = 512;
const MAX_SHOWN: usize = 16;
const MAX_SIGNERS_SHOWN: usize = 8;

pub(crate) const EXTENSIONS: &[&str] = &["p7s", "p7m", "p7b", "p7c", "cer", "crt", "der", "pem"];

pub(crate) fn handles(ext: &[u8]) -> bool {
    EXTENSIONS.iter().any(|e| e.as_bytes() == ext)
}

pub(crate) fn read(file: &mut File, _path: &Path) -> Option<Found> {
    let bytes = crate::read_head(file, MAX_FILE)?;
    parse(&bytes)
}

pub(crate) fn parse(bytes: &[u8]) -> Option<Found> {
    let (blobs, private_key) = blobs(bytes);
    let mut found = Found::default();
    describe(&blobs, private_key, &mut found);
    (!found.groups.is_empty()).then_some(found)
}

fn blobs(bytes: &[u8]) -> (Vec<Vec<u8>>, bool) {
    if bytes.first() == Some(&SEQUENCE) {
        return (vec![bytes.to_vec()], false);
    }
    let text = String::from_utf8_lossy(bytes);
    if text.contains("-----BEGIN ") {
        return pem(&text);
    }
    match base64(&text) {
        Some(der) if der.first() == Some(&SEQUENCE) => (vec![der], false),
        _ => (Vec::new(), false),
    }
}

fn pem(text: &str) -> (Vec<Vec<u8>>, bool) {
    const BEGIN: &str = "-----BEGIN ";
    let mut out = Vec::new();
    let mut private_key = false;
    let mut rest = text;
    for _ in 0..4096 {
        let Some(after) = rest.find(BEGIN).and_then(|at| rest.get(at + BEGIN.len()..)) else { break };
        let Some((label, body)) = after.find("-----").and_then(|end| Some((after.get(..end)?.trim(), after.get(end + 5..)?))) else { break };
        let secret = label.contains("PRIVATE KEY");
        private_key |= secret;
        let marker = format!("-----END {label}-----");
        let Some(stop) = body.find(&marker) else { break };
        let wanted = matches!(label, "CERTIFICATE" | "X509 CERTIFICATE" | "TRUSTED CERTIFICATE" | "PKCS7" | "PKCS #7 SIGNED DATA" | "CMS");
        if wanted && !secret && out.len() < MAX_BLOBS {
            let armored: String = body.get(..stop).unwrap_or_default().lines().filter(|l| !l.contains(':')).collect();
            if let Some(der) = base64(&armored) {
                out.push(der);
            }
        }
        rest = body.get(stop + marker.len()..).unwrap_or_default();
    }
    (out, private_key)
}

fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            c if c.is_ascii_whitespace() => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    (!out.is_empty()).then_some(out)
}

fn describe(blobs: &[Vec<u8>], mut private_key: bool, found: &mut Found) {
    let mut certificates = Vec::new();
    let mut bundles = 0usize;
    for blob in blobs {
        if let Some(info) = pkcs7::content_info(blob) {
            if info.kind == pkcs7::OID_SIGNED_DATA {
                if let Some(data) = pkcs7::signed_data(blob) {
                    if data.signers.is_empty() {
                        bundles += 1;
                    } else {
                        signature(&data, found);
                    }
                    certificates.extend(data.certificates.iter().filter_map(|c| x509::parse(*c)));
                }
            } else if info.kind == pkcs7::OID_ENVELOPED_DATA || info.kind == pkcs7::OID_AUTH_ENVELOPED_DATA {
                found.field(Section::Contents, Field::Format, "PKCS#7 encrypted data");
            }
            continue;
        }
        if let Some(cert) = one(blob, SEQUENCE).and_then(x509::parse) {
            certificates.push(cert);
        } else if private_key_shape(blob) {
            private_key = true;
        }
    }
    if bundles > 0 {
        found.field(Section::Contents, Field::Format, "PKCS#7 certificate bundle");
    }
    let signed = found.groups.iter().any(|g| g.section == Section::Signature);
    if !signed && (bundles > 0 || certificates.len() > 1) {
        found.field(Section::Contents, Field::Certificates, certificates.len().to_string());
    }
    if private_key {
        found.field(Section::Contents, Field::PrivateKey, crate::PRESENT);
    }
    for cert in certificates.iter().take(MAX_SHOWN) {
        certificate(cert, found);
    }
}

fn private_key_shape(blob: &[u8]) -> bool {
    const PKCS5: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x05];
    let Some(outer) = one(blob, SEQUENCE) else { return false };
    let mut parts = items(outer.body);
    match (parts.next(), parts.next()) {
        (Some(version), Some(next)) if version.tag == INTEGER && matches!(version.body, [0] | [1]) => matches!(next.tag, SEQUENCE | INTEGER | OCTETS),
        (Some(algorithm), Some(data)) if algorithm.tag == SEQUENCE && data.tag == OCTETS => items(algorithm.body).next().is_some_and(|oid| oid.tag == OID && oid.body.starts_with(PKCS5)),
        _ => false,
    }
}

fn signature(data: &pkcs7::SignedData<'_>, found: &mut Found) {
    let attached = data.content.is_some_and(|c| !c.is_empty());
    found.field(Section::Signature, Field::SignedContent, if attached { crate::ATTACHED } else { crate::DETACHED });
    let mut digests: Vec<&str> = data.signers.iter().filter_map(|s| s.digest).collect();
    digests.extend(data.digests.iter().copied());
    digests.dedup();
    let mut unique: Vec<&str> = Vec::new();
    for d in digests {
        if !unique.contains(&d) {
            unique.push(d);
        }
    }
    found.field(Section::Signature, Field::Digest, unique.join(", "));
    for signer in data.signers.iter().take(MAX_SIGNERS_SHOWN) {
        signer_rows(data, signer, found);
    }
    found.field(Section::Signature, Field::Certificates, data.certificates.len().to_string());
}

pub(crate) fn signer_rows(data: &pkcs7::SignedData<'_>, signer: &pkcs7::Signer<'_>, found: &mut Found) {
    match signer.certificate(&data.certificates) {
        Some(cert) => {
            if let Some(name) = short_name(cert.subject) {
                found.field(Section::Signature, Field::Signer, name);
            }
        }
        None => {
            if let Some(name) = signer.issuer.and_then(short_name) {
                found.field(Section::Signature, Field::Signer, name);
            }
            if let Some(serial) = signer.serial {
                found.field(Section::Signature, Field::SerialNumber, x509::serial(serial.body));
            }
            if let Some(key) = signer.key_id {
                found.field(Section::Signature, Field::KeyId, hex(key));
            }
        }
    }
    if let Some(at) = signer.signed_at() {
        found.field(Section::Signature, Field::SignedAt, at);
    }
}

fn certificate(cert: &x509::Certificate<'_>, found: &mut Found) {
    let mut one = Found::default();
    let section = Section::Certificate;
    if let Some(subject) = distinguished(cert.subject) {
        one.field(section, Field::IssuedTo, subject);
    }
    if let Some(issuer) = distinguished(cert.issuer) {
        one.field(section, Field::Issuer, issuer);
    }
    let (from, to) = cert.valid();
    if let Some(from) = from {
        one.field(section, Field::ValidFrom, from);
    }
    if let Some(to) = to {
        one.field(section, Field::ValidTo, to);
    }
    one.field(section, Field::SerialNumber, cert.serial_text());
    if let Some(key) = cert.public_key() {
        one.field(section, Field::PublicKey, key);
    }
    one.field(section, Field::SelfSigned, if cert.self_signed() { crate::YES } else { crate::NO });
    let (sha1, sha256) = cert.thumbprints();
    one.field(section, Field::ThumbprintSha1, sha1);
    one.field(section, Field::ThumbprintSha256, sha256);
    found.groups.extend(one.groups);
}

#[cfg(test)]
#[path = "../../test/cert.rs"]
pub(crate) mod tests;
