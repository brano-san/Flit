pub fn raw_rar(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
    let block = |body: &[u8]| {
        let crc = (crc32fast::hash(body) & 0xFFFF) as u16;
        [&crc.to_le_bytes()[..], body].concat()
    };
    let mut out = b"Rar!\x1a\x07\x00".to_vec();
    out.extend(block(&[0x73, 0, 0, 13, 0, 0, 0, 0, 0, 0, 0]));
    for &(name, data, dir) in entries {
        let mut h = vec![0x74];
        h.extend_from_slice(&(0x8000u16 | if dir { 0xE0 } else { 0 }).to_le_bytes());
        h.extend_from_slice(&((32 + name.len()) as u16).to_le_bytes());
        h.extend_from_slice(&(data.len() as u32).to_le_bytes());
        h.extend_from_slice(&(data.len() as u32).to_le_bytes());
        h.push(2);
        h.extend_from_slice(&crc32fast::hash(data).to_le_bytes());
        h.extend_from_slice(&0x5821_0000u32.to_le_bytes());
        h.extend_from_slice(&[20, 0x30]);
        h.extend_from_slice(&(name.len() as u16).to_le_bytes());
        h.extend_from_slice(&(if dir { 0x10u32 } else { 0x20 }).to_le_bytes());
        h.extend_from_slice(name.as_bytes());
        out.extend(block(&h));
        out.extend_from_slice(data);
    }
    out.extend(block(&[0x7B, 0x00, 0x40, 7, 0]));
    out
}
