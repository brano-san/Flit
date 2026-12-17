use crate::Found;
use std::fs::File;
use std::path::Path;

mod chm;
mod comic;
mod djvu;
mod epub;
mod fb2;
mod fb3;
mod kfx;
mod lit;
mod lrf;
mod palm;
mod xps;
mod zipped;

pub(crate) const EXTENSIONS: &[&str] = &["epub", "kepub", "fb2", "fbz", "fb3", "xps", "oxps", "cbz", "cbr", "cb7", "cbt", "mobi", "azw", "azw3", "azw4", "prc", "pdb", "kfx", "lrf", "lit", "chm", "djvu", "djv"];

pub(crate) use epub::text as epub_text;

pub(crate) fn handles(ext: &[u8]) -> bool {
    EXTENSIONS.iter().any(|e| e.as_bytes() == ext)
}

pub(crate) fn read(file: &mut File, path: &Path, ext: &str) -> Option<Found> {
    match ext {
        "epub" | "kepub" => epub::read(file, path),
        "fb2" | "fbz" => fb2::read(file, path, ext),
        "fb3" => fb3::read(file, path),
        "xps" | "oxps" => xps::read(file, path),
        "cbz" | "cbr" | "cb7" | "cbt" => comic::read(file, path, ext),
        "mobi" | "azw" | "azw3" | "azw4" | "prc" | "pdb" => palm::read(file),
        "kfx" => {
            let head = crate::read_head(file, 16)?;
            kfx::read(file, &head)
        }
        "lrf" => lrf::read(file, path),
        "lit" => lit::read(file, path),
        "chm" => chm::read(file, path),
        "djvu" | "djv" => djvu::read(file, path),
        _ => None,
    }
}
