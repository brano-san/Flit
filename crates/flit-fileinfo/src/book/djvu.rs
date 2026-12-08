use crate::{Cover, Field, Found, Section};
use flit_core::ui::Bitmap;
use iff::Form;
use std::fs::File;
use std::path::{Path, PathBuf};

mod anno;
mod bzz;
mod iff;
mod iw44;
mod jb2;
mod page;
mod tool;
mod zp;

const MAX_FORM: u64 = crate::MAX_ENTRY_BYTES;
const MAX_TEXT: usize = 4 << 20;
const MAX_SHARED: usize = 8;
const MAX_INCLUDES: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Role {
    Include,
    Page,
    Thumbs,
    Anno,
}

#[derive(Debug)]
struct Part {
    id: String,
    name: String,
    role: Role,
    offset: u64,
}

enum Layout {
    Single,
    Bundled,
    Indirect(PathBuf),
}

struct Doc<'a> {
    file: &'a mut File,
    size: u64,
    end: u64,
    layout: Layout,
    parts: Vec<Part>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Info {
    width: u32,
    height: u32,
    dpi: u32,
    turns: u8,
}

pub(super) fn read(file: &mut File, path: &Path) -> Option<Found> {
    let size = file.metadata().ok()?.len();
    let head = crate::read_at(file, 0, 16)?;
    if head.get(..8)? != b"AT&TFORM" {
        return None;
    }
    let end = (12 + u64::from(iff::be32(head.get(8..)?)?)).min(size);
    let mut doc = match &iff::id(head.get(12..)?)? {
        b"DJVU" => Doc { file, size, end, layout: Layout::Single, parts: Vec::new() },
        b"DJVM" => multi(file, size, end, path)?,
        _ => return None,
    };
    let mut found = Found::default();
    let mut meta = anno::Meta::default();
    let page = doc.first_page();
    let includes = match &page {
        Some(p) => doc.includes(p, 0),
        None => Vec::new(),
    };
    for form in page.iter().chain(includes.iter()) {
        annotations(form, &mut meta);
    }
    let shared: Vec<usize> = doc.parts.iter().enumerate().filter(|(_, p)| p.role == Role::Anno).map(|(i, _)| i).take(MAX_SHARED).collect();
    for i in shared {
        if let Some(form) = doc.load(i) {
            annotations(&form, &mut meta);
        }
    }
    let info = page.as_ref().and_then(|p| info(p.first(b"INFO")?));
    rows(&mut found, &meta);
    let pages = match doc.layout {
        Layout::Single => 1,
        _ => doc.parts.iter().filter(|p| p.role == Role::Page).count(),
    };
    let format = match doc.layout {
        Layout::Single => "DjVu",
        Layout::Bundled => "DjVu (bundled)",
        Layout::Indirect(_) => "DjVu (indirect)",
    };
    found.field(Section::Book, Field::Format, format);
    if pages > 0 {
        found.field(Section::Book, Field::Pages, pages.to_string());
    }
    if let Some(info) = info {
        let (w, h) = if info.turns % 2 == 1 { (info.height, info.width) } else { (info.width, info.height) };
        let mut size = format!("{w} × {h} px");
        if (25..=6000).contains(&info.dpi) {
            let cm = |px: u32| f64::from(px) * 2.54 / f64::from(info.dpi);
            size.push_str(&format!(" ({:.1} × {:.1} cm)", cm(w), cm(h)));
            found.field(Section::Book, Field::Resolution, format!("{} dpi", info.dpi));
        }
        found.field(Section::Book, Field::PageSize, size);
    }
    let rendered = match (&page, info) {
        (Some(p), Some(info)) => page::render(p, &includes, info).map(|b| rotate(b, info.turns)),
        _ => None,
    };
    let cover = rendered.or_else(|| doc.thumbnail()).map(Cover::Decoded).or_else(|| if pages > 0 { tool::render(path).map(Cover::Encoded) } else { None });
    found.cover = cover;
    Some(found)
}

