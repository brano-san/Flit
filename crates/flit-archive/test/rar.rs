pub struct Packed<'a> {
    pub name: &'a str,
    pub data: &'a [u8],
    pub flags: u16,
    pub host: u8,
    pub attr: u32,
    pub size: u32,
    pub crc: u32,
    pub salt: &'a [u8],
}

const WINDOWS: u8 = 2;

pub fn packed<'a>(name: &'a str, data: &'a [u8]) -> Packed<'a> {
    Packed { name, data, flags: 0, host: WINDOWS, attr: 0x20, size: data.len() as u32, crc: crc32fast::hash(data), salt: &[] }
}

pub fn volume(main: u16, entries: &[Packed<'_>], more: bool) -> Vec<u8> {
    let block = |body: &[u8]| {
        let crc = (crc32fast::hash(body) & 0xFFFF) as u16;
        [&crc.to_le_bytes()[..], body].concat()
    };
    let mut out = b"Rar!\x1a\x07\x00".to_vec();
    out.extend(block(&[&[0x73][..], &main.to_le_bytes(), &[13, 0, 0, 0, 0, 0, 0, 0]].concat()));
    for e in entries {
        let mut h = vec![0x74];
        h.extend_from_slice(&(0x8000 | e.flags).to_le_bytes());
        h.extend_from_slice(&((32 + e.name.len() + e.salt.len()) as u16).to_le_bytes());
        h.extend_from_slice(&(e.data.len() as u32).to_le_bytes());
        h.extend_from_slice(&e.size.to_le_bytes());
        h.push(e.host);
        h.extend_from_slice(&e.crc.to_le_bytes());
        h.extend_from_slice(&0x5821_0000u32.to_le_bytes());
        h.extend_from_slice(&[if e.salt.is_empty() { 20 } else { 29 }, 0x30]);
        h.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
        h.extend_from_slice(&e.attr.to_le_bytes());
        h.extend_from_slice(e.name.as_bytes());
        h.extend_from_slice(e.salt);
        out.extend(block(&h));
        out.extend_from_slice(e.data);
    }
    out.extend(block(&[0x7B, u8::from(more), 0x40, 7, 0]));
    out
}

pub fn raw_rar(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
    let entries: Vec<_> = entries.iter().map(|&(name, data, dir)| if dir { Packed { flags: 0xE0, attr: 0x10, ..packed(name, data) } } else { packed(name, data) }).collect();
    volume(0, &entries, false)
}
