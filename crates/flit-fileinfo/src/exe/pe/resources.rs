use super::{icon, u16le, u32le, utf16, Image, DIR_RESOURCE};
use crate::{Cover, Found, Section};
use std::io::{Read, Seek};

pub(super) const RT_ICON: u16 = 3;
pub(super) const RT_GROUP_ICON: u16 = 14;
pub(super) const RT_VERSION: u16 = 16;
pub(super) const RT_MANIFEST: u16 = 24;
const MAX_ENTRIES: usize = 1 << 16;
const MAX_TYPES: usize = 64;
const MAX_ICON_GROUPS: usize = 10;
const MAX_ICON_BYTES: usize = 8 << 20;

pub(super) struct Tree {
    rva: u32,
    size: u32,
    types: Vec<Entry>,
}

#[derive(Clone, Copy)]
struct Entry {
    name: u32,
    target: u32,
}

impl Entry {
    fn id(self) -> Option<u16> {
        (self.name & 0x8000_0000 == 0).then_some(self.name as u16)
    }

    fn subdir(self) -> Option<u32> {
        (self.target & 0x8000_0000 != 0).then_some(self.target & 0x7fff_ffff)
    }
}

impl Tree {
    pub(super) fn open<R: Read + Seek>(img: &mut Image<'_, R>) -> Option<Tree> {
        let dir = img.dir(DIR_RESOURCE)?;
        let mut tree = Tree { rva: dir.rva, size: dir.size.max(16), types: Vec::new() };
        tree.types = tree.entries(img, 0);
        (!tree.types.is_empty()).then_some(tree)
    }

    fn header<R: Read + Seek>(&self, img: &mut Image<'_, R>, off: u32) -> Option<usize> {
        if off >= self.size {
            return None;
        }
        let head = img.at(self.rva.checked_add(off)?, 16)?;
        Some(usize::from(u16le(&head, 12)?) + usize::from(u16le(&head, 14)?))
    }

    fn entries<R: Read + Seek>(&self, img: &mut Image<'_, R>, off: u32) -> Vec<Entry> {
        let Some(count) = self.header(img, off) else { return Vec::new() };
        let count = count.min(MAX_ENTRIES);
        let Some(at) = self.rva.checked_add(off).and_then(|a| a.checked_add(16)) else { return Vec::new() };
        let raw = img.upto(at, count * 8).unwrap_or_default();
        raw.as_chunks::<8>().0.iter().filter_map(|e| Some(Entry { name: u32le(e, 0)?, target: u32le(e, 4)? })).collect()
    }

    fn name<R: Read + Seek>(&self, img: &mut Image<'_, R>, entry: Entry) -> String {
        if let Some(id) = entry.id() {
            return format!("#{id}");
        }
        let off = entry.name & 0x7fff_ffff;
        let text = (off < self.size)
            .then(|| self.rva.checked_add(off))
            .flatten()
            .and_then(|at| {
                let len = usize::from(u16le(&img.at(at, 2)?, 0)?).min(256);
                img.at(at.checked_add(2)?, len * 2)
            })
            .map(|raw| utf16(&raw))
            .unwrap_or_default();
        if text.trim().is_empty() {
            "?".to_owned()
        } else {
            text
        }
    }

    fn data<R: Read + Seek>(&self, img: &mut Image<'_, R>, mut entry: Entry, max: usize) -> Option<Vec<u8>> {
        for _ in 0..3 {
            match entry.subdir() {
                Some(off) => entry = *self.entries(img, off).first()?,
                None => break,
            }
        }
        if entry.subdir().is_some() || entry.target >= self.size {
            return None;
        }
        let record = img.at(self.rva.checked_add(entry.target)?, 8)?;
        let (rva, size) = (u32le(&record, 0)?, u32le(&record, 4)? as usize);
        if size == 0 || size > max {
            return None;
        }
        img.at(rva, size)
    }

    fn of_type(&self, id: u16) -> Option<Entry> {
        self.types.iter().copied().find(|e| e.id() == Some(id))
    }

