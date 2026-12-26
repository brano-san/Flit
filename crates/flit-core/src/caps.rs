use crate::path::{FsPath, PathKind};

pub const WINDOWS_ONLY_ACTIONS: &[&str] = &[
    "file.new_stream",
    "view.streams",
    "file.folder_icon",
    "file.folder_icon_reset",
    "libraries.new",
    "libraries.restore",
    "library.locations",
    "file.share",
    "file.lock_screen",
    "folder.explorer",
    "drive.map",
    "drive.disconnect",
    "view.group.dimensions",
    "view.group.duration",
    "view.group.artist",
    "view.group.version",
];

pub const UNIX_ONLY_ACTIONS: &[&str] = &["item.copy_quoted_path", "file.print", "file.mount_image", "folder.file_manager", "folder.open_admin", "folder.raise_watch_limit", "drive.add_server"];

pub fn is_builtin_archive_action(action: &str) -> bool {
    action.starts_with("archive.") || action == "menu.extract"
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caps {
    pub unix_paths: bool,
}

impl Caps {
    pub fn supports(&self, action: &str) -> bool {
        match self.unix_paths {
            true => !WINDOWS_ONLY_ACTIONS.contains(&action),
            false => !UNIX_ONLY_ACTIONS.contains(&action),
        }
    }

    pub fn is_native(&self, p: &FsPath) -> bool {
        match p.kind() {
            PathKind::Unix => self.unix_paths,
            PathKind::Drive | PathKind::Unc | PathKind::Verbatim => !self.unix_paths,
            PathKind::Computer | PathKind::RecycleBin | PathKind::Home | PathKind::Shell => false,
        }
    }

    pub fn native_path(&self, text: &str) -> Option<FsPath> {
        FsPath::parse(text).filter(|p| self.is_native(p))
    }
}

#[cfg(test)]
#[path = "../test/caps.rs"]
mod tests;
