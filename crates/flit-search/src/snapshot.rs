use crate::index::{fold_name, Checkpoint, FreshColumns, IndexAttrs, IndexRecord, IndexSink, Order, VolumeIndex, FRESH_CHUNK, KEPT_ATTRS, ROOT, SAME};
use crate::session::SharedIndex;
use flit_core::attr;
use rayon::prelude::*;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

const MAGIC: &[u8; 8] = b"FLITIDX\0";
const VERSION: u32 = 2;
const HEADER_FIXED: usize = MAGIC.len() + 4 + 8 + 8 + 2 + 2 + 1 + 8;
const RECORD_FIXED: usize = 8 + 8 + 8 + 8 + 4 + 2;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

fn fnv_feed(h: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(h, |h, &b| (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3))
}

fn fnv1a(bytes: &[u8]) -> u64 {
    fnv_feed(FNV_OFFSET, bytes)
}

const K: u64 = 0x9e37_79b9_7f4a_7c15;
const LANES: [u64; 4] = [K, K ^ 1, K ^ 2, K ^ 3];

fn mix_blocks(lanes: &mut [u64; 4], bytes: &[u8]) {
    for block in bytes.as_chunks::<32>().0 {
        for (lane, chunk) in lanes.iter_mut().zip(block.as_chunks::<8>().0) {
            let w = u64::from_le_bytes(*chunk);
            *lane = (*lane ^ w).wrapping_mul(K).rotate_left(29);
        }
    }
}

fn fold_lanes(lanes: &[u64; 4], remainder: &[u8], len: u64) -> u64 {
    lanes.iter().fold(fnv1a(remainder) ^ len, |h, &l| (h ^ l).wrapping_mul(K).rotate_left(29))
}

#[cfg(test)]
fn words(bytes: &[u8]) -> u64 {
    let mut lanes = LANES;
    let whole = bytes.len() / 32 * 32;
    mix_blocks(&mut lanes, &bytes[..whole]);
    fold_lanes(&lanes, &bytes[whole..], bytes.len() as u64)
}

#[cfg(test)]
fn checksum(version: u32, body: &[u8]) -> u64 {
    if version == 1 {
        fnv1a(body)
    } else {
        words(body)
    }
}

pub fn file_name(volume: &str) -> String {
    format!("{:016x}.idx", fnv1a(volume.as_bytes()))
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
    out.extend_from_slice(bytes);
}

#[deprecated(note = "Use try_save to handle invalid snapshot headers")]
pub fn save(v: &VolumeIndex, cp: Checkpoint, out: &mut Vec<u8>) {
    let _ = try_save(v, cp, out);
}

fn validate_header(v: &VolumeIndex) -> io::Result<()> {
    if v.id.len() > u16::MAX as usize || v.root.len() > u16::MAX as usize {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "snapshot volume id or root is too long"));
    }
    Ok(())
}

pub fn try_save(v: &VolumeIndex, cp: Checkpoint, out: &mut Vec<u8>) -> io::Result<()> {
    validate_header(v)?;
    out.clear();
    write_snapshot(v, cp, out).map(drop)
}

pub fn save_to<W: Write>(v: &VolumeIndex, cp: Checkpoint, w: W) -> io::Result<W> {
    validate_header(v)?;
    write_snapshot(v, cp, w)
}

fn write_snapshot<W: Write>(v: &VolumeIndex, cp: Checkpoint, w: W) -> io::Result<W> {
    let plan = SavePlan::new(v, cp);
    plan.write(w, |start, bufs| {
        plan.encode(v, start, bufs);
        Ok(())
    })
}

#[derive(Debug)]
pub enum SaveError {
    Changed,
    Io(io::Error),
}

