use super::*;
use crate::{Kind, Label};
use sha1::Digest;

pub(crate) const SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
pub(crate) const SHA512: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03];

pub(crate) fn der(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let body: Vec<u8> = parts.concat();
    let mut out = vec![tag];
    match body.len() {
        n if n < 0x80 => out.push(n as u8),
        n if n < 0x100 => out.extend([0x81, n as u8]),
        n => out.extend([0x82, (n >> 8) as u8, n as u8]),
    }
    out.extend(body);
    out
}

pub(crate) fn oid(bytes: &[u8]) -> Vec<u8> {
    der(0x06, &[bytes])
}

pub(crate) fn name(cn: &str, o: &str) -> Vec<u8> {
    let common = der(0x31, &[&der(0x30, &[&oid(&[0x55, 4, 3]), &der(0x0c, &[cn.as_bytes()])])]);
    let org = der(0x31, &[&der(0x30, &[&oid(&[0x55, 4, 10]), &der(0x13, &[o.as_bytes()])])]);
    der(0x30, &[&common, &org])
}

fn rsa_key(bits: usize) -> Vec<u8> {
    let mut modulus = vec![0u8; bits / 8 + 1];
    modulus[1] = 0xc5;
    let public = der(0x30, &[&der(0x02, &[&modulus]), &der(0x02, &[&[1, 0, 1]])]);
    der(0x30, &[&der(0x30, &[&oid(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1]), &[0x05, 0x00]]), &der(0x03, &[&[0], &public])])
}

fn ec_key() -> Vec<u8> {
    let point = [vec![0, 4], vec![7; 64]].concat();
    der(0x30, &[&der(0x30, &[&oid(&[0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1]), &oid(&[0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7])]), &der(0x03, &[&point])])
}

pub(crate) fn certificate(serial: &[u8], issuer: &[u8], subject: &[u8], key: &[u8], skid: Option<&[u8]>) -> Vec<u8> {
    let alg = der(0x30, &[&oid(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 11])]);
    let validity = der(0x30, &[&der(0x17, &[b"240101000000Z"]), &der(0x18, &[b"20340101120000Z"])]);
    let extensions = skid.map(|id| der(0xa3, &[&der(0x30, &[&der(0x30, &[&oid(&[0x55, 0x1d, 0x0e]), &der(0x04, &[&der(0x04, &[id])])])])])).unwrap_or_default();
    let tbs = der(0x30, &[&der(0xa0, &[&der(0x02, &[&[2]])]), &der(0x02, &[serial]), &alg, issuer, &validity, subject, key, &extensions]);
    der(0x30, &[&tbs, &alg, &der(0x03, &[&[0, 1, 2]])])
}

pub(crate) fn signer(sid: &[u8], digest: &[u8], signed_at: Option<&[u8]>) -> Vec<u8> {
    let attrs = signed_at.map(|t| der(0xa0, &[&der(0x30, &[&oid(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 5]), &der(0x31, &[&der(0x17, &[t])])])])).unwrap_or_default();
    der(0x30, &[&der(0x02, &[&[1]]), sid, &der(0x30, &[&oid(digest)]), &attrs, &der(0x30, &[&oid(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1])]), &der(0x04, &[&[9; 16]])])
}

pub(crate) fn issuer_serial(issuer: &[u8], serial: &[u8]) -> Vec<u8> {
    der(0x30, &[issuer, &der(0x02, &[serial])])
}

pub(crate) fn signed(content: Option<&[u8]>, digest: &[u8], certs: &[Vec<u8>], signers: &[Vec<u8>]) -> Vec<u8> {
    let data_oid = oid(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 7, 1]);
    let encap = match content {
        Some(c) => der(0x30, &[&data_oid, &der(0xa0, &[&der(0x04, &[c])])]),
        None => der(0x30, &[&data_oid]),
    };
    let certs = if certs.is_empty() { Vec::new() } else { der(0xa0, &[&certs.concat()]) };
    let body = der(0x30, &[&der(0x02, &[&[1]]), &der(0x31, &[&der(0x30, &[&oid(digest)])]), &encap, &certs, &der(0x31, &[&signers.concat()])]);
    der(0x30, &[&oid(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 7, 2]), &der(0xa0, &[&body])])
}

fn root() -> Vec<u8> {
    let me = name("Alpha Root", "Alpha Org");
    certificate(&[0x00, 0xab, 0xcd], &me, &me, &rsa_key(2048), None)
}

fn leaf() -> Vec<u8> {
    certificate(&[0x42], &name("Alpha Root", "Alpha Org"), &name("Leaf Signer", "Alpha Org"), &ec_key(), Some(&[0xde, 0xad]))
}

