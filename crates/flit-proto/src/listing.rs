use crate::transport::ProtoError;
use flit_core::listing::attr;
use flit_core::{Listing, Meta};
use serde::{Deserialize, Serialize};

pub const WIRE_ATTRS: u32 = attr::DIR | attr::HIDDEN | attr::SYSTEM | attr::READONLY | attr::LINK | attr::EXEC;

pub fn check_name(name: &[u8], windows_names: bool) -> Result<(), ProtoError> {
    if name.len() > u16::MAX as usize {
        return Err(ProtoError::Invalid("entry name is too long for a listing"));
    }
    let forbidden = |b: u8| b == b'/' || b == 0 || (windows_names && (b == b'\\' || b == b':'));
    if name.is_empty() || name == b"." || name == b".." || name.iter().any(|&b| forbidden(b)) {
        return Err(ProtoError::Invalid("entry name is empty, a dot entry or contains a separator or NUL"));
    }
    Ok(())
}

pub fn check_meta(meta: &Meta) -> Result<(), ProtoError> {
    if meta.attrs & !WIRE_ATTRS != 0 {
        return Err(ProtoError::Invalid("entry carries attribute bits a peer may not set"));
    }
    Ok(())
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub struct WireEntry {
    pub name_len: u32,
    pub meta: Meta,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct EntryBatch {
    #[serde(with = "name_bytes")]
    pub names: Vec<u8>,
    pub entries: Vec<WireEntry>,
}

mod name_bytes {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() {
            bytes.serialize(s)
        } else {
            s.serialize_bytes(bytes)
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        struct Names;

        impl serde::de::Visitor<'_> for Names {
            type Value = Vec<u8>;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a buffer of entry names")
            }

            fn visit_bytes<E>(self, bytes: &[u8]) -> Result<Vec<u8>, E> {
                Ok(bytes.to_vec())
            }
        }

        if d.is_human_readable() {
            Vec::deserialize(d)
        } else {
            d.deserialize_byte_buf(Names)
        }
    }
}

impl EntryBatch {
    pub fn push(&mut self, name: &[u8], meta: Meta) {
        self.names.extend_from_slice(name);
        self.entries.push(WireEntry { name_len: name.len() as u32, meta });
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self, windows_names: bool) -> Result<impl Iterator<Item = (&[u8], Meta)> + '_, ProtoError> {
        let mismatch = || ProtoError::Invalid("name lengths do not match the name buffer");
        let mut rest = self.names.as_slice();
        for e in &self.entries {
            let (name, tail) = rest.split_at_checked(e.name_len as usize).ok_or_else(mismatch)?;
            check_name(name, windows_names)?;
            check_meta(&e.meta)?;
            rest = tail;
        }
        if !rest.is_empty() {
            return Err(mismatch());
        }
        let mut off = 0;
        Ok(self.entries.iter().map(move |e| {
            let name = &self.names[off..off + e.name_len as usize];
            off += e.name_len as usize;
            (name, e.meta)
        }))
    }

    pub fn append_to(&self, l: &mut Listing, windows_names: bool) -> Result<(), ProtoError> {
        let entries = self.entries(windows_names)?;
        let fits = |old: usize, extra: usize| old.checked_add(extra).is_some_and(|n| u32::try_from(n).is_ok());
        if !fits(l.names.len(), self.names.len()) || !fits(l.entries.len(), self.entries.len()) {
            return Err(ProtoError::Invalid("entry batch exceeds the listing capacity"));
        }
        self.entries.iter().try_fold(l.total, |total, e| total.checked_add(e.meta.size)).ok_or(ProtoError::Invalid("listing size overflow"))?;
        l.entries.reserve(self.entries.len());
        l.names.reserve(self.names.len());
        for (name, meta) in entries {
            l.push(name, meta);
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "../test/listing.rs"]
mod tests;