impl From<io::Error> for SaveError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub fn save_shared_to<W: Write>(shared: &SharedIndex, id: &str, cp: Checkpoint, create: impl FnOnce() -> io::Result<W>) -> Result<Option<W>, SaveError> {
    let (revision, epoch, plan) = {
        let engine = shared.read();
        let Some(v) = engine.volumes.iter().find(|v| v.id == id) else { return Ok(None) };
        validate_header(v)?;
        (v.snapshot_revision().clone(), v.epoch, SavePlan::new(v, cp))
    };
    let w = create()?;
    plan.write(w, |start, bufs| {
        let engine = shared.read();
        let v = engine.volumes.iter().find(|v| v.id == id).ok_or(SaveError::Changed)?;
        if v.epoch != epoch || !Arc::ptr_eq(v.snapshot_revision(), &revision) {
            return Err(SaveError::Changed);
        }
        plan.encode(v, start, bufs);
        Ok(())
    })
    .map(Some)
}

struct SavePlan {
    header: Vec<u8>,
    roots: Vec<u32>,
    ordered: bool,
    records: usize,
}

const BATCH: usize = if cfg!(test) { 1 << 9 } else { 1 << 13 };

impl SavePlan {
    fn new(v: &VolumeIndex, cp: Checkpoint) -> Self {
        let mut header = Vec::with_capacity(HEADER_FIXED + v.id.len() + v.root.len());
        header.extend_from_slice(MAGIC);
        header.extend_from_slice(&VERSION.to_le_bytes());
        header.extend_from_slice(&cp.journal.to_le_bytes());
        header.extend_from_slice(&cp.next.to_le_bytes());
        put_bytes(&mut header, v.id.as_bytes());
        put_bytes(&mut header, &v.root);
        header.push(v.sep);
        let mut count = 0usize;
        let mut roots = Vec::new();
        for (i, attrs) in v.attrs.iter().enumerate() {
            let bits = attrs.bits();
            if bits & attr::DELETED == 0 {
                count += 1;
                if bits & ROOT != 0 {
                    roots.push(i as u32);
                }
            }
        }
        header.extend_from_slice(&(count as u64).to_le_bytes());
        let ordered = v.pending() == 0 && roots.len() + v.perms[Order::Name as usize].len() == count;
        Self { header, roots, ordered, records: if ordered { count } else { v.len() } }
    }

    fn encode(&self, v: &VolumeIndex, start: usize, bufs: &mut [Vec<u8>]) {
        let by_name = &v.perms[Order::Name as usize];
        bufs.par_iter_mut().enumerate().for_each(|(k, buf)| {
            let a = (start + k) * BATCH;
            let b = (a + BATCH).min(self.records);
            buf.clear();
            buf.reserve_exact((b - a) * RECORD_FIXED);
            if self.ordered {
                let r = self.roots.len();
                let named = &by_name[a.saturating_sub(r)..b.saturating_sub(r)];
                for &i in self.roots[a.min(r)..b.min(r)].iter().chain(named) {
                    put_record(buf, v, i);
                }
            } else {
                for i in a..b {
                    if v.attrs[i].bits() & attr::DELETED == 0 {
                        put_record(buf, v, i as u32);
                    }
                }
            }
        });
    }

    fn write<W: Write, E: From<io::Error>>(&self, mut w: W, mut encode: impl FnMut(usize, &mut [Vec<u8>]) -> Result<(), E>) -> Result<W, E> {
        let mut sum = Sum::new(VERSION);
        sum.feed(&self.header);
        w.write_all(&self.header)?;
        let pieces = self.records.div_ceil(BATCH);
        let wave = (rayon::current_num_threads() * 2).clamp(1, 16);
        let mut bufs = Vec::new();
        for start in (0..pieces).step_by(wave) {
            bufs.resize_with(wave.min(pieces - start), Vec::new);
            encode(start, &mut bufs)?;
            for buf in &bufs {
                sum.feed(buf);
                w.write_all(buf)?;
            }
        }
        w.write_all(&sum.value().to_le_bytes())?;
        Ok(w)
    }
}