fn pem(label: &str, der: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for chunk in der.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |acc, (i, &b)| acc | (u32::from(b) << (16 - 8 * i)));
        for i in 0..4 {
            text.push(if i <= chunk.len() { ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char } else { '=' });
        }
    }
    let lines: Vec<&str> = text.as_bytes().chunks(64).map(|c| std::str::from_utf8(c).unwrap()).collect();
    format!("-----BEGIN {label}-----\n{}\n-----END {label}-----\n", lines.join("\n"))
}

fn value(found: &Found, section: Section, field: Field) -> Option<String> {
    found.groups.iter().filter(|g| g.section == section).flat_map(|g| g.rows.iter()).find(|(l, _)| *l == Label::Field(field)).map(|(_, v)| v.clone())
}

fn values(found: &Found, section: Section, field: Field) -> Vec<String> {
    found.groups.iter().filter(|g| g.section == section).flat_map(|g| g.rows.iter()).filter(|(l, _)| *l == Label::Field(field)).map(|(_, v)| v.clone()).collect()
}

#[test]
fn certificate_file_lists_its_details() {
    let cert = root();
    let found = parse(&cert).unwrap();
    assert_eq!(found.groups.len(), 1);
    let row = |f| value(&found, Section::Certificate, f);
    assert_eq!(row(Field::IssuedTo).as_deref(), Some("CN=Alpha Root, O=Alpha Org"));
    assert_eq!(row(Field::Issuer).as_deref(), Some("CN=Alpha Root, O=Alpha Org"));
    assert_eq!(row(Field::ValidFrom).as_deref(), Some("2024-01-01 00:00 UTC"));
    assert_eq!(row(Field::ValidTo).as_deref(), Some("2034-01-01 12:00 UTC"));
    assert_eq!(row(Field::SerialNumber).as_deref(), Some("abcd"));
    assert_eq!(row(Field::PublicKey).as_deref(), Some("RSA 2048-bit"));
    assert_eq!(row(Field::SelfSigned).as_deref(), Some(crate::YES));
    assert_eq!(row(Field::ThumbprintSha1), Some(crate::der::hex(&sha1::Sha1::digest(&cert))));
    assert_eq!(row(Field::ThumbprintSha256), Some(crate::der::hex(&sha2::Sha256::digest(&cert))));
}

#[test]
fn pem_bundle_counts_certificates_and_hides_private_keys() {
    let text = format!("subject=whatever\n{}{}{}", pem("CERTIFICATE", &root()), pem("PRIVATE KEY", b"MIISECRETKEYMATERIAL"), pem("CERTIFICATE", &leaf()));
    let found = parse(text.as_bytes()).unwrap();
    assert_eq!(value(&found, Section::Contents, Field::Certificates).as_deref(), Some("2"));
    assert_eq!(value(&found, Section::Contents, Field::PrivateKey).as_deref(), Some(crate::PRESENT));
    assert_eq!(values(&found, Section::Certificate, Field::PublicKey), ["RSA 2048-bit", "ECDSA P-256"]);
    assert_eq!(values(&found, Section::Certificate, Field::SelfSigned), [crate::YES, crate::NO]);
    let all: String = found.groups.iter().flat_map(|g| g.rows.iter()).map(|(_, v)| v.as_str()).collect();
    assert!(!all.contains("SECRET") && !all.contains("TUlJU0VD"));
}

#[test]
fn private_key_files_show_only_that_they_hold_a_key() {
    let pkcs8 = der(0x30, &[&der(0x02, &[&[0]]), &der(0x30, &[&oid(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1])]), &der(0x04, &[b"secret"])]);
    let found = parse(&pkcs8).unwrap();
    assert_eq!(found.groups.len(), 1);
    assert_eq!(found.groups[0].rows, [(Label::Field(Field::PrivateKey), crate::PRESENT.to_owned())]);
    let found = parse(pem("EC PRIVATE KEY", b"abc").as_bytes()).unwrap();
    assert_eq!(found.groups[0].rows.len(), 1);
}

#[test]
fn signatures_name_their_signers() {
    let issuer = name("Alpha Root", "Alpha Org");
    let one_signer = signer(&issuer_serial(&issuer, &[0x42]), SHA256, Some(b"250203040506Z"));
    let attached = signed(Some(b"hello"), SHA256, &[root(), leaf()], std::slice::from_ref(&one_signer));
    let found = parse(&attached).unwrap();
    let sig = |f| value(&found, Section::Signature, f);
    assert_eq!(sig(Field::SignedContent).as_deref(), Some(crate::ATTACHED));
    assert_eq!(sig(Field::Digest).as_deref(), Some("SHA-256"));
    assert_eq!(sig(Field::Signer).as_deref(), Some("Leaf Signer"));
    assert_eq!(sig(Field::SignedAt).as_deref(), Some("2025-02-03 04:05 UTC"));
    assert_eq!(sig(Field::Certificates).as_deref(), Some("2"));
    assert_eq!(found.groups.iter().filter(|g| g.section == Section::Certificate).count(), 2);
    let detached = signed(None, SHA256, &[leaf()], &[one_signer]);
    let found = parse(pem("PKCS7", &detached).as_bytes()).unwrap();
    assert_eq!(value(&found, Section::Signature, Field::SignedContent).as_deref(), Some(crate::DETACHED));
    assert_eq!(value(&found, Section::Signature, Field::Signer).as_deref(), Some("Leaf Signer"));
}

