use super::Tab;
use crate::library;
use crate::listing::{attr, EntryKey, Listing};
use crate::location::Location;
use crate::path::{FsPath, PathKind};
use crate::recycle;

pub(super) struct Entries<'a> {
    listing: &'a Listing,
    at: &'a Location,
    last: Option<(&'a [u8], Option<Location>)>,
}

impl<'a> Entries<'a> {
    pub(super) fn new(listing: &'a Listing, at: &'a Location) -> Self {
        Self { listing, at, last: None }
    }

    pub(super) fn dir(&mut self, i: u32) -> Option<&Location> {
        let (l, at) = (self.listing, self.at);
        let nested = l.entries[i as usize].attrs & attr::NESTED != 0;
        let scope = if nested || library::is_library(at.path()) { l.tail(i) } else { &[] };
        if self.last.as_ref().is_none_or(|(known, _)| *known != scope) {
            let dir = match (nested, scope) {
                (true, rel) => branch(l, at, rel),
                (false, []) => Some(at.clone()),
                (false, folder) => Some(FsPath::parse_exact(folder).map_or_else(|| at.clone(), Location::from_local)),
            };
            self.last = Some((scope, dir));
        }
        self.last.as_ref()?.1.as_ref()
    }

    pub(super) fn windows(&mut self, i: u32) -> Option<FsPath> {
        let name = self.listing.name(i);
        match self.dir(i)? {
            Location::Local(dir) if !matches!(dir.kind(), PathKind::RecycleBin | PathKind::Home | PathKind::Computer) => Some(dir.join(name)),
            _ => self.location(i)?.to_windows(),
        }
    }

    pub(super) fn location(&mut self, i: u32) -> Option<Location> {
        let (l, at) = (self.listing, self.at);
        if at.path().is_network() {
            if let Some(server) = super::network::network_entry(l.name(i)) {
                return Some(server);
            }
        }
        if at.is_recycle_bin() {
            return Some(recycle::original(l, i).map_or_else(|| at.clone(), Location::from_local));
        }
        Some(self.dir(i)?.join(l.name(i)))
    }
}

pub(super) fn branch(l: &Listing, at: &Location, rel: &[u8]) -> Option<Location> {
    if at.is_recycle_bin() {
        return None;
    }
    if at.path().kind() == PathKind::Computer {
        let sep = if rel.first() == Some(&b'/') { 0 } else { b'\\' };
        return Some(rel.split(|&b| b == sep).fold(at.clone(), |dir, name| dir.join(name)));
    }
    if !library::is_library(at.path()) {
        return Some(at.join(rel));
    }
    let (root, rest) = match rel.iter().position(|&b| b == at.path().sep()) {
        Some(cut) => (&rel[..cut], Some(&rel[cut + 1..])),
        None => (rel, None),
    };
    let mut roots = (0..l.len() as u32).filter(|&i| l.entries[i as usize].attrs & (attr::DIR | attr::DELETED | attr::NESTED) == attr::DIR && l.name(i) == root);
    let only = roots.next().filter(|_| roots.next().is_none())?;
    let dir = Entries::new(l, at).dir(only)?.join(root);
    Some(match rest {
        Some(rest) => dir.join(rest),
        None => dir,
    })
}

pub(super) fn key_under(root: &FsPath, path: &FsPath) -> Option<EntryKey> {
    if !path.is_inside(root) {
        return None;
    }
    let (rest, name) = (&path.as_bytes()[root.as_bytes().len()..], path.file_name());
    let rest = rest.strip_prefix(&[root.sep()]).unwrap_or(rest);
    let scope = &rest[..rest.len().checked_sub(name.len() + 1).unwrap_or_default()];
    Some(EntryKey { scope: scope.to_vec(), name: name.to_vec() })
}

impl Tab {
    pub(super) fn entry_location(&self, i: u32) -> Option<Location> {
        let l = self.view.as_ref()?.listing();
        l.entries.get(i as usize)?;
        Entries::new(l, &self.view_loc).location(i)
    }

    pub(super) fn entry_dir(&self, i: u32) -> Option<Location> {
        Entries::new(self.view.as_ref()?.listing(), &self.view_loc).dir(i).cloned()
    }

    pub(super) fn entry_windows(&self, i: u32) -> Option<FsPath> {
        Entries::new(self.view.as_ref()?.listing(), &self.view_loc).windows(i)
    }
}

#[cfg(test)]
#[path = "../../test/ui/entry.rs"]
mod tests;
