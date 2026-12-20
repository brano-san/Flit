use flit_core::ui::options::SavedLayout;
use std::path::{Path, PathBuf};

const EXT: &str = "json";

pub fn dir(state: Option<PathBuf>) -> Option<PathBuf> {
    state.map(|d| d.join("layouts"))
}

fn file(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.{EXT}"))
}

pub fn list(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut names: Vec<String> = entries
        .filter_map(|e| {
            let p = e.ok()?.path();
            (p.extension()? == EXT).then(|| p.file_stem()?.to_str().map(str::to_owned)).flatten()
        })
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names
}

pub fn save(dir: &Path, name: &str, layout: &SavedLayout) -> std::io::Result<()> {
    load(dir, name)?;
    let text = serde_json::to_string_pretty(layout).map_err(std::io::Error::other)?;
    crate::settings::write_atomic(&file(dir, name), text.as_bytes())
}

pub fn load(dir: &Path, name: &str) -> crate::schema::Loaded<SavedLayout> {
    crate::schema::read(&file(dir, name))?.map(|bytes| serde_json::from_slice(&bytes).map_err(std::io::Error::other)).transpose()
}

pub fn delete(dir: &Path, name: &str) -> std::io::Result<()> {
    load(dir, name)?;
    std::fs::remove_file(file(dir, name))
}

pub enum Applied {
    Loaded(Option<Box<SavedLayout>>),
    Changed { saved: bool, names: Vec<String> },
}

pub fn apply(dir: Option<PathBuf>, cmd: flit_core::ui::LayoutCmd) -> (String, std::io::Result<Applied>) {
    use flit_core::ui::LayoutCmd;
    let name = match &cmd {
        LayoutCmd::Load(n) | LayoutCmd::Delete(n) | LayoutCmd::Save(n, _) => n.clone(),
    };
    let run = || {
        let dir = dir.as_deref().ok_or(std::io::ErrorKind::NotFound)?;
        let saved = matches!(cmd, LayoutCmd::Save(..));
        match cmd {
            LayoutCmd::Load(_) => return load(dir, &name).map(|layout| Applied::Loaded(layout.map(Box::new))),
            LayoutCmd::Save(_, layout) => save(dir, &name, &layout)?,
            LayoutCmd::Delete(_) => delete(dir, &name)?,
        }
        Ok(Applied::Changed { saved, names: list(dir) })
    };
    let result = run();
    (name, result)
}

#[cfg(test)]
#[path = "../test/layouts.rs"]
mod tests;
