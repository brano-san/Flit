const MAX_ITEMS: usize = 4096;

pub(crate) const SEQUENCE: u8 = 0x30;
pub(crate) const SET: u8 = 0x31;
pub(crate) const OID: u8 = 0x06;
pub(crate) const INTEGER: u8 = 0x02;
pub(crate) const OCTETS: u8 = 0x04;
pub(crate) const BITS: u8 = 0x03;
pub(crate) const UTC_TIME: u8 = 0x17;
pub(crate) const GENERALIZED_TIME: u8 = 0x18;

#[derive(Clone, Copy)]
pub(crate) struct Tlv<'a> {
    pub(crate) tag: u8,
    pub(crate) body: &'a [u8],
    pub(crate) whole: &'a [u8],
}

pub(crate) fn tlv(buf: &[u8]) -> Option<(Tlv<'_>, &[u8])> {
    let tag = *buf.first()?;
    if tag & 0x1f == 0x1f {
        return None;
    }
    let first = *buf.get(1)?;
    let (len, head) = if first < 0x80 {
        (usize::from(first), 2)
    } else {
        let n = usize::from(first & 0x7f);
        if n == 0 || n > 4 {
            return None;
        }
        let mut len = 0usize;
        for i in 0..n {
            len = (len << 8) | usize::from(*buf.get(2 + i)?);
        }
        (len, 2 + n)
    };
    let end = head.checked_add(len)?;
    let whole = buf.get(..end)?;
    Some((Tlv { tag, body: whole.get(head..)?, whole }, buf.get(end..)?))
}

pub(crate) fn one(buf: &[u8], tag: u8) -> Option<Tlv<'_>> {
    tlv(buf).map(|(t, _)| t).filter(|t| t.tag == tag)
}

pub(crate) struct Items<'a>(&'a [u8], usize);

impl<'a> Iterator for Items<'a> {
    type Item = Tlv<'a>;

    fn next(&mut self) -> Option<Tlv<'a>> {
        if self.1 >= MAX_ITEMS {
            return None;
        }
        let (item, rest) = tlv(self.0)?;
        self.0 = rest;
        self.1 += 1;
        Some(item)
    }
}

pub(crate) fn items(body: &[u8]) -> Items<'_> {
    Items(body, 0)
}

pub(crate) fn time(t: Tlv<'_>) -> Option<String> {
    let s = std::str::from_utf8(t.body).ok()?;
    let digits = |from: usize, to: usize| -> Option<u32> {
        let part = s.get(from..to)?;
        part.bytes().all(|b| b.is_ascii_digit()).then(|| part.parse().ok()).flatten()
    };
    let (year, at) = match t.tag {
        UTC_TIME => {
            let yy = digits(0, 2)?;
            (if yy < 50 { 2000 + yy } else { 1900 + yy }, 2)
        }
        GENERALIZED_TIME => (digits(0, 4)?, 4),
        _ => return None,
    };
    let (month, day, hour, minute) = (digits(at, at + 2)?, digits(at + 2, at + 4)?, digits(at + 4, at + 6)?, digits(at + 6, at + 8)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }
    Some(format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC"))
}

pub(crate) fn text(t: Tlv<'_>) -> Option<String> {
    let s = match t.tag {
        0x0c | 0x12 | 0x13 | 0x16 | 0x1a => String::from_utf8_lossy(t.body).into_owned(),
        0x14 => t.body.iter().map(|&b| char::from(b)).collect(),
        0x1e => String::from_utf16_lossy(&t.body.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes([c[0], c[1]])).collect::<Vec<_>>()),
        0x1c => t.body.as_chunks::<4>().0.iter().filter_map(|c| char::from_u32(u32::from_be_bytes([c[0], c[1], c[2], c[3]]))).collect(),
        _ => return None,
    };
    let s = s.trim().to_owned();
    (!s.is_empty()).then_some(s)
}

