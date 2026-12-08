use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::System::Registry::HKEY_CLASSES_ROOT;
use windows::Win32::System::Threading::{GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE};

const FILE: &str = "blocked-preview-handlers.txt";
const END_WAIT_MS: u32 = 2000;
const SURROGATES: [&str; 2] = ["prevhost.exe", "dllhost.exe"];

static BLOCKED: Mutex<Option<BTreeMap<String, String>>> = Mutex::new(None);

pub(crate) fn parse(text: &str) -> BTreeMap<String, String> {
    text.lines().filter_map(|line| line.split_once('\t')).map(|(clsid, stamp)| (clsid.trim().to_ascii_uppercase(), stamp.trim().to_owned())).filter(|(clsid, _)| !clsid.is_empty()).collect()
}

pub(crate) fn render(list: &BTreeMap<String, String>) -> String {
    list.iter().map(|(clsid, stamp)| format!("{clsid}\t{stamp}\n")).collect()
}

pub(crate) fn still_blocked(list: &BTreeMap<String, String>, clsid: &str, stamp: &str) -> bool {
    list.get(&clsid.to_ascii_uppercase()).is_some_and(|s| s == stamp)
}

pub(crate) fn store() -> Option<PathBuf> {
    #[cfg(test)]
    {
        Some(crate::test_temp().join(format!("flit-{FILE}-{}", std::process::id())))
    }
    #[cfg(not(test))]
    {
        use flit_platform::ProfilePlatform;
        crate::Windows::state_dir().map(|d| d.join(FILE))
    }
}

fn with_list<T>(f: impl FnOnce(&mut BTreeMap<String, String>) -> T) -> T {
    let mut guard = BLOCKED.lock().unwrap_or_else(|e| e.into_inner());
    let list = guard.get_or_insert_with(|| store().and_then(|p| std::fs::read_to_string(p).ok()).map(|t| parse(&t)).unwrap_or_default());
    f(list)
}

fn save(list: &BTreeMap<String, String>) {
    let Some(path) = store() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    if let Err(e) = std::fs::write(&tmp, render(list)).and_then(|()| std::fs::rename(&tmp, &path)) {
        tracing::warn!("cannot save {}: {e}", path.display());
    }
}

fn class_key(clsid: &str) -> String {
    format!(r"CLSID\{clsid}")
}

pub(crate) fn server(clsid: &str) -> Option<PathBuf> {
    let key = class_key(clsid);
    if let Some(dll) = crate::places::string(HKEY_CLASSES_ROOT, Some(&format!(r"{key}\InprocServer32")), None) {
        return Some(PathBuf::from(dll.trim().trim_matches('"')));
    }
    let exe = crate::places::string(HKEY_CLASSES_ROOT, Some(&format!(r"{key}\LocalServer32")), None)?;
    Some(PathBuf::from(command_program(&exe)))
}

pub(crate) fn command_program(command: &str) -> &str {
    let command = command.trim();
    match command.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or(rest),
        None => command.split(" -").next().unwrap_or(command).split(" /").next().unwrap_or(command).trim(),
    }
}

fn file_stamp(path: &Path) -> String {
    let meta = std::fs::metadata(path).ok();
    let len = meta.as_ref().map_or(0, |m| m.len());
    let modified = meta.and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    format!("{}|{len}|{modified}", path.display())
}

fn stamp(clsid: &str) -> String {
    server(clsid).map(|p| file_stamp(&p)).unwrap_or_default()
}

pub(crate) fn blocked(clsid: &str) -> bool {
    let known = with_list(|list| list.contains_key(&clsid.to_ascii_uppercase()));
    if !known {
        return false;
    }
    let current = stamp(clsid);
    with_list(|list| {
        if still_blocked(list, clsid, &current) {
            return true;
        }
        list.remove(&clsid.to_ascii_uppercase());
        save(list);
        tracing::info!("preview handler {clsid} changed since it stopped responding, trying it again");
        false
    })
}

pub(crate) fn block(clsid: &str) {
    let current = stamp(clsid);
    with_list(|list| {
        list.insert(clsid.to_ascii_uppercase(), current);
        save(list);
    });
}

pub(crate) fn name(clsid: &str) -> String {
    let key = class_key(clsid);
    let named = |value: Option<&str>| crate::places::string(HKEY_CLASSES_ROOT, Some(&key), value).and_then(crate::places::indirect).filter(|s| !s.trim().is_empty());
    named(Some("DisplayName")).or_else(|| named(None)).or_else(|| server(clsid).and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))).unwrap_or_else(|| clsid.to_owned())
}

fn image_name(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let named = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(process);
        named.ok()?;
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&path).file_name().map(|n| n.to_string_lossy().to_ascii_lowercase())
    }
}

pub(crate) fn is_surrogate(pid: u32) -> bool {
    pid != 0 && pid != unsafe { GetCurrentProcessId() } && image_name(pid).is_some_and(|n| SURROGATES.contains(&n.as_str()))
}

pub(crate) fn end_surrogate(pid: u32) -> bool {
    if !is_surrogate(pid) {
        return false;
    }
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid) else { return false };
        let ended = TerminateProcess(process, 1).is_ok() && WaitForSingleObject(process, END_WAIT_MS) == WAIT_OBJECT_0;
        let _ = CloseHandle(process);
        ended
    }
}

#[cfg(test)]
#[path = "../test/prevguard.rs"]
mod tests;