fn put_record(buf: &mut Vec<u8>, v: &VolumeIndex, i: u32) {
    let k = i as usize;
    let name = v.name(i);
    buf.extend_from_slice(&v.ids[k].to_le_bytes());
    buf.extend_from_slice(&v.parent_id(i).to_le_bytes());
    buf.extend_from_slice(&v.sizes[k].to_le_bytes());
    buf.extend_from_slice(&v.modified[k].to_le_bytes());
    buf.extend_from_slice(&(v.attrs[k].bits() & KEPT_ATTRS).to_le_bytes());
    buf.extend_from_slice(&(name.len() as u16).to_le_bytes());
    buf.extend_from_slice(name);
}

pub fn load(bytes: &[u8]) -> Result<(VolumeIndex, Checkpoint), String> {
    load_with(bytes, true)
}

pub fn load_file(path: &Path) -> Result<(VolumeIndex, Checkpoint), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("the snapshot could not be opened: {e}"))?;
    load_from(file, true)
}

fn load_with(bytes: &[u8], bulk: bool) -> Result<(VolumeIndex, Checkpoint), String> {
    load_from(io::Cursor::new(bytes), bulk)
}

fn block_size() -> usize {
    #[cfg(test)]
    if tests::PROBE_BYTES.get().is_none() {
        return 2 * FRESH_CHUNK;
    }
    (rayon::current_num_threads() * 2).clamp(8, 32) * FRESH_CHUNK
}

fn read_size() -> usize {
    #[cfg(test)]
    if tests::PROBE_BYTES.get().is_none() {
        return 1 << 12;
    }
    1 << 22
}

enum Sum {
    Fnv(u64),
    Words { lanes: [u64; 4], tail: Vec<u8>, len: u64 },
}

impl Sum {
    fn new(version: u32) -> Self {
        if version == 1 {
            Sum::Fnv(FNV_OFFSET)
        } else {
            Sum::Words { lanes: LANES, tail: Vec::with_capacity(32), len: 0 }
        }
    }

    fn feed(&mut self, mut bytes: &[u8]) {
        match self {
            Sum::Fnv(h) => *h = fnv_feed(*h, bytes),
            Sum::Words { lanes, tail, len } => {
                *len += bytes.len() as u64;
                if !tail.is_empty() {
                    let take = (32 - tail.len()).min(bytes.len());
                    tail.extend_from_slice(&bytes[..take]);
                    bytes = &bytes[take..];
                    if tail.len() < 32 {
                        return;
                    }
                    mix_blocks(lanes, tail);
                    tail.clear();
                }
                let whole = bytes.len() / 32 * 32;
                mix_blocks(lanes, &bytes[..whole]);
                tail.extend_from_slice(&bytes[whole..]);
            }
        }
    }

    fn value(&self) -> u64 {
        match self {
            Sum::Fnv(h) => *h,
            Sum::Words { lanes, tail, len } => fold_lanes(lanes, tail, *len),
        }
    }
}

struct Stream<R> {
    r: R,
    buf: Vec<u8>,
    mark: usize,
    pos: usize,
    end: usize,
    left: u64,
    sum: Option<Sum>,
    failure: Option<String>,
}

impl<R: Read> Stream<R> {
    fn new(r: R, left: u64) -> Self {
        Self { r, buf: Vec::new(), mark: 0, pos: 0, end: 0, left, sum: None, failure: None }
    }

