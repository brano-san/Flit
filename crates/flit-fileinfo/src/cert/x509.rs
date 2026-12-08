use crate::der::{hex, items, one, oid_text, Tlv, BITS, INTEGER, OCTETS, OID, SEQUENCE};
use sha1::Digest;

const OID_SUBJECT_KEY_ID: &[u8] = &[0x55, 0x1d, 0x0e];

pub(crate) struct Certificate<'a> {
    pub(crate) whole: &'a [u8],
    pub(crate) serial: Tlv<'a>,
    pub(crate) issuer: Tlv<'a>,
    pub(crate) subject: Tlv<'a>,
    validity: Tlv<'a>,
    key: Option<Tlv<'a>>,
    extensions: Option<Tlv<'a>>,
}

pub(crate) fn parse(cert: Tlv<'_>) -> Option<Certificate<'_>> {
    if cert.tag != SEQUENCE {
        return None;
    }
    let tbs = items(cert.body).next().filter(|t| t.tag == SEQUENCE)?;
    let mut fields = items(tbs.body).skip_while(|t| t.tag == 0xa0);
    let serial = fields.next().filter(|t| t.tag == INTEGER)?;
    let _algorithm = fields.next().filter(|t| t.tag == SEQUENCE)?;
    let issuer = fields.next().filter(|t| t.tag == SEQUENCE)?;
    let validity = fields.next().filter(|t| t.tag == SEQUENCE)?;
    let subject = fields.next().filter(|t| t.tag == SEQUENCE)?;
    let key = fields.next().filter(|t| t.tag == SEQUENCE);
    let extensions = fields.find(|t| t.tag == 0xa3).and_then(|t| one(t.body, SEQUENCE));
    Some(Certificate { whole: cert.whole, serial, issuer, subject, validity, key, extensions })
}

impl<'a> Certificate<'a> {
    pub(crate) fn valid(&self) -> (Option<String>, Option<String>) {
        let mut times = items(self.validity.body).map(crate::der::time);
        (times.next().flatten(), times.next().flatten())
    }

    pub(crate) fn serial_text(&self) -> String {
        serial(self.serial.body)
    }

    pub(crate) fn self_signed(&self) -> bool {
        self.subject.whole == self.issuer.whole
    }

    pub(crate) fn subject_key_id(&self) -> Option<&'a [u8]> {
        items(self.extensions?.body).take(64).find_map(|ext| {
            let mut parts = items(ext.body);
            parts.next().filter(|t| t.tag == OID && t.body == OID_SUBJECT_KEY_ID)?;
            let value = parts.find(|t| t.tag == OCTETS)?;
            one(value.body, OCTETS).map(|t| t.body)
        })
    }

    pub(crate) fn thumbprints(&self) -> (String, String) {
        (hex(&sha1::Sha1::digest(self.whole)), hex(&sha2::Sha256::digest(self.whole)))
    }

    pub(crate) fn public_key(&self) -> Option<String> {
        let key = self.key?;
        let mut parts = items(key.body);
        let algorithm = parts.next().filter(|t| t.tag == SEQUENCE)?;
        let bits = parts.next().filter(|t| t.tag == BITS)?;
        let mut alg = items(algorithm.body);
        let oid = alg.next().filter(|t| t.tag == OID)?.body;
        let params = alg.next();
        let rsa_bits = || {
            let inner = one(bits.body.get(1..)?, SEQUENCE)?;
            let modulus = items(inner.body).next().filter(|t| t.tag == INTEGER)?.body;
            let start = modulus.iter().position(|&b| b != 0)?;
            let first = *modulus.get(start)?;
            Some((modulus.len() - start) * 8 - first.leading_zeros() as usize)
        };
        Some(match oid {
            [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01] => rsa_bits().map_or_else(|| "RSA".to_owned(), |n| format!("RSA {n}-bit")),
            [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0a] => rsa_bits().map_or_else(|| "RSA-PSS".to_owned(), |n| format!("RSA-PSS {n}-bit")),
            [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01] => {
                let curve = params.filter(|p| p.tag == OID).map(|p| p.body);
                let name = match curve {
                    Some([0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07]) => "P-256".to_owned(),
                    Some([0x2b, 0x81, 0x04, 0x00, 0x22]) => "P-384".to_owned(),
                    Some([0x2b, 0x81, 0x04, 0x00, 0x23]) => "P-521".to_owned(),
                    Some([0x2b, 0x81, 0x04, 0x00, 0x0a]) => "secp256k1".to_owned(),
                    Some([0x2b, 0x24, 0x03, 0x03, 0x02, 0x08, 0x01, 0x01, 0x07]) => "brainpoolP256r1".to_owned(),
                    Some([0x2b, 0x24, 0x03, 0x03, 0x02, 0x08, 0x01, 0x01, 0x0b]) => "brainpoolP384r1".to_owned(),
                    Some(other) => oid_text(other),
                    None => return Some("ECDSA".to_owned()),
                };
                format!("ECDSA {name}")
            }
            [0x2b, 0x65, 0x70] => "Ed25519".to_owned(),
            [0x2b, 0x65, 0x71] => "Ed448".to_owned(),
            [0x2b, 0x65, 0x6e] => "X25519".to_owned(),
            [0x2b, 0x65, 0x6f] => "X448".to_owned(),
            [0x2a, 0x86, 0x48, 0xce, 0x38, 0x04, 0x01] => "DSA".to_owned(),
            [0x2a, 0x85, 0x03, 0x07, 0x01, 0x01, 0x01, 0x01] => "GOST R 34.10-2012 256-bit".to_owned(),
            [0x2a, 0x85, 0x03, 0x07, 0x01, 0x01, 0x01, 0x02] => "GOST R 34.10-2012 512-bit".to_owned(),
            other => oid_text(other),
        })
    }
}

pub(crate) fn serial(body: &[u8]) -> String {
    let trimmed = match body {
        [0, rest @ ..] if !rest.is_empty() => rest,
        _ => body,
    };
    hex(trimmed)
}
