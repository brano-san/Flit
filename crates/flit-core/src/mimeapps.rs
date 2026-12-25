use std::ffi::OsStr;
use std::path::Path;

pub const DEFAULTS: &str = "[Default Applications]";
pub const ADDED: &str = "[Added Associations]";
pub const REMOVED: &str = "[Removed Associations]";
pub const FOLDER: &str = "inode/directory";
pub const FOLDER_TYPES: [&str; 2] = [FOLDER, "x-directory/normal"];
pub const FLIT_DESKTOP: &str = "flit.desktop";
const FILE: &str = "file\n";
const NO_FILE: &str = "nofile\n";

fn group_of(line: &str) -> Option<&str> {
    let l = line.trim();
    (l.starts_with('[') && l.ends_with(']')).then_some(l)
}

fn key_of<'a>(line: &'a str, mime: &str) -> Option<&'a str> {
    let (k, v) = line.split_once('=')?;
    (k.trim() == mime).then(|| v.trim())
}

pub fn desktop_exec(exe: &str) -> Option<String> {
    if exe.contains('=') || exe.chars().any(char::is_control) {
        return None;
    }
    let mut quoted = String::from("\"");
    for c in exe.chars() {
        match c {
            '"' | '`' | '$' => {
                quoted.push_str("\\\\");
                quoted.push(c);
            }
            '\\' => quoted.push_str("\\\\\\\\"),
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    Some(quoted)
}

pub fn appimage_path<'a>(exe: &Path, appimage: Option<&'a OsStr>, appdir: Option<&OsStr>) -> Option<&'a Path> {
    let image = Path::new(appimage?);
    let dir = Path::new(appdir?);
    let absolute = |path: &Path| path.as_os_str().as_encoded_bytes().starts_with(b"/") && !path.components().any(|part| part == std::path::Component::ParentDir);
    if !absolute(image) || !absolute(dir) || dir.parent().is_none() || image.starts_with(dir) {
        return None;
    }
    exe.strip_prefix(dir).ok().filter(|relative| !relative.as_os_str().is_empty() && !relative.components().any(|part| part == std::path::Component::ParentDir)).map(|_| image)
}

pub fn default_app(text: &str, mime: &str) -> Option<String> {
    value_in(text, DEFAULTS, mime).map(str::to_owned)
}

fn value_in<'a>(text: &'a str, group: &str, mime: &str) -> Option<&'a str> {
    let mut inside = false;
    for line in text.lines() {
        if let Some(g) = group_of(line) {
            inside = g == group;
        } else if inside {
            if let Some(v) = key_of(line, mime) {
                return Some(v);
            }
        }
    }
    None
}

pub fn apps_in<'a>(text: &'a str, group: &str, mime: &str) -> Vec<&'a str> {
    value_in(text, group, mime).map(|v| v.split(';').map(str::trim).filter(|a| !a.is_empty()).collect()).unwrap_or_default()
}

pub fn use_app(text: &str, mime: &str, app: &str) -> String {
    let joined = |list: Vec<&str>| format!("{};", list.join(";"));
    let added: Vec<&str> = std::iter::once(app).chain(apps_in(text, ADDED, mime).into_iter().filter(|a| *a != app)).collect();
    let removed: Vec<&str> = apps_in(text, REMOVED, mime).into_iter().filter(|a| *a != app).collect();
    let removed = (!removed.is_empty()).then(|| joined(removed));
    let text = set_key(text, DEFAULTS, mime, Some(app));
    let text = set_key(&text, ADDED, mime, Some(&joined(added)));
    set_key(&text, REMOVED, mime, removed.as_deref())
}

pub fn set_default_app(text: &str, mime: &str, app: Option<&str>) -> String {
    set_key(text, DEFAULTS, mime, app)
}

fn set_key(text: &str, group: &str, mime: &str, app: Option<&str>) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let entry = app.map(|a| format!("{mime}={a}"));
    match lines.iter().position(|l| group_of(l) == Some(group)) {
        None => {
            if let Some(e) = entry {
                if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                    lines.push(String::new());
                }
                lines.extend([group.to_owned(), e]);
            }
        }
        Some(s) => {
            let end = lines[s + 1..].iter().position(|l| group_of(l).is_some()).map_or(lines.len(), |k| s + 1 + k);
            match ((s + 1..end).find(|&k| key_of(&lines[k], mime).is_some()), entry) {
                (Some(k), Some(e)) => lines[k] = e,
                (Some(k), None) => {
                    lines.remove(k);
                }
                (None, Some(e)) => {
                    let at = (s + 1..end).rev().find(|&k| !lines[k].trim().is_empty()).map_or(s + 1, |k| k + 1);
                    lines.insert(at, e);
                }
                (None, None) => {}
            }
        }
    }
    lines.iter().map(|l| format!("{l}\n")).collect()
}

pub fn backup(original: Option<&str>) -> String {
    match original {
        Some(t) => format!("{FILE}{t}"),
        None => NO_FILE.to_owned(),
    }
}

pub fn ours(original: Option<&str>) -> String {
    FOLDER_TYPES.iter().fold(original.unwrap_or_default().to_owned(), |text, mime| set_default_app(&text, mime, Some(FLIT_DESKTOP)))
}

pub fn original(backup: &str) -> Option<Option<&str>> {
    match backup.strip_prefix(FILE) {
        Some(t) => Some(Some(t)),
        None if backup == NO_FILE => Some(None),
        None => None,
    }
}

pub fn restore(backup: &str, current: Option<&str>) -> Option<String> {
    let Some(original) = original(backup) else { return current.map(str::to_owned) };
    let current = current.unwrap_or_default();
    if current == ours(original) {
        return original.map(str::to_owned);
    }
    Some(FOLDER_TYPES.iter().fold(current.to_owned(), |text, mime| {
        let previous = original.and_then(|t| default_app(t, mime));
        set_default_app(&text, mime, previous.as_deref())
    }))
}

#[cfg(test)]
#[path = "../test/mimeapps.rs"]
mod tests;
