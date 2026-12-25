use crate::Fs;
use flit_core::listing::attr;
use flit_core::provider::{Conflict, FileOp, OpCtl};
use flit_core::sort::CaseMode;
use flit_core::undo::path_key;
use flit_core::{FsPath, ListingBuilder};
use std::borrow::Cow;
use std::collections::HashSet;

const MAX_REVIEW_ROWS: usize = 5000;

pub fn collect(fs: &dyn Fs, op: &FileOp, ctl: &OpCtl) -> Vec<Conflict> {
    if ctl.policy().is_some() || ctl.is_cancelled() {
        return Vec::new();
    }
    match op {
        FileOp::Copy { items, dest } | FileOp::Move { items, dest } => review(fs, ctl, items.iter().map(|source| (Cow::Borrowed(source), Cow::Owned(dest.join(source.file_name()))))),
        FileOp::MoveTo(pairs) => {
            let mut freed = HashSet::new();
            let occupied = pairs.iter().filter(|(from, to)| {
                let free = freed.remove(&path_key(to));
                freed.insert(path_key(from));
                !free
            });
            review(fs, ctl, occupied.map(|(from, to)| (Cow::Borrowed(from), Cow::Borrowed(to))).collect::<Vec<_>>().into_iter())
        }
        _ => Vec::new(),
    }
}

fn review<'a>(fs: &dyn Fs, ctl: &OpCtl, mut roots: impl ExactSizeIterator<Item = (Cow<'a, FsPath>, Cow<'a, FsPath>)>) -> Vec<Conflict> {
    let batch = roots.len();
    let mut pending = Vec::new();
    let mut conflicts = Vec::new();
    while let Some((source, target)) = pending.pop().or_else(|| roots.next()) {
        if ctl.is_cancelled() {
            return Vec::new();
        }
        if source.same_in_any_case(&target) || target.is_inside(&source) {
            continue;
        }
        let Some(to) = fs.operation_meta(&target) else { continue };
        let Some(from) = fs.operation_meta(&source) else { continue };
        if conflicts.len() == MAX_REVIEW_ROWS {
            return Vec::new();
        }
        let folder = |attrs| attrs & (attr::DIR | attr::LINK) == attr::DIR;
        if folder(from.attrs) && folder(to.attrs) {
            let mut each = |_: &ListingBuilder<'_>| !ctl.is_cancelled();
            let mut listing = ListingBuilder::entries_only(CaseMode::Sensitive, &mut each);
            if fs.read_dir(&source, &mut listing).is_ok() {
                for index in (0..listing.listing.len() as u32).rev() {
                    if listing.listing.entries[index as usize].attrs & attr::STREAM == 0 {
                        let name = listing.listing.name(index);
                        pending.push((Cow::Owned(source.join(name)), Cow::Owned(target.join(name))));
                    }
                }
            }
        }
        let count = conflicts.len();
        if count == conflicts.capacity() && count >= 256 && batch - roots.len() <= count * 2 {
            let target = batch.min(MAX_REVIEW_ROWS).min(count * 4);
            conflicts.reserve_exact(target.saturating_sub(count));
        }
        conflicts.push(Conflict { source: source.into_owned(), target: target.into_owned(), from, to });
    }
    conflicts
}

#[cfg(test)]
#[path = "../test/conflicts.rs"]
mod tests;
