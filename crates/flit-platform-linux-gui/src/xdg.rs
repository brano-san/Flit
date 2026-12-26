use crate::text_file;
use flit_core::i18n::S;
use flit_core::provider::Template;
use flit_core::ui::{NewTemplate, TemplateNames};
use flit_core::{FsPath, Location};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

const APP: &str = "flit";

const USER_DIRS: [(&str, &str, &str, &str); 8] = [
    ("shell:Desktop", "XDG_DESKTOP_DIR", "Desktop", "user-desktop"),
    ("shell:Downloads", "XDG_DOWNLOAD_DIR", "Downloads", "folder-download"),
    ("shell:Personal", "XDG_DOCUMENTS_DIR", "Documents", "folder-documents"),
    ("shell:My Pictures", "XDG_PICTURES_DIR", "Pictures", "folder-pictures"),
    ("shell:My Music", "XDG_MUSIC_DIR", "Music", "folder-music"),
    ("shell:My Video", "XDG_VIDEOS_DIR", "Videos", "folder-videos"),
    ("shell:Templates", "XDG_TEMPLATES_DIR", "Templates", "folder-templates"),
    ("shell:Public", "XDG_PUBLICSHARE_DIR", "Public", "folder-publicshare"),
];

fn absolute_var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute())
}

pub fn home() -> Option<PathBuf> {
    absolute_var("HOME")
}

fn base(var: &str, under_home: &str) -> Option<PathBuf> {
    absolute_var(var).or_else(|| Some(home()?.join(under_home)))
}

pub fn config_home() -> Option<PathBuf> {
    base("XDG_CONFIG_HOME", ".config")
}

pub fn data_home() -> Option<PathBuf> {
    base("XDG_DATA_HOME", ".local/share")
}

pub fn state_dir() -> Option<PathBuf> {
    Some(base("XDG_STATE_HOME", ".local/state")?.join(APP))
}

pub fn cache_dir() -> Option<PathBuf> {
    Some(base("XDG_CACHE_HOME", ".cache")?.join(APP))
}

pub fn config_dir() -> Option<PathBuf> {
    Some(config_home()?.join(APP))
}

pub fn default_manager(on: bool) -> std::io::Result<()> {
    use flit_core::mimeapps;
    let missing = || std::io::Error::new(std::io::ErrorKind::NotFound, "no HOME or XDG_CONFIG_HOME");
    let list = config_home().ok_or_else(missing)?.join("mimeapps.list");
    let saved = config_dir().ok_or_else(missing)?.join("default-manager.backup");
    let current = text_file::read(&list)?;
    if on {
        if !saved.exists() {
            text_file::write(&saved, &mimeapps::backup(current.as_deref()))?;
        }
        return text_file::update(&list, current.as_deref(), &mimeapps::ours(current.as_deref()));
    }
    let Some(backup) = text_file::read(&saved)? else { return Ok(()) };
    match mimeapps::restore(&backup, current.as_deref()) {
        Some(text) => text_file::update(&list, current.as_deref(), &text)?,
        None => {
            let _ = std::fs::remove_file(&list);
        }
    }
    std::fs::remove_file(&saved)
}

pub fn launch_exe() -> std::io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let (image, dir) = (std::env::var_os("APPIMAGE"), std::env::var_os("APPDIR"));
    Ok(launch_path(&exe, image.as_deref(), dir.as_deref()))
}

fn launch_path(exe: &Path, image: Option<&OsStr>, dir: Option<&OsStr>) -> PathBuf {
    let replaced = || exe.as_os_str().as_bytes().strip_suffix(b" (deleted)").map(|path| Path::new(OsStr::from_bytes(path))).filter(|path| path.is_file());
    flit_core::mimeapps::appimage_path(exe, image, dir).or_else(replaced).unwrap_or(exe).to_path_buf()
}

pub fn activation_text(exe: &Path) -> String {
    format!("[D-BUS Service]\nName=org.freedesktop.FileManager1\nExec=\"{}\" --dbus-activated\n", exe.display())
}

pub fn swap_file(on: bool, target: &Path, saved: &Path, ours: &str) -> std::io::Result<()> {
    use flit_core::mimeapps;
    let current = text_file::read(target)?;
    if on {
        if !saved.exists() {
            text_file::write(saved, &mimeapps::backup(current.as_deref()))?;
        }
        return text_file::update(target, current.as_deref(), ours);
    }
    let Some(backup) = text_file::read(saved)? else { return Ok(()) };
    match mimeapps::original(&backup) {
        Some(Some(text)) if current.as_deref() == Some(ours) => text_file::write(target, text)?,
        Some(None) if current.as_deref() == Some(ours) => std::fs::remove_file(target)?,
        _ => {}
    }
    std::fs::remove_file(saved)
}

