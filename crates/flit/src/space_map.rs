use flit_core::provider::OpCtl;
use flit_core::ui::space_map::{Item, Report};
use std::fs::{self, Metadata};
use std::io;
use std::path::Path;

const LIMIT: usize = 128;

fn linked(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

fn check(ctl: &OpCtl) -> io::Result<()> {
    if ctl.is_cancelled() {
        Err(io::ErrorKind::Interrupted.into())
    } else {
        Ok(())
    }
}

fn folder_size(path: &Path, ctl: &OpCtl, partial: &mut bool) -> io::Result<u64> {
    let mut stack = vec![path.to_owned()];
    let mut size = 0u64;
    while let Some(dir) = stack.pop() {
        check(ctl)?;
        let Ok(entries) = fs::read_dir(dir) else {
            *partial = true;
            continue;
        };
        for entry in entries {
            check(ctl)?;
            let Ok(entry) = entry else {
                *partial = true;
                continue;
            };
            let Ok(meta) = entry.metadata() else {
                *partial = true;
                continue;
            };
            if linked(&meta) {
                continue;
            }
            if meta.is_dir() {
                stack.push(entry.path())
            } else if meta.is_file() {
                size = size.saturating_add(meta.len())
            }
        }
    }
    Ok(size)
}

fn trim(items: &mut Vec<Item>, other: &mut u64) {
    items.sort_unstable_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    for item in items.drain(items.len().min(LIMIT)..) {
        *other = other.saturating_add(item.bytes);
    }
}

pub fn scan(path: &Path, ctl: &OpCtl) -> io::Result<Report> {
    check(ctl)?;
    if linked(&fs::symlink_metadata(path)?) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut result = Report::default();
    let mut other = 0;
    for entry in fs::read_dir(path)? {
        check(ctl)?;
        let Ok(entry) = entry else {
            result.partial = true;
            continue;
        };
        let Ok(meta) = entry.metadata() else {
            result.partial = true;
            continue;
        };
        if linked(&meta) {
            continue;
        }
        let directory = meta.is_dir();
        let bytes = if directory {
            folder_size(&entry.path(), ctl, &mut result.partial)?
        } else if meta.is_file() {
            meta.len()
        } else {
            0
        };
        if bytes > 0 {
            result.items.push(Item { name: entry.file_name().into_encoded_bytes(), directory, bytes });
            if result.items.len() >= 2 * LIMIT {
                trim(&mut result.items, &mut other);
            }
        }
    }
    trim(&mut result.items, &mut other);
    if other > 0 {
        result.items.push(Item { name: Vec::new(), directory: false, bytes: other });
    }
    Ok(result)
}

#[cfg(test)]
#[path = "../test/space_map.rs"]
mod tests;
