use crate::hash::FxHashMap;
use crate::i18n::S;
use crate::listing::Meta;
use crate::path::FsPath;
use crate::path_index::PathIndex;
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

pub const MAX_TAGS: usize = 32;
pub const MAX_NAME: usize = 64;
pub use crate::theme::TAG_COLORS as COLORS;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
    pub name: String,
    pub color: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FileKey {
    pub volume: u32,
    pub id: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tagged {
    pub mask: u32,
    pub path: FsPath,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TagStore {
    pub tags: Vec<Tag>,
    pub files: FxHashMap<FileKey, Tagged>,
}

impl Default for TagStore {
    fn default() -> Self {
        Self { tags: vec![Tag { name: "Important".into(), color: COLORS[0].1 }], files: FxHashMap::default() }
    }
}

pub fn remove_bit(mask: u32, k: usize) -> u32 {
    let low = mask & ((1u32 << k) - 1);
    let high = mask.checked_shr(k as u32 + 1).unwrap_or(0) << k;
    low | high
}

pub fn bits(mut mask: u32) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        if mask == 0 {
            return None;
        }
        let bit = mask.trailing_zeros();
        mask &= mask - 1;
        Some(bit as usize)
    })
}

pub fn find(tags: &[Tag], name: &str) -> Option<usize> {
    let want = name.trim().to_lowercase();
    tags.iter().position(|t| t.name.to_lowercase() == want)
}

pub fn validate_name(tags: &[Tag], name: &str, except: Option<usize>) -> Result<String, &'static str> {
    let name = name.trim();
    if name.is_empty() {
        return Err(S::ErrorsTagsEmpty.en());
    }
    if name.starts_with('.') || name.ends_with('.') {
        return Err(S::ErrorsTagsDot.en());
    }
    if name.chars().any(|c| c.is_control() || c == '"') {
        return Err(S::ErrorsTagsCharacters.en());
    }
    if name.chars().count() > MAX_NAME {
        return Err(S::ErrorsTagsTooLong.en());
    }
    if find(tags, name).is_some_and(|k| Some(k) != except) {
        return Err(S::ErrorsTagsExists.en());
    }
    Ok(name.to_owned())
}

pub fn not_taggable(unix: bool) -> S {
    if unix {
        S::ErrorsTagsNotTaggableLinux
    } else {
        S::ErrorsTagsNotTaggable
    }
}

pub fn color_name(color: u32) -> &'static str {
    COLORS.iter().find(|c| c.1 == color).map_or(S::ThemeTagColorCustom, |c| c.0).t()
}

pub fn query_for(name: &str) -> String {
    if name.contains(char::is_whitespace) {
        format!("tag:\"{name}\"")
    } else {
        format!("tag:{name}")
    }
}

pub fn has_tag_term(text: &str) -> bool {
    let mut quoted = false;
    let mut words = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices() {
        if c == '"' {
            quoted = !quoted;
        }
        match (c.is_whitespace() && !quoted, start) {
            (true, Some(s)) => {
                words.push(&text[s..i]);
                start = None;
            }
            (false, None) => start = Some(i),
            _ => {}
        }
    }
    words.extend(start.map(|s| &text[s..]));
    words.iter().any(|w| w.trim_start_matches('!').split_once(':').is_some_and(|(key, _)| key.eq_ignore_ascii_case("tag") || key.eq_ignore_ascii_case("portable-tag")))
}

#[derive(Default)]
pub struct Moved {
    pub files: Vec<(FsPath, u32)>,
    pub left: Vec<FileKey>,
    pub any: bool,
}

fn moved_path(path: &FsPath, from: &FsPath, to: &FsPath) -> Option<FsPath> {
    let same = |a: &[u8], b: &[u8]| if path.case_sensitive() { a == b } else { a.eq_ignore_ascii_case(b) };
    let (p, f) = (path.as_bytes(), from.as_bytes());
    if same(p, f) {
        return Some(to.clone());
    }
    let sep = [path.sep()];
    let (f, t) = (f.strip_suffix(&sep).unwrap_or(f), to.as_bytes().strip_suffix(&sep).unwrap_or(to.as_bytes()));
    let rest = p.get(f.len()..).filter(|r| same(&p[..f.len()], f) && r.first() == Some(&sep[0]))?;
    FsPath::parse_bytes(&[t, rest].concat())
}

impl TagStore {
    pub fn move_files(&mut self, pairs: &[(FsPath, FsPath)], copy: bool, key_of: impl Fn(&FsPath) -> Option<FileKey>) -> Moved {
        let mut sources = PathIndex::default();
        for (n, (from, _)) in pairs.iter().enumerate() {
            sources.at(from).push(n);
        }
        let mut due = BTreeMap::<usize, Vec<FileKey>>::new();
        let follow = |due: &mut BTreeMap<usize, Vec<FileKey>>, key: FileKey, path: &FsPath, next: usize| {
            for n in sources.equal(path).chain(sources.above(path)).filter(|&n| n >= next) {
                due.entry(n).or_default().push(key);
            }
        };
        for (key, file) in &self.files {
            follow(&mut due, *key, &file.path, 0);
        }
        let mut out = Moved::default();
        while let Some((n, mut keys)) = due.pop_first() {
            keys.sort_unstable_by_key(|k| (k.volume, k.id));
            keys.dedup();
            let (from, to) = &pairs[n];
            let hits: Vec<(FileKey, Tagged)> = keys.into_iter().filter_map(|key| self.files.get(&key).and_then(|t| Some((key, Tagged { mask: t.mask, path: moved_path(&t.path, from, to)? })))).collect();
            out.any |= !hits.is_empty();
            for (key, file) in hits {
                let now = key_of(&file.path);
                if !copy && now != Some(key) {
                    self.files.remove(&key);
                    out.left.push(key);
                }
                let Some(now) = now else { continue };
                let mask = self.update(now, file.path.clone(), |m| m | file.mask);
                follow(&mut due, now, &file.path, n + 1);
                out.files.push((file.path, mask));
            }
        }
        out
    }