#[test]
fn signers_without_certificates_fall_back_to_issuer_and_key_id() {
    let by_serial = signer(&issuer_serial(&name("Kernel Key", "Distro"), &[0x00, 0x99]), SHA512, None);
    let by_key = signer(&der(0x80, &[&[0xbe, 0xef]]), SHA256, None);
    let found = parse(&signed(None, SHA512, &[], &[by_serial, by_key])).unwrap();
    assert_eq!(value(&found, Section::Signature, Field::Signer).as_deref(), Some("Kernel Key"));
    assert_eq!(value(&found, Section::Signature, Field::SerialNumber).as_deref(), Some("99"));
    assert_eq!(value(&found, Section::Signature, Field::KeyId).as_deref(), Some("beef"));
    assert_eq!(value(&found, Section::Signature, Field::Digest).as_deref(), Some("SHA-512, SHA-256"));
    assert_eq!(value(&found, Section::Signature, Field::Certificates).as_deref(), Some("0"));
    let with_key_cert = signed(None, SHA256, &[leaf()], &[signer(&der(0x80, &[&[0xde, 0xad]]), SHA256, None)]);
    let found = parse(&with_key_cert).unwrap();
    assert_eq!(value(&found, Section::Signature, Field::Signer).as_deref(), Some("Leaf Signer"));
}

#[test]
fn certificate_only_containers_are_bundles() {
    let bundle = signed(None, SHA256, &[leaf()], &[]);
    let found = parse(&bundle).unwrap();
    assert_eq!(value(&found, Section::Contents, Field::Format).as_deref(), Some("PKCS#7 certificate bundle"));
    assert_eq!(value(&found, Section::Contents, Field::Certificates).as_deref(), Some("1"));
    assert!(found.groups.iter().all(|g| g.section != Section::Signature));
    let armored: String = pem("X", &root()).lines().filter(|l| !l.starts_with("-----")).collect::<Vec<_>>().join("\r\n");
    assert!(parse(armored.as_bytes()).is_some());
}

#[test]
fn names_choose_the_kind() {
    assert_eq!(crate::kind_of_name(b"dummy.KO.xz"), Some(Kind::Program));
    assert_eq!(crate::kind_of_name(b"notes.xz"), None);
    assert_eq!(crate::kind_of_name(b"a.p7s"), Some(Kind::Certificate));
    assert_eq!(crate::kind(b"PEM"), Some(Kind::Certificate));
    assert_eq!(crate::kind_of_name(b"loop.ko"), Some(Kind::Program));
    assert_eq!(crate::kind_of_name(b"README"), None);
}

#[test]
fn garbage_is_rejected() {
    assert!(parse(b"").is_none());
    assert!(parse(b"hello world").is_none());
    assert!(parse(&[0x30, 0x03, 0x02, 0x01, 0x05]).is_none());
    assert!(parse(b"-----BEGIN CERTIFICATE-----\n!!!!\n-----END CERTIFICATE-----").is_none());
}

#[test]
fn truncated_and_corrupted_inputs_never_panic() {
    let issuer = name("Alpha Root", "Alpha Org");
    let blob = signed(Some(b"x"), SHA256, &[root(), leaf()], &[signer(&issuer_serial(&issuer, &[0x42]), SHA256, Some(b"250203040506Z"))]);
    let text = pem("PKCS7", &blob);
    for input in [blob.clone(), text.into_bytes()] {
        for cut in 0..input.len() {
            let _ = parse(&input[..cut]);
        }
        let mut seed = 0x1234_5678_9abc_def1u64;
        for _ in 0..2000 {
            let mut bytes = input.clone();
            for _ in 0..4 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let at = (seed as usize) % bytes.len();
                bytes[at] = (seed >> 40) as u8;
            }
            let _ = parse(&bytes);
        }
    }
}

#[test]
#[ignore]
fn fixtures_from_env() {
    let Ok(dir) = std::env::var("FLIT_FILEINFO_FIXTURES") else { return };
    let mut stack = vec![std::path::PathBuf::from(dir)];
    let mut files = Vec::new();
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    for path in files {
        println!("=== {}", path.display());
        match crate::read(&path, 256) {
            Some(info) => {
                for group in &info.groups {
                    println!("[{:?}]", group.section);
                    for (label, value) in &group.rows {
                        println!("  {label:?} = {value}");
                    }
                }
                if let Some(cover) = &info.cover {
                    println!("cover: {}x{}", cover.width, cover.height);
                }
            }
            None => println!("None"),
        }
    }
}
