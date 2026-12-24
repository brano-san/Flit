use crate::path::FsPath;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

#[derive(Clone, Copy)]
struct Key<'a> {
    bytes: &'a [u8],
    exact: bool,
}

impl<'a> Key<'a> {
    fn new(path: &FsPath, bytes: &'a [u8]) -> Self {
        Self { bytes, exact: path.case_sensitive() && !bytes.is_empty() }
    }
}

impl PartialEq for Key<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.exact == other.exact && if self.exact { self.bytes == other.bytes } else { self.bytes.eq_ignore_ascii_case(other.bytes) }
    }
}

impl Eq for Key<'_> {}

impl Hash for Key<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        if self.exact {
            return state.write(self.bytes);
        }
        let mut folded = [0; 64];
        for part in self.bytes.chunks(folded.len()) {
            let folded = &mut folded[..part.len()];
            folded.copy_from_slice(part);
            folded.make_ascii_lowercase();
            state.write(folded);
        }
    }
}

#[derive(Default)]
pub(crate) struct PathIndex<'a> {
    held: HashMap<Key<'a>, SmallVec<[usize; 2]>>,
}

impl<'a> PathIndex<'a> {
    pub fn at(&mut self, path: &'a FsPath) -> &mut SmallVec<[usize; 2]> {
        self.held.entry(Key::new(path, path.as_bytes())).or_default()
    }

    fn holders<'s>(&'s self, path: &'s FsPath, end: usize) -> impl Iterator<Item = usize> + use<'s, 'a> {
        self.held.get(&Key::new(path, &path.as_bytes()[..end])).into_iter().flatten().copied()
    }

    pub fn equal<'s>(&'s self, path: &'s FsPath) -> impl Iterator<Item = usize> + use<'s, 'a> {
        self.holders(path, path.as_bytes().len())
    }

    pub fn above<'s>(&'s self, path: &'s FsPath) -> impl Iterator<Item = usize> + use<'s, 'a> {
        let seps = path.as_bytes().iter().enumerate().filter(|&(_, &b)| b == path.sep()).map(|(i, _)| i);
        std::iter::once(0).chain(seps.flat_map(|i| [i, i + 1])).flat_map(move |end| self.holders(path, end))
    }
}

#[cfg(test)]
#[path = "../test/path_index.rs"]
pub(crate) mod tests;
