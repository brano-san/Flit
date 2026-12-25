use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::Command;

pub(crate) fn check(root: &Path, problems: &mut Vec<String>) -> Result<(), Box<dyn Error>> {
    let output = Command::new("git").current_dir(root).args(["ls-files", "-z", "--cached", "--others", "--exclude-standard"]).output()?;
    if !output.status.success() {
        return Err(format!("git ls-files failed: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    for file in String::from_utf8(output.stdout)?.split_terminator('\0') {
        let path = root.join(file);
        let Some(markers) = path.extension().and_then(|ext| ext.to_str()).and_then(markers) else { continue };
        if path.is_file() {
            let source = fs::read(&path)?;
            problems.extend(lines(&String::from_utf8_lossy(&source), markers).into_iter().map(|line| format!("{file}:{line}: comments are not allowed")));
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
