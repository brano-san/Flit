use crate::i18n::S;
use crate::preview;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(in crate::ui) enum Group {
    #[default]
    Other,
    Video,
    Archive,
    Document,
    Audio,
    Image,
    Code,
    Program,
    Data,
}

const ARCHIVES: &[&str] = &["zip", "7z", "rar", "tar", "gz", "tgz", "xz", "bz2", "zst", "lz4", "lzma", "cab", "iso", "img", "wim", "esd", "dmg", "jar", "nupkg", "whl", "deb", "rpm", "apk", "aab", "appx", "msix", "crate", "vsix"];
const DOCUMENTS: &[&str] = &["pdf", "doc", "docx", "docm", "xls", "xlsx", "xlsm", "ppt", "pptx", "odt", "ods", "odp", "rtf", "epub", "fb2", "djvu", "mobi", "azw3", "psd", "ai", "xps", "one", "pages", "numbers", "key"];
const PROGRAMS: &[&str] = &["exe", "dll", "sys", "msi", "msu", "msp", "ocx", "so", "dylib", "lib", "a", "o", "obj", "pdb", "ilk", "exp", "rlib", "rmeta", "pyd", "pyc", "class", "node", "wasm", "bin", "efi", "mui", "elf", "appimage"];
const DATA: &[&str] = &[
    "db",
    "sqlite",
    "sqlite3",
    "db3",
    "mdb",
    "accdb",
    "mdf",
    "ldf",
    "ldb",
    "edb",
    "dat",
    "data",
    "pak",
    "ucas",
    "utoc",
    "vpk",
    "bsa",
    "ba2",
    "assets",
    "bundle",
    "ress",
    "vhd",
    "vhdx",
    "vmdk",
    "vdi",
    "qcow2",
    "gguf",
    "safetensors",
    "onnx",
    "pt",
    "pth",
    "ckpt",
    "npz",
    "npy",
    "parquet",
    "pack",
    "idx",
    "cache",
    "etl",
    "evtx",
    "dmp",
    "bak",
    "wal",
    "blob",
    "tdata",
];

impl Group {
    pub const ALL: [Group; 9] = [Group::Video, Group::Archive, Group::Document, Group::Audio, Group::Image, Group::Code, Group::Program, Group::Data, Group::Other];

    pub fn of(ext: &str) -> Self {
        let is = |list: &[&str]| list.contains(&ext);
        match preview::kind(ext.as_bytes()) {
            _ if ext.is_empty() => Group::Other,
            _ if is(ARCHIVES) => Group::Archive,
            _ if is(DOCUMENTS) => Group::Document,
            _ if is(PROGRAMS) => Group::Program,
            _ if is(DATA) => Group::Data,
            preview::Kind::Video => Group::Video,
            preview::Kind::Audio => Group::Audio,
            preview::Kind::Image => Group::Image,
            preview::Kind::Code(_) | preview::Kind::Text | preview::Kind::Markdown => Group::Code,
            _ => Group::Other,
        }
    }

    pub fn title(self) -> S {
        match self {
            Group::Video => S::SpaceMapGroupVideo,
            Group::Archive => S::SpaceMapGroupArchives,
            Group::Document => S::SpaceMapGroupDocuments,
            Group::Audio => S::SpaceMapGroupAudio,
            Group::Image => S::SpaceMapGroupImages,
            Group::Code => S::SpaceMapGroupCode,
            Group::Program => S::SpaceMapGroupPrograms,
            Group::Data => S::SpaceMapGroupData,
            Group::Other => S::SpaceMapGroupOther,
        }
    }

    pub fn slot(self) -> Option<usize> {
        Self::ALL.iter().position(|&g| g == self).filter(|_| self != Group::Other)
    }
}