    fn fill(&mut self, need: usize) -> bool {
        while self.end - self.pos < need {
            if self.left == 0 || self.failure.is_some() {
                return false;
            }
            if self.mark > 0 {
                self.buf.copy_within(self.mark..self.end, 0);
                self.end -= self.mark;
                self.pos -= self.mark;
                self.mark = 0;
            }
            let want = (need - (self.end - self.pos)).max(read_size()).min(usize::try_from(self.left).unwrap_or(usize::MAX));
            let at = self.end;
            if self.buf.len() < at + want {
                #[cfg(test)]
                tests::PROBE_BYTES.set(tests::PROBE_BYTES.get().map(|n| n + (at + want - self.buf.len())));
                self.buf.resize(at + want, 0);
            }
            match self.r.read(&mut self.buf[at..at + want]) {
                Ok(0) => self.left = 0,
                Ok(got) => {
                    self.end += got;
                    self.left -= got as u64;
                    if let Some(sum) = &mut self.sum {
                        sum.feed(&self.buf[at..self.end]);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => {
                    self.failure = Some(format!("the snapshot could not be read: {e}"));
                }
            }
        }
        true
    }

    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        if !self.fill(n) {
            return Err(self.failure.clone().unwrap_or_else(|| "the snapshot is truncated".into()));
        }
        self.pos += n;
        Ok(&self.buf[self.pos - n..self.pos])
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let mut a = [0; N];
        a.copy_from_slice(self.take(N)?);
        Ok(a)
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    fn bytes(&mut self) -> Result<Vec<u8>, String> {
        let n = u16::from_le_bytes(self.array()?) as usize;
        Ok(self.take(n)?.to_vec())
    }

    fn exhausted(&mut self) -> bool {
        self.pos == self.end && !self.fill(1)
    }

    fn skip_rest(&mut self) {
        while self.left > 0 && self.failure.is_none() {
            self.mark = self.end;
            self.pos = self.end;
            self.fill(1);
        }
    }

    fn block(&mut self, from: usize, to: usize, mut record: impl FnMut(&[u8]) -> Result<(), String>) -> Result<Vec<usize>, String> {
        self.mark = self.pos;
        let mut starts = Vec::with_capacity((to - from).div_ceil(FRESH_CHUNK));
        for i in from..to {
            if i % FRESH_CHUNK == 0 {
                starts.push(self.pos - self.mark);
            }
            let fixed = self.take(RECORD_FIXED)?;
            let len = u16::from_le_bytes([fixed[RECORD_FIXED - 2], fixed[RECORD_FIXED - 1]]) as usize;
            record(fixed)?;
            if len == 0 {
                return Err("the snapshot has an empty name".into());
            }
            self.take(len)?;
        }
        Ok(starts)
    }

    fn marked(&self) -> &[u8] {
        &self.buf[self.mark..self.pos]
    }
}

fn names_at(block: &[u8], mut at: usize) -> impl Iterator<Item = &[u8]> {
    std::iter::from_fn(move || {
        let fixed = block.get(at..at + RECORD_FIXED)?;
        let len = u16::from_le_bytes([fixed[RECORD_FIXED - 2], fixed[RECORD_FIXED - 1]]) as usize;
        let name = block.get(at + RECORD_FIXED..at + RECORD_FIXED + len)?;
        at += RECORD_FIXED + len;
        Some(name)
    })
}

fn chunk_len(count: usize, c: usize) -> usize {
    (count - c * FRESH_CHUNK).min(FRESH_CHUNK)
}

struct Header {
    cp: Checkpoint,
    id: String,
    root: Vec<u8>,
    sep: u8,
    count: usize,
    table: u64,
}

fn load_from<R: Read + Seek>(mut r: R, bulk: bool) -> Result<(VolumeIndex, Checkpoint), String> {
    let seek = |e: io::Error| format!("the snapshot could not be read: {e}");
    let total = r.seek(SeekFrom::End(0)).map_err(seek)?;
    r.seek(SeekFrom::Start(0)).map_err(seek)?;
    let body = total.checked_sub(8).ok_or("the snapshot is truncated")?;
    let mut s = Stream::new(r, body);
    if s.array::<8>()? != *MAGIC {
        return Err("not a Flit index snapshot".into());
    }
    let version = s.u32()?;
    if version != VERSION && version != 1 {
        return Err(format!("snapshot version {version} is not supported"));
    }
    let mut sum = Sum::new(version);
    sum.feed(&s.buf[..s.end]);
    s.sum = Some(sum);
    let mut cols = FreshColumns { ids: Vec::new(), parents: Vec::new(), sizes: Vec::new(), modified: Vec::new(), attrs: Vec::new() };
    let mut totals = Vec::new();
    let scanned = scan_table(&mut s, body, &mut cols, &mut totals);
    if scanned.is_err() {
        s.skip_rest();
    }
    if let Some(failure) = s.failure.take() {
        return Err(failure);
    }
    let mut stored = [0u8; 8];
    s.r.read_exact(&mut stored).map_err(seek)?;
    let expected = u64::from_le_bytes(stored);
    if s.sum.as_ref().map(Sum::value) != Some(expected) {
        return Err("the snapshot checksum does not match".into());
    }
    let h = scanned?;
    let mut v = VolumeIndex::new(&h.id, &h.root, h.sep);
    s.r.seek(SeekFrom::Start(0)).map_err(seek)?;
    let mut names = Stream { buf: s.buf, sum: Some(Sum::new(version)), ..Stream::new(s.r, body) };
    names.take(h.table as usize)?;
    fill_names(&mut names, h.count, &totals, &mut v)?;
    if !names.exhausted() || names.sum.as_ref().map(Sum::value) != Some(expected) {
        return Err("the snapshot changed while loading".into());
    }
    drop(names);
    let rejected = if bulk { v.adopt_fresh(cols).err() } else { Some(cols) };
    if let Some(cols) = rejected {
        let named = v;
        v = VolumeIndex::new(&h.id, &h.root, h.sep);
        v.reserve(h.count, named.lower.len());
        for i in 0..h.count {
            v.upsert(&IndexRecord { id: cols.ids[i], parent: cols.parents[i], name: named.name(i as u32), size: cols.sizes[i], modified: cols.modified[i], attrs: cols.attrs[i].bits() });
        }
    }
    v.commit();
    v.shrink();
    Ok((v, h.cp))
}

fn scan_table<R: Read>(s: &mut Stream<R>, body: u64, cols: &mut FreshColumns, totals: &mut Vec<(usize, usize)>) -> Result<Header, String> {
    let cp = Checkpoint { journal: s.u64()?, next: s.u64()? as i64 };
    let id = String::from_utf8(s.bytes()?).map_err(|_| "the snapshot volume id is not UTF-8")?;
    let root = s.bytes()?;
    let [sep] = s.array()?;
    let count = s.u64()?;
    let remaining = s.left + (s.end - s.pos) as u64;
    if count > u32::MAX as u64 || count > remaining / (RECORD_FIXED as u64 + 1) {
        return Err("the snapshot record count is impossible".into());
    }
    let count = count as usize;
    let table = body - remaining;
    *cols = FreshColumns { ids: Vec::with_capacity(count), parents: Vec::with_capacity(count), sizes: Vec::with_capacity(count), modified: Vec::with_capacity(count), attrs: Vec::with_capacity(count) };
    totals.reserve_exact(count.div_ceil(FRESH_CHUNK));
    let block_size = block_size();
    for from in (0..count).step_by(block_size) {
        let to = (from + block_size).min(count);
        let starts = s.block(from, to, |f| {
            let word = |k: usize| u64::from_le_bytes(f[k * 8..k * 8 + 8].try_into().unwrap_or_default());
            cols.ids.push(word(0));
            cols.parents.push(word(1));
            cols.sizes.push(word(2));
            cols.modified.push(word(3) as i64);
            cols.attrs.push(IndexAttrs::new(u32::from_le_bytes(f[32..36].try_into().unwrap_or_default()), false));
            Ok(())
        })?;
        let block = s.marked();
        let first = from / FRESH_CHUNK;
        totals.par_extend(starts.par_iter().enumerate().map_init(Vec::new, |scratch, (k, &at)| {
            names_at(block, at).take(chunk_len(count, first + k)).fold((0, 0), |(lower, names), name| {
                let (len, same) = if name.is_ascii() {
                    (name.len(), !name.iter().any(u8::is_ascii_uppercase))
                } else {
                    let (_, len, same) = fold_name(name, scratch);
                    (len, same)
                };
                (lower + len + 1, names + if same { 0 } else { name.len() })
            })
        }));
    }
    if !s.exhausted() {
        return Err("the snapshot has trailing bytes".into());
    }
    Ok(Header { cp, id, root, sep, count, table })
}

type Part<'a> = (&'a mut [u8], &'a mut [u8], usize, usize, &'a mut [u32], &'a mut [u16], &'a mut [u32], &'a mut [u16]);

fn fill_names<R: Read>(s: &mut Stream<R>, count: usize, totals: &[(usize, usize)], v: &mut VolumeIndex) -> Result<(), String> {
    let mut lower = vec![0u8; totals.iter().map(|t| t.0).sum()];
    let mut names = vec![0u8; totals.iter().map(|t| t.1).sum()];
    let (mut name_off, mut name_len, mut lower_off, mut lower_len) = (vec![0u32; count], vec![0u16; count], vec![0u32; count], vec![0u16; count]);
    let mut parts: Vec<Part<'_>> = Vec::with_capacity(totals.len());
    {
        let (mut lower_rest, mut names_rest, mut lower_base, mut names_base) = (&mut lower[..], &mut names[..], 0usize, 0usize);
        let mut columns = name_off.chunks_mut(FRESH_CHUNK).zip(name_len.chunks_mut(FRESH_CHUNK)).zip(lower_off.chunks_mut(FRESH_CHUNK)).zip(lower_len.chunks_mut(FRESH_CHUNK));
        for &(l, m) in totals {
            let (lower_part, lower_tail) = std::mem::take(&mut lower_rest).split_at_mut(l);
            let (names_part, names_tail) = std::mem::take(&mut names_rest).split_at_mut(m);
            let (((n_off, n_len), l_off), l_len) = columns.next().ok_or("the snapshot changed while loading")?;
            parts.push((lower_part, names_part, lower_base, names_base, n_off, n_len, l_off, l_len));
            (lower_rest, names_rest, lower_base, names_base) = (lower_tail, names_tail, lower_base + l, names_base + m);
        }
        let changed = std::sync::atomic::AtomicBool::new(false);
        let mut parts = parts.into_iter();
        let block_size = block_size();
        for from in (0..count).step_by(block_size) {
            let to = (from + block_size).min(count);
            let starts = s.block(from, to, |_| Ok(()))?;
            let block = s.marked();
            let first = from / FRESH_CHUNK;
            let work: Vec<_> = parts.by_ref().take(starts.len()).collect();
            work.into_par_iter().zip(starts.par_iter()).enumerate().for_each_init(Vec::new, |scratch, (k, (part, &at))| {
                let (lower_part, names_part, lower_base, names_base, n_off, n_len, l_off, l_len) = part;
                let (mut at_lower, mut at_names, mut seen) = (0, 0, 0);
                for (j, name) in names_at(block, at).take(chunk_len(count, first + k)).enumerate() {
                    let (original, len, same) = fold_name(name, scratch);
                    let (Some(dst), Some(slot)) = (lower_part.get_mut(at_lower..at_lower + len), l_off.get_mut(j)) else {
                        changed.store(true, Relaxed);
                        return;
                    };
                    dst.copy_from_slice(&scratch[..len]);
                    *slot = (lower_base + at_lower) as u32;
                    l_len[j] = len as u16;
                    n_len[j] = original.len() as u16;
                    n_off[j] = if same {
                        SAME
                    } else {
                        let Some(dst) = names_part.get_mut(at_names..at_names + original.len()) else {
                            changed.store(true, Relaxed);
                            return;
                        };
                        dst.copy_from_slice(original);
                        at_names += original.len();
                        (names_base + at_names - original.len()) as u32
                    };
                    at_lower += len + 1;
                    seen += 1;
                }
                if seen != l_off.len() || at_lower != lower_part.len() || at_names != names_part.len() {
                    changed.store(true, Relaxed);
                }
            });
        }
        if changed.load(Relaxed) {
            return Err("the snapshot changed while loading".into());
        }
    }
    (v.lower, v.names, v.name_off, v.name_len, v.lower_off, v.lower_len) = (lower, names, name_off, name_len, lower_off, lower_len);
    Ok(())
}

#[cfg(test)]
#[path = "../test/snapshot.rs"]
mod tests;