fn attribute_name(oid: &[u8]) -> Option<&'static str> {
    Some(match oid {
        [0x55, 0x04, 0x03] => "CN",
        [0x55, 0x04, 0x05] => "SERIALNUMBER",
        [0x55, 0x04, 0x06] => "C",
        [0x55, 0x04, 0x07] => "L",
        [0x55, 0x04, 0x08] => "ST",
        [0x55, 0x04, 0x09] => "STREET",
        [0x55, 0x04, 0x0a] => "O",
        [0x55, 0x04, 0x0b] => "OU",
        [0x55, 0x04, 0x0c] => "T",
        [0x55, 0x04, 0x2a] => "G",
        [0x55, 0x04, 0x04] => "SN",
        [0x55, 0x04, 0x61] => "organizationIdentifier",
        [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x01] => "E",
        [0x09, 0x92, 0x26, 0x89, 0x93, 0xf2, 0x2c, 0x64, 0x01, 0x19] => "DC",
        [0x09, 0x92, 0x26, 0x89, 0x93, 0xf2, 0x2c, 0x64, 0x01, 0x01] => "UID",
        _ => return None,
    })
}

pub(crate) fn name_parts(name: Tlv<'_>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for rdn in items(name.body).take(64) {
        for pair in items(rdn.body).take(16) {
            let mut parts = items(pair.body);
            let (Some(oid), Some(value)) = (parts.next(), parts.next()) else { continue };
            let Some(value) = text(value) else { continue };
            let key = attribute_name(oid.body).map_or_else(|| oid_text(oid.body), str::to_owned);
            out.push((key, value));
        }
    }
    out
}

pub(crate) fn short_name(name: Tlv<'_>) -> Option<String> {
    let parts = name_parts(name);
    let find = |key: &str| parts.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    find("CN").or_else(|| find("O")).or_else(|| find("OU")).or_else(|| parts.first().map(|(_, v)| v.clone()))
}

pub(crate) fn distinguished(name: Tlv<'_>) -> Option<String> {
    let mut parts = name_parts(name);
    parts.reverse();
    parts.sort_by_key(|(k, _)| k != "CN");
    let text = parts.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(", ");
    (!text.is_empty()).then_some(text)
}

pub(crate) fn oid_text(oid: &[u8]) -> String {
    let mut out = Vec::new();
    let mut value: u64 = 0;
    for &b in oid.iter().take(64) {
        value = (value << 7) | u64::from(b & 0x7f);
        if b & 0x80 != 0 {
            if value > u64::MAX >> 8 {
                return "?".to_owned();
            }
            continue;
        }
        if out.is_empty() {
            let first = (value / 40).min(2);
            out.push(first);
            out.push(value - first * 40);
        } else {
            out.push(value);
        }
        value = 0;
    }
    out.iter().map(u64::to_string).collect::<Vec<_>>().join(".")
}

pub(crate) fn digest_name(oid: &[u8]) -> Option<&'static str> {
    Some(match oid {
        [0x2b, 0x0e, 0x03, 0x02, 0x1a] => "SHA-1",
        [0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01] => "SHA-256",
        [0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02] => "SHA-384",
        [0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03] => "SHA-512",
        [0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x04] => "SHA-224",
        [0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x08] => "SHA3-256",
        [0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x09] => "SHA3-384",
        [0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x0a] => "SHA3-512",
        [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x02, 0x05] => "MD5",
        [0x2a, 0x85, 0x03, 0x07, 0x01, 0x01, 0x02, 0x02] => "GOST R 34.11-2012 (256)",
        [0x2a, 0x85, 0x03, 0x07, 0x01, 0x01, 0x02, 0x03] => "GOST R 34.11-2012 (512)",
        [0x2a, 0x81, 0x1c, 0xcf, 0x55, 0x01, 0x83, 0x11] => "SM3",
        _ => return None,
    })
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;

    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}