pub fn bus_activation(on: bool) -> std::io::Result<()> {
    let missing = || std::io::Error::new(std::io::ErrorKind::NotFound, "no HOME or XDG_DATA_HOME");
    let target = data_home().ok_or_else(missing)?.join("dbus-1/services/org.freedesktop.FileManager1.service");
    let saved = config_dir().ok_or_else(missing)?.join("file-manager1.backup");
    swap_file(on, &target, &saved, &activation_text(&launch_exe()?))
}

pub fn desktop_text(exe: &Path) -> String {
    let quoted: String = exe
        .to_string_lossy()
        .chars()
        .map(|c| match c {
            '"' | '`' | '$' => format!("\\\\{c}"),
            '\\' => "\\\\\\\\".to_owned(),
            '%' => "%%".to_owned(),
            _ => c.to_string(),
        })
        .collect();
    let line = |l: &str| match l.strip_prefix("Exec=flit") {
        Some(rest) => format!("Exec=\"{quoted}\"{rest}\n"),
        None => format!("{l}\n"),
    };
    include_str!("../../../assets/flit.desktop").lines().map(line).collect()
}

pub fn desktop_entry(on: bool) -> std::io::Result<()> {
    let missing = || std::io::Error::new(std::io::ErrorKind::NotFound, "no HOME or XDG_DATA_HOME");
    let target = data_home().ok_or_else(missing)?.join("applications").join(flit_core::mimeapps::FLIT_DESKTOP);
    let saved = config_dir().ok_or_else(missing)?.join("desktop-entry.backup");
    swap_file(on, &target, &saved, &desktop_text(&launch_exe()?))
}

pub fn runtime_dir() -> Option<PathBuf> {
    absolute_var("XDG_RUNTIME_DIR")
}

fn unquote(v: &[u8]) -> Option<Vec<u8>> {
    let inner = v.strip_prefix(b"\"")?.strip_suffix(b"\"")?;
    let mut out = Vec::with_capacity(inner.len());
    let mut bytes = inner.iter();
    while let Some(&b) = bytes.next() {
        out.push(if b == b'\\' { *bytes.next()? } else { b });
    }
    Some(out)
}

pub fn parse_user_dirs(text: &[u8], home: &[u8]) -> Vec<(String, Vec<u8>)> {
    text.split(|&b| b == b'\n')
        .filter_map(|line| {
            let line = line.trim_ascii();
            if line.starts_with(b"#") {
                return None;
            }
            let eq = line.iter().position(|&b| b == b'=')?;
            let key = std::str::from_utf8(&line[..eq]).ok()?.trim().to_owned();
            let value = unquote(line[eq + 1..].trim_ascii())?;
            let path = match value.strip_prefix(b"$HOME") {
                Some(rest) if rest.is_empty() || rest.starts_with(b"/") => [home, rest].concat(),
                Some(_) => return None,
                None if value.starts_with(b"/") => value,
                None => return None,
            };
            Some((key, path))
        })
        .collect()
}

pub(crate) fn user_dirs_file() -> Option<PathBuf> {
    Some(config_home()?.join("user-dirs.dirs"))
}

pub fn user_dirs_from(text: &[u8], home: &Path) -> Vec<(&'static str, PathBuf)> {
    let parsed = parse_user_dirs(text, home.as_os_str().as_bytes());
    USER_DIRS.iter().map(|(_, key, fallback, _)| (*key, parsed.iter().rev().find(|(k, _)| k == key).map_or_else(|| home.join(fallback), |(_, p)| PathBuf::from(OsStr::from_bytes(p))))).collect()
}

pub fn user_dir(shell_name: &str) -> Option<PathBuf> {
    let home = home()?;
    let (_, key, fallback, _) = USER_DIRS.iter().find(|(s, k, f, _)| s.eq_ignore_ascii_case(shell_name) || k.eq_ignore_ascii_case(shell_name) || f.eq_ignore_ascii_case(shell_name.trim_start_matches("shell:")))?;
    let configured = user_dirs_file().and_then(|f| std::fs::read(f).ok()).and_then(|text| parse_user_dirs(&text, home.as_os_str().as_bytes()).into_iter().rev().find(|(k, _)| k == key).map(|(_, p)| p));
    Some(configured.map_or_else(|| home.join(fallback), |p| PathBuf::from(OsStr::from_bytes(&p))))
}