fn multi<'a>(file: &'a mut File, size: u64, end: u64, path: &Path) -> Option<Doc<'a>> {
    let dir = crate::read_at(file, 16, 8)?;
    let dirm = if dir.get(..4)? == b"DIRM" {
        let len = u64::from(iff::be32(dir.get(4..)?)?).min(end.saturating_sub(24)).min(16 << 20);
        crate::read_at(file, 24, len as usize).and_then(|d| directory(&d))
    } else {
        None
    };
    match dirm {
        Some((true, parts)) => Some(Doc { file, size, end, layout: Layout::Bundled, parts }),
        Some((false, parts)) => {
            let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
            Some(Doc { file, size, end, layout: Layout::Indirect(dir), parts })
        }
        None => {
            let parts = iff::walk(file, 16, end)
                .into_iter()
                .filter(|(_, id, _, _)| id == b"FORM")
                .filter_map(|(offset, _, sub, _)| {
                    let role = match &sub {
                        b"DJVU" => Role::Page,
                        b"THUM" => Role::Thumbs,
                        b"DJVI" => Role::Include,
                        _ => return None,
                    };
                    Some(Part { id: String::new(), name: String::new(), role, offset })
                })
                .collect();
            Some(Doc { file, size, end, layout: Layout::Bundled, parts })
        }
    }
}

fn directory(data: &[u8]) -> Option<(bool, Vec<Part>)> {
    let bundled = data.first()? & 0x80 != 0;
    let count = usize::from(u16::from_be_bytes(data.get(1..3)?.try_into().ok()?));
    let mut at = 3;
    let mut offsets = Vec::with_capacity(count);
    if bundled {
        for _ in 0..count {
            offsets.push(u64::from(iff::be32(data.get(at..)?)?));
            at += 4;
        }
    }
    let rest = bzz::decode(data.get(at..)?, count * 1024 + 4096)?;
    let flags = rest.get(count * 3..count * 4)?;
    let mut strings = rest.get(count * 4..)?.split(|&b| b == 0);
    let mut next = || strings.next().map(|s| String::from_utf8_lossy(s).into_owned());
    let mut parts = Vec::with_capacity(count);
    for (i, &flag) in flags.iter().enumerate() {
        let id = next()?;
        let name = if flag & 0x80 != 0 { next()? } else { id.clone() };
        if flag & 0x40 != 0 {
            next()?;
        }
        let role = match flag & 0x3f {
            1 => Role::Page,
            2 => Role::Thumbs,
            3 => Role::Anno,
            _ => Role::Include,
        };
        parts.push(Part { id, name, role, offset: offsets.get(i).copied().unwrap_or(0) });
    }
    Some((bundled, parts))
}

fn safe_name(name: &str) -> Option<&str> {
    const DEVICES: [&str; 4] = ["con", "prn", "aux", "nul"];
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_lowercase();
    let device = DEVICES.contains(&stem.as_str()) || ((stem.starts_with("com") || stem.starts_with("lpt")) && stem.len() == 4);
    let bad = name.is_empty() || name.len() > 255 || name.starts_with('.') || device || name.chars().any(|c| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control());
    (!bad).then_some(name)
}

fn form_at(file: &mut File, offset: u64, size: u64) -> Option<Form> {
    let head = crate::read_at(file, offset, 12)?;
    if head.get(..4)? != b"FORM" {
        return None;
    }
    let len = u64::from(iff::be32(head.get(4..)?)?);
    let body = len.checked_sub(4)?.min(size.saturating_sub(offset + 12));
    if body > MAX_FORM {
        return None;
    }
    let bytes = crate::read_at(file, offset + 12, body as usize)?;
    Some(Form::new(iff::id(head.get(8..)?)?, bytes))
}

impl Doc<'_> {
    fn load(&mut self, index: usize) -> Option<Form> {
        let part = self.parts.get(index)?;
        match &self.layout {
            Layout::Single => None,
            Layout::Bundled => form_at(self.file, part.offset, self.end),
            Layout::Indirect(dir) => {
                let path = dir.join(safe_name(&part.name)?);
                let mut file = File::open(path).ok()?;
                let meta = file.metadata().ok()?;
                if !meta.is_file() || crate::read_at(&mut file, 0, 4)? != b"AT&T" {
                    return None;
                }
                form_at(&mut file, 4, meta.len())
            }
        }
    }

    fn first_page(&mut self) -> Option<Form> {
        match self.layout {
            Layout::Single => form_at(self.file, 4, self.size),
            _ => {
                let index = self.parts.iter().position(|p| p.role == Role::Page)?;
                self.load(index).filter(|f| &f.kind == b"DJVU")
            }
        }
    }

    fn includes(&mut self, form: &Form, depth: usize) -> Vec<Form> {
        let mut out = Vec::new();
        if depth > 2 || self.parts.is_empty() {
            return out;
        }
        let ids: Vec<String> = form.all(b"INCL").take(MAX_INCLUDES).map(|d| String::from_utf8_lossy(d).trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string()).collect();
        for id in ids {
            let Some(index) = self.parts.iter().position(|p| p.id == id) else { continue };
            if let Some(included) = self.load(index).filter(|f| &f.kind == b"DJVI") {
                let nested = self.includes(&included, depth + 1);
                out.push(included);
                out.extend(nested);
            }
        }
        out
    }

    fn thumbnail(&mut self) -> Option<Bitmap> {
        let index = self.parts.iter().position(|p| p.role == Role::Thumbs || p.role == Role::Page)?;
        if self.parts.get(index)?.role != Role::Thumbs {
            return None;
        }
        let form = self.load(index)?;
        let data = form.first(b"TH44")?;
        iw44::decode(&[data], 0)
    }
}