    pub fn add(&mut self, name: &str, color: u32) -> Result<usize, &'static str> {
        let name = validate_name(&self.tags, name, None)?;
        if self.tags.len() >= MAX_TAGS {
            return Err(S::ErrorsTagsTooMany.en());
        }
        self.tags.push(Tag { name, color });
        Ok(self.tags.len() - 1)
    }

    pub fn rename(&mut self, k: usize, name: &str) -> Result<(), &'static str> {
        let name = validate_name(&self.tags, name, Some(k))?;
        self.tags.get_mut(k).ok_or(S::ErrorsTagsGone.en())?.name = name;
        Ok(())
    }

    pub fn recolor(&mut self, k: usize, color: u32) {
        if let Some(t) = self.tags.get_mut(k) {
            t.color = color;
        }
    }

    pub fn delete(&mut self, k: usize) -> bool {
        if k >= self.tags.len() {
            return false;
        }
        self.tags.remove(k);
        self.files.retain(|_, f| {
            f.mask = remove_bit(f.mask, k);
            f.mask != 0
        });
        true
    }

    pub fn update(&mut self, key: FileKey, path: FsPath, f: impl FnOnce(u32) -> u32) -> u32 {
        let mask = f(self.files.get(&key).map_or(0, |t| t.mask)) & self.all();
        if mask == 0 {
            self.files.remove(&key);
        } else {
            self.files.insert(key, Tagged { mask, path });
        }
        mask
    }

    pub fn all(&self) -> u32 {
        ((1u64 << self.tags.len()) - 1) as u32
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TaggedFile {
    pub path: FsPath,
    pub mask: u32,
    pub meta: Meta,
    pub present: bool,
}

#[derive(Debug, Default)]
pub struct Tags {
    pub version: u64,
    pub defs: Vec<Tag>,
    masks: FxHashMap<FileKey, u32>,
    low_ids: Vec<u64>,
    counts: SmallVec<[usize; 1]>,
    pub files: Vec<TaggedFile>,
}

fn low_id(volume: u32, low: u32) -> u64 {
    ((volume as u64) << 32) | low as u64
}

impl Tags {
    pub fn new(version: u64, store: &TagStore, seen: &FxHashMap<FileKey, (Meta, bool)>) -> Self {
        let masks: FxHashMap<FileKey, u32> = store.files.iter().map(|(k, f)| (*k, f.mask)).collect();
        let mut low_ids: Vec<u64> = masks.keys().map(|k| low_id(k.volume, k.id as u32)).collect();
        low_ids.sort_unstable();
        let mut counts = [0; MAX_TAGS];
        let files = store
            .files
            .iter()
            .map(|(k, f)| {
                for bit in bits(f.mask) {
                    counts[bit] += 1;
                }
                let (meta, present) = seen.get(k).copied().unwrap_or((Meta::default(), true));
                TaggedFile { path: f.path.clone(), mask: f.mask, meta, present: present && !crate::recycle::in_bin(&f.path) }
            })
            .collect();
        let used = counts.iter().rposition(|&n| n != 0).map_or(0, |k| k + 1);
        Self { version, defs: store.tags.clone(), masks, low_ids, counts: SmallVec::from_slice(&counts[..used]), files }
    }

    #[inline]
    pub fn mask(&self, key: FileKey) -> u32 {
        self.masks.get(&key).copied().unwrap_or(0)
    }

    pub fn any(&self) -> bool {
        !self.masks.is_empty()
    }

    pub fn has_volume(&self, volume: u32) -> bool {
        self.low_ids.binary_search_by_key(&volume, |&key| (key >> 32) as u32).is_ok()
    }

    pub fn may_tag(&self, volume: u32, low: u32) -> bool {
        self.low_ids.binary_search(&low_id(volume, low)).is_ok()
    }

    pub fn count(&self, k: usize) -> usize {
        self.counts.get(k).copied().unwrap_or(0)
    }
}

#[derive(Clone, Default)]
pub struct TagCell(Arc<RwLock<Arc<Tags>>>);

impl TagCell {
    pub fn get(&self) -> Arc<Tags> {
        self.0.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set(&self, tags: Arc<Tags>) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = tags;
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum TagRequest {
    Toggle { items: Vec<FsPath>, name: String },
    Set { items: Vec<FsPath>, tag: usize, on: bool },
    Clear(Vec<FsPath>),
    Create { name: String, color: u32, assign: Vec<FsPath> },
    Rename { tag: usize, name: String },
    Recolor { tag: usize, color: u32 },
    Delete(usize),
    Moved { pairs: Vec<(FsPath, FsPath)>, copy: bool },
    Command { name: String, items: Vec<FsPath> },
    ChangeImport { before: Vec<Tag>, after: Vec<Tag> },
}

#[derive(Clone, Debug)]
pub enum TagEvent {
    Changed { tags: Arc<Tags>, files: Vec<(FsPath, u32)>, dropped: Option<usize> },
    Status(String),
    Error(String),
}

#[cfg(test)]
#[path = "../test/tags.rs"]
mod tests;
