use flit_core::provider::OpCtl;
use flit_core::ui::space_map::{Report, Summary};
use flit_core::FsPath;
#[cfg(not(windows))]
use flit_platform_linux_gui::space_entries;
#[cfg(windows)]
use flit_platform_windows::space_entries;
use std::collections::{HashMap, HashSet};
use std::io;
use std::time::{Duration, Instant};

fn kind(name: &[u8], kinds: &mut Vec<Summary>, ids: &mut HashMap<String, u16>) -> u16 {
    let n = flit_core::name::ext_len(name);
    if n == 0 || n + 1 >= name.len() {
        return 1;
    }
    if n > 64 {
        return 2;
    }
    let text = flit_core::name::display(&name[name.len() - n..]);
    let mut scratch = Default::default();
    let ext = flit_core::name::lowercase_ext(&text, &mut scratch);
    if let Some(&k) = ids.get(ext.as_ref()) {
        return k;
    }
    if ids.len() >= 4096 {
        return 2;
    }
    let k = kinds.len() as u16;
    let ext = ext.into_owned();
    ids.insert(ext.clone(), k);
    kinds.push(Summary { ext, ..Summary::default() });
    k
}

pub fn scan(path: &FsPath, ctl: &OpCtl, mut progress: impl FnMut(u64, u64)) -> io::Result<Report> {
    let mut report = Report::new();
    let mut ids = HashMap::new();
    let mut seen = HashSet::new();
    let mut last = Instant::now();
    let (mut files, mut bytes) = (0u64, 0u64);
    let mut i = 0;
    while i < report.items.len() {
        if ctl.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let at = i as u32;
        i += 1;
        if report.items[at as usize].kind != 0 {
            continue;
        }
        let dir = report.path(path, at);
        let result = space_entries(&dir, |name, directory, len, id| {
            if ctl.is_cancelled() {
                return false;
            }
            if id != 0 {
                if seen.len() >= 4_000_000 {
                    report.partial = true;
                    return false;
                }
                if !seen.insert(id) {
                    return true;
                }
            }
            if directory {
                report.push(at, name, 0, 0);
            } else {
                files += 1;
                bytes = bytes.saturating_add(len);
                let k = kind(name, &mut report.kinds, &mut ids);
                report.push(at, name, k, len);
            }
            if last.elapsed() >= Duration::from_millis(120) {
                progress(files, bytes);
                last = Instant::now();
            }
            true
        });
        match result {
            Ok(true) => {}
            Err(e) if at == 0 => return Err(e),
            _ => report.partial = true,
        }
        if report.partial && seen.len() >= 4_000_000 {
            break;
        }
    }
    drop(seen);
    progress(files, bytes);
    report.finish(ctl);
    if ctl.is_cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(report)
}

#[cfg(test)]
#[path = "../test/space_map.rs"]
mod tests;
