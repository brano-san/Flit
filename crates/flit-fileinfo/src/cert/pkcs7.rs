use super::x509;
use crate::der::{digest_name, items, one, tlv, Tlv, GENERALIZED_TIME, OCTETS, OID, SEQUENCE, SET};

const MAX_CERTIFICATES: usize = 256;
const MAX_SIGNERS: usize = 64;
pub(crate) const OID_SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02];
pub(crate) const OID_ENVELOPED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x03];
pub(crate) const OID_AUTH_ENVELOPED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x10, 0x01, 0x17];
const OID_SIGNING_TIME: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x05];
const OID_COUNTERSIGNATURE: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x06];
const OID_TIMESTAMP_TOKEN: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x10, 0x02, 0x0e];
const OID_MS_TIMESTAMP_TOKEN: &[u8] = &[0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x03, 0x03, 0x01];
const OID_NESTED_SIGNATURE: &[u8] = &[0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x04, 0x01];

pub(crate) struct ContentInfo<'a> {
    pub(crate) kind: &'a [u8],
    pub(crate) content: Option<Tlv<'a>>,
}

pub(crate) fn content_info(der: &[u8]) -> Option<ContentInfo<'_>> {
    let info = one(der, SEQUENCE)?;
    let mut parts = items(info.body);
    let kind = parts.next().filter(|t| t.tag == OID)?.body;
    let content = parts.next().filter(|t| t.tag == 0xa0).and_then(|w| tlv(w.body)).map(|(t, _)| t);
    Some(ContentInfo { kind, content })
}

pub(crate) struct SignedData<'a> {
    pub(crate) content_type: &'a [u8],
    pub(crate) content: Option<&'a [u8]>,
    pub(crate) digests: Vec<&'static str>,
    pub(crate) certificates: Vec<Tlv<'a>>,
    pub(crate) signers: Vec<Signer<'a>>,
}

pub(crate) fn signed_data(der: &[u8]) -> Option<SignedData<'_>> {
    let info = content_info(der)?;
    if info.kind != OID_SIGNED_DATA {
        return None;
    }
    let data = info.content.filter(|t| t.tag == SEQUENCE)?;
    let mut out = SignedData { content_type: &[], content: None, digests: Vec::new(), certificates: Vec::new(), signers: Vec::new() };
    for (i, item) in items(data.body).enumerate() {
        match (i, item.tag) {
            (1, SET) => {
                for algorithm in items(item.body).take(16) {
                    if let Some(name) = items(algorithm.body).next().filter(|t| t.tag == OID).and_then(|t| digest_name(t.body)) {
                        if !out.digests.contains(&name) {
                            out.digests.push(name);
                        }
                    }
                }
            }
            (2, SEQUENCE) => {
                let mut parts = items(item.body);
                out.content_type = parts.next().filter(|t| t.tag == OID).map_or(&[], |t| t.body);
                out.content = parts.next().filter(|t| t.tag == 0xa0).and_then(|w| tlv(w.body)).map(|(t, _)| if t.tag == OCTETS { t.body } else { t.whole });
            }
            (3.., 0xa0) => out.certificates = items(item.body).filter(|c| c.tag == SEQUENCE).take(MAX_CERTIFICATES).collect(),
            (3.., SET) => out.signers = items(item.body).filter(|s| s.tag == SEQUENCE).take(MAX_SIGNERS).map(signer).collect(),
            _ => {}
        }
    }
    Some(out)
}

#[derive(Default)]
pub(crate) struct Signer<'a> {
    pub(crate) issuer: Option<Tlv<'a>>,
    pub(crate) serial: Option<Tlv<'a>>,
    pub(crate) key_id: Option<&'a [u8]>,
    pub(crate) digest: Option<&'static str>,
    auth: Option<&'a [u8]>,
    unauth: Option<&'a [u8]>,
}

fn signer(info: Tlv<'_>) -> Signer<'_> {
    let mut out = Signer::default();
    for (i, item) in items(info.body).enumerate() {
        match (i, item.tag) {
            (1, SEQUENCE) => {
                let mut id = items(item.body);
                out.issuer = id.next().filter(|t| t.tag == SEQUENCE);
                out.serial = id.next();
            }
            (1, 0x80) => out.key_id = Some(item.body),
            (2, SEQUENCE) => out.digest = items(item.body).next().filter(|t| t.tag == OID).and_then(|t| digest_name(t.body)),
            (3.., 0xa0) => out.auth = Some(item.body),
            (3.., 0xa1) => out.unauth = Some(item.body),
            _ => {}
        }
    }
    out
}

fn attribute<'a>(attributes: &'a [u8], oid: &[u8]) -> Option<Tlv<'a>> {
    items(attributes).filter(|a| a.tag == SEQUENCE).find_map(|a| {
        let mut parts = items(a.body);
        let key = parts.next()?;
        let values = parts.next()?;
        (key.tag == OID && key.body == oid && values.tag == SET).then_some(values)
    })
}

impl<'a> Signer<'a> {
    pub(crate) fn certificate(&self, certificates: &[Tlv<'a>]) -> Option<x509::Certificate<'a>> {
        certificates.iter().filter_map(|c| x509::parse(*c)).find(|c| match (self.issuer, self.serial, self.key_id) {
            (Some(issuer), Some(serial), _) => c.issuer.whole == issuer.whole && c.serial.whole == serial.whole,
            (_, _, Some(key_id)) => c.subject_key_id() == Some(key_id),
            _ => false,
        })
    }

    pub(crate) fn signed_at(&self) -> Option<String> {
        if let Some(at) = self.own_time() {
            return Some(at);
        }
        let unauth = self.unauth?;
        if let Some(at) = attribute(unauth, OID_COUNTERSIGNATURE).and_then(|set| items(set.body).take(8).find_map(|c| signer(c).own_time())) {
            return Some(at);
        }
        [OID_TIMESTAMP_TOKEN, OID_MS_TIMESTAMP_TOKEN].iter().filter_map(|oid| attribute(unauth, oid)).find_map(|set| {
            items(set.body).take(8).find_map(|token| {
                let data = signed_data(token.whole)?;
                data.content.and_then(token_time).or_else(|| data.signers.first().and_then(Signer::own_time))
            })
        })
    }

    fn own_time(&self) -> Option<String> {
        self.auth.and_then(|a| attribute(a, OID_SIGNING_TIME)).and_then(|set| items(set.body).find_map(crate::der::time))
    }

    pub(crate) fn nested(&self) -> Vec<SignedData<'a>> {
        self.unauth.and_then(|u| attribute(u, OID_NESTED_SIGNATURE)).map(|set| items(set.body).take(8).filter_map(|n| signed_data(n.whole)).collect()).unwrap_or_default()
    }
}

fn token_time(content: &[u8]) -> Option<String> {
    let info = one(content, SEQUENCE)?;
    items(info.body).take(8).find(|t| t.tag == GENERALIZED_TIME).and_then(crate::der::time)
}
