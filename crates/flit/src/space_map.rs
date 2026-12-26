use flit_core::provider::OpCtl;
use flit_core::ui::space_map::{Batch, DIR, FIRST_EXTENSION, NO_EXTENSION, RARE_EXTENSION};
use flit_core::FsPath;
#[cfg(not(windows))]
use flit_platform_linux_gui::space_entries;
#[cfg(windows)]
use flit_platform_windows::space_entries;
use std::collections::{HashMap, HashSet};
use std::io;
use std::time::{Duration, Instant};

const BATCH_TIME: Duration = Duration::from_millis(120);
const MAX_EXTENSIONS: usize = 4096;
const MAX_LINKS: usize = 4_000_000;
const FILES: usize = 4 << 20;
const ENTRIES: usize = 5 << 20;
const FILE_NAMES: usize = 224 << 20;
const NAMES: usize = 256 << 20;

#[derive(Default)]
pub(crate) struct Extensions {
    ids: HashMap<String, u16>,
}

impl Extensions {
    pub(crate) fn kind(&mut self, name: &[u8], fresh: &mut Vec<String>) -> u16 {
        let n = flit_core::name::ext_len(name);
        if n == 0 || n + 1 >= name.len() {
            return NO_EXTENSION;
        }
        if n > 64 {
            return RARE_EXTENSION;
        }
        let text = flit_core::name::display(&name[name.len() - n..]);
        let mut scratch = Default::default();
        let ext = flit_core::name::lowercase_ext(&text, &mut scratch);
        if let Some(&k) = self.ids.get(ext.as_ref()) {
            return k;
        }
        if self.ids.len() >= MAX_EXTENSIONS {
            return RARE_EXTENSION;
        }
        let k = FIRST_EXTENSION + self.ids.len() as u16;
        let ext = ext.into_owned();
        fresh.push(ext.clone());
        self.ids.insert(ext, k);
        k
    }
}

struct Folder {
    id: u32,
    parent: u32,
    name: Box<[u8]>,
}

fn folder_path(root: &FsPath, folders: &[Folder], mut at: usize) -> FsPath {
    let mut parts: Vec<&[u8]> = Vec::new();
    while at != 0 {
        parts.push(&folders[at].name);
        at = folders[at].parent as usize;
    }
    if parts.is_empty() {
        return root.clone();
    }
    parts.reverse();
    root.join(&parts.join(&root.sep()))
}

pub fn scan(path: &FsPath, ctl: &OpCtl, mut send: impl FnMut(Batch)) -> io::Result<()> {
    let mut extensions = Extensions::default();
    let mut folders = vec![Folder { id: 0, parent: 0, name: Box::default() }];
    let mut seen = HashSet::new();
    let mut batch = Batch::default();
    let mut last = Instant::now();
    let (mut entries, mut names) = (1usize, 0usize);
    let mut at = 0;
    while at < folders.len() {
        if ctl.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let parent = folders[at].id;
        let result = space_entries(&folder_path(path, &folders, at), |found| {
            if ctl.is_cancelled() {
                return false;
            }
            if found.id != 0 && !found.directory {
                if seen.contains(&found.id) {
                    return true;
                }
                if seen.len() < MAX_LINKS {
                    seen.insert(found.id);
                }
            }
            let (entry_limit, name_limit) = if found.directory { (ENTRIES, NAMES) } else { (FILES, FILE_NAMES) };
            let fits = entries < entry_limit && names + found.name.len() <= name_limit && found.name.len() <= u16::MAX as usize;
            if found.directory {
                if fits {
                    folders.push(Folder { id: entries as u32, parent: at as u32, name: found.name.into() });
                    batch.push(parent, found.name, DIR, 0, 0);
                } else {
                    batch.partial = true;
                }
            } else if fits {
                let kind = extensions.kind(found.name, &mut batch.kinds);
                batch.push(parent, found.name, kind, found.bytes, found.disk);
            } else {
                batch.fold(parent, found.bytes, found.disk, 1);
            }
            if fits {
                entries += 1;
                names += found.name.len();
            }
            if last.elapsed() >= BATCH_TIME {
                send(std::mem::take(&mut batch));
                last = Instant::now();
            }
            true
        });
        match result {
            Ok(true) => {}
            Err(e) if at == 0 => return Err(e),
            _ => batch.partial = true,
        }
        at += 1;
    }
    if ctl.is_cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    if !batch.is_empty() {
        send(batch);
    }
    Ok(())
}

pub fn missing(paths: Vec<(u32, FsPath)>) -> Vec<u32> {
    let gone = |path: &FsPath| std::fs::symlink_metadata(flit_platform::std_path(path)).is_err_and(|e| e.kind() == io::ErrorKind::NotFound);
    paths.into_iter().filter(|(_, path)| gone(path)).map(|(id, _)| id).collect()
}

#[cfg(test)]
#[path = "../test/space_map.rs"]
mod tests;
