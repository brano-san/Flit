use std::fs;
use std::io;
use std::path::Path;

const SKIPPED_DIRS: [&str; 3] = [".git", ".claude", "target"];

pub(crate) fn check_dir(root: &Path, dir: &Path, problems: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if !SKIPPED_DIRS.iter().any(|name| entry.file_name() == *name) {
                check_dir(root, &path, problems)?;
            }
        } else if let Some(markers) = path.extension().and_then(|ext| ext.to_str()).and_then(markers) {
            let relative = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            let source = fs::read_to_string(&path)?;
            problems.extend(lines(&source, markers).into_iter().map(|line| format!("{relative}:{line}: comments are not allowed")));
        }
    }
    Ok(())
}

pub(crate) fn markers(extension: &str) -> Option<&'static [&'static str]> {
    match extension {
        "rs" | "hlsl" | "wgsl" => Some(&["//", "/*"]),
        "toml" | "yml" | "yaml" | "sh" | "py" => Some(&["#"]),
        "ps1" => Some(&["#", "<#"]),
        _ => None,
    }
}

pub(crate) fn lines(source: &str, markers: &[&str]) -> Vec<usize> {
    let is_comment = |line: &str| !line.starts_with("#!/") && markers.iter().any(|marker| line.starts_with(marker));
    source.lines().enumerate().filter(|(_, line)| is_comment(line.trim_start())).map(|(at, _)| at + 1).collect()
}