fn annotations(form: &Form, meta: &mut anno::Meta) {
    for chunk in &form.chunks {
        match &chunk.id {
            b"ANTa" => anno::parse(form.data(chunk), meta),
            b"ANTz" => {
                if let Some(text) = bzz::decode(form.data(chunk), MAX_TEXT) {
                    anno::parse(&text, meta);
                }
            }
            _ => {}
        }
    }
}

fn info(data: &[u8]) -> Option<Info> {
    let width = u32::from(u16::from_be_bytes(data.get(0..2)?.try_into().ok()?));
    let height = u32::from(u16::from_be_bytes(data.get(2..4)?.try_into().ok()?));
    let dpi = data.get(6..8).map_or(300, |d| u32::from(u16::from_le_bytes([d[0], d[1]])));
    let turns = match data.get(9).map(|f| f & 7) {
        Some(6) => 1,
        Some(2) => 2,
        Some(5) => 3,
        _ => 0,
    };
    (width > 0 && height > 0).then_some(Info { width, height, dpi, turns })
}

fn rotate(image: Bitmap, turns: u8) -> Bitmap {
    let (w, h) = (image.width as usize, image.height as usize);
    if turns == 0 || image.rgba.len() != w * h * 4 {
        return image;
    }
    let nw = if turns % 2 == 1 { h } else { w };
    let nh = if turns % 2 == 1 { w } else { h };
    let mut rgba = vec![0u8; image.rgba.len()];
    for y in 0..h {
        for x in 0..w {
            let (nx, ny) = match turns % 4 {
                1 => (y, w - 1 - x),
                2 => (w - 1 - x, h - 1 - y),
                _ => (h - 1 - y, x),
            };
            let (s, d) = ((y * w + x) * 4, (ny * nw + nx) * 4);
            if let (Some(src), Some(dst)) = (image.rgba.get(s..s + 4), rgba.get_mut(d..d + 4)) {
                dst.copy_from_slice(src);
            }
        }
    }
    Bitmap { width: nw as u32, height: nh as u32, rgba }
}

fn rows(found: &mut Found, meta: &anno::Meta) {
    let mut put = |field: Field, value: Option<String>| {
        if let Some(v) = value {
            found.field(Section::Book, field, v);
        }
    };
    let list = |v: &Vec<String>| (!v.is_empty()).then(|| v.join(", "));
    put(Field::Title, meta.title.clone().or_else(|| meta.book_title.clone()));
    put(Field::Authors, list(&meta.authors));
    put(Field::Translators, list(&meta.translators));
    put(
        Field::Series,
        meta.series.as_ref().map(|s| match &meta.number {
            Some(n) => format!("{s} #{n}"),
            None => s.clone(),
        }),
    );
    if meta.series.is_none() {
        put(Field::Number, meta.number.clone());
    }
    put(Field::Volume, meta.volume.clone());
    put(Field::Publisher, meta.publisher.clone());
    put(
        Field::Published,
        meta.published.as_ref().map(|p| match meta.month.as_deref().and_then(anno::month) {
            Some(m) if p.len() == 4 && p.bytes().all(|b| b.is_ascii_digit()) => format!("{p}-{m:02}"),
            _ => p.clone(),
        }),
    );
    put(Field::Modified, meta.modified.clone());
    put(Field::Language, meta.language.clone());
    put(Field::Genre, list(&meta.genre));
    put(Field::Isbn, meta.isbn.clone());
    put(Field::Identifier, meta.identifier.clone());
    put(Field::Description, meta.description.clone());
    put(Field::Rights, meta.rights.clone());
    put(Field::Producer, meta.producer.clone());
    put(Field::Comments, meta.comments.clone());
}

#[cfg(test)]
#[path = "../../test/djvu.rs"]
mod tests;
