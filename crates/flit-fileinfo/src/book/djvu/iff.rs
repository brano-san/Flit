use std::fs::File;

const MAX_CHUNKS: usize = 8192;
const MAX_TOP_CHUNKS: usize = 200_000;

#[derive(Clone, Copy, Debug)]
pub(super) struct Chunk {
    pub id: [u8; 4],
    pub start: usize,
    pub len: usize,
}

pub(super) struct Form {
    pub kind: [u8; 4],
    pub body: Vec<u8>,
    pub chunks: Vec<Chunk>,
}

impl Form {
    pub(super) fn new(kind: [u8; 4], body: Vec<u8>) -> Form {
        let chunks = chunks(&body);
        Form { kind, body, chunks }
    }

    pub(super) fn data(&self, chunk: &Chunk) -> &[u8] {
        self.body.get(chunk.start..chunk.start.saturating_add(chunk.len)).unwrap_or_default()
    }

    pub(super) fn all<'a>(&'a self, id: &[u8; 4]) -> impl Iterator<Item = &'a [u8]> + 'a {
        let id = *id;
        self.chunks.iter().filter(move |c| c.id == id).map(|c| self.data(c))
    }

    pub(super) fn first(&self, id: &[u8; 4]) -> Option<&[u8]> {
        self.all(id).next()
    }
}

pub(super) fn id(bytes: &[u8]) -> Option<[u8; 4]> {
    bytes.get(..4)?.try_into().ok()
}

pub(super) fn be32(bytes: &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?))
}

pub(super) fn chunks(body: &[u8]) -> Vec<Chunk> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while out.len() < MAX_CHUNKS {
        let Some(header) = body.get(at..at + 8) else { break };
        let Some(id) = id(header) else { break };
        let len = be32(&header[4..]).unwrap_or(0) as usize;
        let start = at + 8;
        let len = len.min(body.len().saturating_sub(start));
        out.push(Chunk { id, start, len });
        at = start + len;
        at += at & 1;
    }
    out
}

pub(super) fn walk(file: &mut File, start: u64, end: u64) -> Vec<(u64, [u8; 4], [u8; 4], u64)> {
    let mut out = Vec::new();
    let mut at = start;
    while out.len() < MAX_TOP_CHUNKS && at + 8 <= end {
        let Some(header) = crate::read_at(file, at, 12.min((end - at) as usize)) else { break };
        let (Some(id), Some(len)) = (id(&header), header.get(4..).and_then(be32)) else { break };
        let sub = header.get(8..12).and_then(self::id).unwrap_or(*b"    ");
        out.push((at, id, sub, u64::from(len)));
        at = at + 8 + u64::from(len);
        at += at & 1;
    }
    out
}