    fn names<R: Read + Seek>(&self, img: &mut Image<'_, R>, id: u16) -> Vec<Entry> {
        match self.of_type(id).and_then(Entry::subdir) {
            Some(off) => self.entries(img, off),
            None => Vec::new(),
        }
    }

    pub(super) fn first_data<R: Read + Seek>(&self, img: &mut Image<'_, R>, id: u16, max: usize) -> Option<Vec<u8>> {
        let entry = self.of_type(id)?;
        self.data(img, entry, max)
    }

    pub(super) fn manifest<R: Read + Seek>(&self, img: &mut Image<'_, R>) -> Option<Vec<u8>> {
        let names = self.names(img, RT_MANIFEST);
        let entry = (1..=3).find_map(|id| names.iter().copied().find(|e| e.id() == Some(id))).or_else(|| names.first().copied())?;
        self.data(img, entry, 1 << 20)
    }

    pub(super) fn summary<R: Read + Seek>(&self, img: &mut Image<'_, R>, found: &mut Found) {
        let mut rows = Vec::new();
        for entry in self.types.iter().copied().take(MAX_TYPES) {
            let count = match entry.subdir() {
                Some(off) => self.header(img, off).unwrap_or(0),
                None => 1,
            };
            if count == 0 {
                continue;
            }
            let label = match entry.id() {
                Some(id) => type_name(id).map_or_else(|| format!("Type {id}"), str::to_owned),
                None => self.name(img, entry),
            };
            rows.push((entry.id().is_none(), label, count));
        }
        rows.sort_by_key(|(named, ..)| *named);
        for (_, label, count) in rows {
            found.text(Section::Resources, label, count.to_string());
        }
    }

    pub(super) fn icons<R: Read + Seek>(&self, img: &mut Image<'_, R>, found: &mut Found) {
        let mut groups = self.names(img, RT_GROUP_ICON);
        groups.sort_by_key(|e| e.id().is_some());
        let mut images: Option<Vec<Entry>> = None;
        for (index, group) in groups.into_iter().take(MAX_ICON_GROUPS).enumerate() {
            let Some(dir) = self.data(img, group, 64 * 1024) else { continue };
            let members = icon::group(&dir);
            if members.is_empty() {
                continue;
            }
            let mut sizes: Vec<u32> = members.iter().map(|m| m.width).collect();
            sizes.sort_unstable();
            sizes.dedup();
            let list = sizes.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
            let label = self.name(img, group);
            found.text(Section::Icons, label, format!("{list} px"));
            if index == 0 && found.cover.is_none() {
                let images = images.get_or_insert_with(|| self.names(img, RT_ICON));
                let mut order = members.clone();
                order.sort_by_key(|m| std::cmp::Reverse((m.width, m.bits)));
                for member in order.iter().take(4) {
                    let Some(entry) = images.iter().copied().find(|e| e.id() == Some(member.id)) else { continue };
                    let Some(bytes) = self.data(img, entry, MAX_ICON_BYTES) else { continue };
                    if bytes.starts_with(b"\x89PNG") {
                        found.cover = Some(Cover::Encoded(bytes));
                        break;
                    }
                    if let Some(bitmap) = icon::dib(&bytes) {
                        found.cover = Some(Cover::Decoded(bitmap));
                        break;
                    }
                }
            }
        }
    }
}

fn type_name(id: u16) -> Option<&'static str> {
    Some(match id {
        1 => "Cursor images",
        2 => "Bitmaps",
        3 => "Icon images",
        4 => "Menus",
        5 => "Dialogs",
        6 => "String tables",
        7 => "Font directories",
        8 => "Fonts",
        9 => "Accelerators",
        10 => "RCDATA",
        11 => "Message tables",
        12 => "Cursors",
        14 => "Icons",
        16 => "Version",
        17 => "Dialog includes",
        19 => "Plug and Play",
        20 => "VxD",
        21 => "Animated cursors",
        22 => "Animated icons",
        23 => "HTML",
        24 => "Manifest",
        240 => "Dialog init data",
        241 => "Toolbars",
        _ => return None,
    })
}