pub fn user_dir_icon(path: &Path) -> Option<&'static str> {
    USER_DIRS.iter().find(|(shell, ..)| user_dir(shell).as_deref() == Some(path)).map(|(.., icon)| *icon)
}

pub fn folder_kind_with(path: &Path, dir: impl Fn(&str) -> Option<PathBuf>) -> Option<flit_core::desktop_ini::FolderKind> {
    use flit_core::desktop_ini::FolderKind;
    let kinds = [("XDG_DOCUMENTS_DIR", FolderKind::Documents), ("XDG_PICTURES_DIR", FolderKind::Pictures), ("XDG_MUSIC_DIR", FolderKind::Music), ("XDG_VIDEOS_DIR", FolderKind::Videos)];
    kinds.into_iter().find(|(key, _)| dir(key).as_deref() == Some(path)).map(|(_, kind)| kind)
}

pub fn folder_kind(path: &Path) -> Option<flit_core::desktop_ini::FolderKind> {
    if home().as_deref() == Some(path) {
        return None;
    }
    folder_kind_with(path, user_dir)
}

pub fn fs_path(p: &Path) -> Option<FsPath> {
    FsPath::parse_exact(p.as_os_str().as_bytes())
}

pub fn known_folder(name: &str) -> Option<Location> {
    let path = if name.eq_ignore_ascii_case("shell:Profile") { home()? } else { user_dir(name)? };
    std::fs::metadata(&path).is_ok_and(|m| m.is_dir()).then(|| fs_path(&path).map(Location::from_local)).flatten()
}

pub fn templates_in(dir: &Path) -> Vec<NewTemplate> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<NewTemplate> = entries
        .filter_map(Result::ok)
        .filter(|e| e.metadata().is_ok_and(|m| m.is_file()) && !e.file_name().as_bytes().starts_with(b"."))
        .filter_map(|e| {
            let name = e.file_name();
            let bytes = name.as_bytes();
            let dot = bytes.iter().rposition(|&b| b == b'.').filter(|&k| k > 0);
            let (stem, ext) = dot.map_or((bytes, &b""[..]), |k| bytes.split_at(k));
            let label = String::from_utf8_lossy(stem).into_owned();
            Some(NewTemplate { label: label.clone(), ext: String::from_utf8(ext.to_vec()).ok()?, stem: label, template: Template::Copy(fs_path(&e.path())?), names: None })
        })
        .collect();
    out.sort_by_cached_key(|t| t.label.to_lowercase());
    out
}

pub const SHELL_SCRIPT: &[u8] = b"#!/bin/sh\n\n";

pub fn builtin_templates() -> [NewTemplate; 4] {
    let made = |label: S, ext: &str, stem: S, template: Template| NewTemplate { label: label.t().to_owned(), ext: ext.to_owned(), stem: stem.t().to_owned(), template, names: Some(TemplateNames { label, stem }) };
    [
        made(S::MenuEmptyFile, "", S::UiOpsNewFileName, Template::Empty),
        made(S::MenuTextDocument, ".txt", S::MenuNewTextDocument, Template::Empty),
        made(S::MenuMarkdownDocument, ".md", S::MenuNewMarkdownDocument, Template::Empty),
        made(S::MenuShellScript, ".sh", S::MenuNewShellScript, Template::Data(SHELL_SCRIPT.to_vec())),
    ]
}

fn is_empty(template: &Template) -> bool {
    match template {
        Template::Copy(p) => flit_platform_linux::host(p).and_then(|p| std::fs::metadata(p).ok()).is_some_and(|m| m.len() == 0),
        Template::Empty => true,
        Template::Data(d) => d.is_empty(),
    }
}

fn covers(user: &NewTemplate, builtin: &NewTemplate) -> bool {
    let same_empty_kind = builtin.template == Template::Empty && user.ext.eq_ignore_ascii_case(&builtin.ext) && is_empty(&user.template);
    user.label.to_lowercase() == builtin.label().to_lowercase() || same_empty_kind
}

pub fn with_builtins(user: Vec<NewTemplate>) -> Vec<NewTemplate> {
    let mut out: Vec<NewTemplate> = builtin_templates().into_iter().filter(|b| !user.iter().any(|u| covers(u, b))).collect();
    out.extend(user);
    out
}

pub fn templates() -> Vec<NewTemplate> {
    with_builtins(user_dir("shell:Templates").filter(|d| home().is_none_or(|h| h != *d)).map(|d| templates_in(&d)).unwrap_or_default())
}

#[cfg(test)]
#[path = "../test/xdg.rs"]
mod tests;
