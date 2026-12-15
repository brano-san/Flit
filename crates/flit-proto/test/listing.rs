use super::*;

#[test]
fn linux_names_roundtrip_verbatim() {
    let mut b = EntryBatch::default();
    let names: [&[u8]; 5] = [b"plain", b"\xFF\xFEnot-utf8", "отчёт 🎉".as_bytes(), br"back\slash:colon?", b"\x01ctl"];
    for (i, n) in names.iter().enumerate() {
        b.push(n, Meta { size: i as u64, ..Default::default() });
    }
    let wire = postcard::to_stdvec(&b).unwrap();
    let back: EntryBatch = postcard::from_bytes(&wire).unwrap();
    let mut l = Listing::default();
    back.append_to(&mut l, false).unwrap();
    for (i, n) in names.iter().enumerate() {
        assert_eq!(l.name(i as u32), *n);
        assert_eq!(l.entries[i].size, i as u64);
    }
}

#[test]
fn packed_names_match_the_legacy_byte_sequence_in_both_directions() {
    #[derive(Serialize, Deserialize)]
    struct Legacy {
        names: Vec<u8>,
        entries: Vec<WireEntry>,
    }

    let mut batch = EntryBatch::default();
    for len in [0, 1, 127, 128, 16383, 16384, 65535] {
        batch.push(&vec![0xff; len], Meta { size: len as u64, ..Meta::default() });
        let old = Legacy { names: batch.names.clone(), entries: batch.entries.clone() };
        let encoded = postcard::to_stdvec(&batch).unwrap();
        assert_eq!(encoded, postcard::to_stdvec(&old).unwrap());
        assert_eq!(postcard::from_bytes::<EntryBatch>(&encoded).unwrap(), batch);
        assert_eq!(postcard::from_bytes::<Legacy>(&encoded).unwrap().names, old.names);
        assert!(postcard::from_bytes::<EntryBatch>(&encoded[..encoded.len() / 2]).is_err());
    }
}

#[test]
fn wire_names_must_fit_the_listing_without_truncation() {
    let name = vec![b'a'; u16::MAX as usize];
    let mut batch = EntryBatch::default();
    batch.push(&name, Meta::default());
    let mut listing = Listing::default();
    batch.append_to(&mut listing, false).unwrap();
    assert_eq!(listing.name(0), name);
    batch.push(&[name.as_slice(), b"b"].concat(), Meta::default());
    let decoded: EntryBatch = postcard::from_bytes(&postcard::to_stdvec(&batch).unwrap()).unwrap();
    assert!(decoded.append_to(&mut listing, false).is_err());
    assert!(decoded.entries(true).is_err());
    assert_eq!(listing.len(), 1);
    assert_eq!(listing.names, name);
}

#[test]
fn a_batch_cannot_overflow_the_existing_listing_size() {
    let mut listing = Listing::default();
    listing.push(b"saved", Meta { size: 2, ..Meta::default() });
    let mut batch = EntryBatch::default();
    batch.push(b"first", Meta { size: 1, ..Meta::default() });
    batch.push(b"second", Meta { size: u64::MAX - 2, ..Meta::default() });
    assert!(batch.append_to(&mut listing, false).is_err());
    assert_eq!(listing.len(), 1);
    assert_eq!(listing.total, 2);
}

#[test]
fn malformed_batches_do_not_reserve_or_append_partial_entries() {
    let mut listing = Listing::default();
    listing.push(b"saved", Meta::default());
    let capacities = (listing.names.capacity(), listing.entries.capacity());
    let mut batch = EntryBatch::default();
    for _ in 0..64 {
        batch.push(b"report", Meta::default());
    }
    batch.names.push(b'x');
    assert!(batch.append_to(&mut listing, false).is_err());
    assert_eq!((listing.names.capacity(), listing.entries.capacity()), capacities);
    assert_eq!(listing.len(), 1);
    batch.names.pop();
    batch.append_to(&mut listing, false).unwrap();
    assert_eq!(listing.len(), 65);
    assert_eq!(listing.name(0), b"saved");
    assert_eq!(listing.name(64), b"report");
}

#[test]
fn hostile_batches_rejected() {
    for evil in [&b".."[..], b".", b"a/b", b"", b"nul\0"] {
        let mut b = EntryBatch::default();
        b.push(b"ok", Meta::default());
        b.push(evil, Meta::default());
        assert!(b.entries(false).is_err(), "{evil:?}");
        assert!(b.entries(true).is_err(), "{evil:?}");
    }
    let mut b = EntryBatch::default();
    b.push(b"abc", Meta::default());
    b.entries[0].name_len = 99;
    assert!(b.entries(false).is_err());
    b.entries[0].name_len = u32::MAX;
    b.entries.push(WireEntry { name_len: 4, meta: Meta::default() });
    assert!(b.entries(false).is_err(), "length sum must not wrap");
}

#[test]
fn windows_names_reject_backslash_and_colon() {
    for evil in [&br"..\..\Windows"[..], br"a\b", b"file.txt:stream", b"C:"] {
        let mut b = EntryBatch::default();
        b.push(evil, Meta::default());
        assert!(b.entries(false).is_ok(), "{evil:?}");
        assert!(b.entries(true).is_err(), "{evil:?}");
    }
}

#[test]
fn internal_attribute_bits_rejected() {
    for bit in [attr::DELETED, attr::SIZE_KNOWN, attr::VOLUME, 1 << 20] {
        let mut b = EntryBatch::default();
        b.push(b"x", Meta { attrs: attr::DIR | bit, ..Default::default() });
        assert!(b.entries(false).is_err(), "{bit:#x}");
    }
    let mut b = EntryBatch::default();
    b.push(b"x", Meta { attrs: WIRE_ATTRS, ..Default::default() });
    assert!(b.entries(true).is_ok());
}
