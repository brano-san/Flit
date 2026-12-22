pub(crate) mod pretty;
pub(crate) mod svg;
mod child;
pub(crate) mod info;
pub(crate) mod document;
mod raw;
mod input;

use flit_core::preview::{self, FolderSummary, Kind, Note, PreviewData, PreviewRequest, PropGroup, FOLDER_SCAN, IMAGE_FILE_LIMIT, POSTER_PX, RTF_BYTES, SNIFF_LIMIT, TEXT_BYTES};
use flit_core::FsPath;
use flit_platform::{parse_process, PreviewPicture, Shell};
use input::{head, regular_file};
use std::io::{BufRead, BufReader, Read};
use std::time::UNIX_EPOCH;

pub(crate) use flit_platform::std_path;

#[cfg(windows)]
fn hidden(m: &std::fs::Metadata, _: &str) -> bool {
    std::os::windows::fs::MetadataExt::file_attributes(m) & 2 != 0
}

#[cfg(not(windows))]
fn hidden(_: &std::fs::Metadata, name: &str) -> bool {
    name.starts_with('.')
}

fn ticks(m: &std::fs::Metadata) -> i64 {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| (d.as_secs() as i64 + 11_644_473_600) * 10_000_000)
}

pub(crate) fn is_elf_program(path: &FsPath) -> bool {
    regular_file(&std_path(path)).is_some_and(|(file, _)| preview::read_elf_program(&mut std::io::BufReader::new(file)))
}

pub(crate) fn icon_container(path: &FsPath, ext: &str) -> bool {
    use std::io::{Seek, SeekFrom};
    if ext.eq_ignore_ascii_case("lnk") {
        let header = [0x4c, 0, 0, 0, 1, 0x14, 2, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
        return head(path, 76).is_some_and(|bytes| bytes.len() == 76 && bytes.starts_with(&header));
    }
    if ext.eq_ignore_ascii_case("msc") {
        let Some(bytes) = head(path, 8192) else { return false };
        let xml = preview::decode(&bytes);
        let mut reader = quick_xml::Reader::from_str(&xml);
        reader.config_mut().trim_text(true);
        loop {
            use quick_xml::events::Event;
            match reader.read_event() {
                Ok(Event::Start(tag) | Event::Empty(tag)) => return tag.name().as_ref() == b"MMC_ConsoleFile",
                Ok(Event::Decl(_) | Event::PI(_) | Event::Comment(_)) => {}
                _ => return false,
            }
        }
    }
    let Some((mut file, meta)) = regular_file(&std_path(path)) else { return false };
    let mut entry = [0u8; 22];
    if file.read_exact(&mut entry).is_err() {
        return false;
    }
    if ext.eq_ignore_ascii_case("icl") && entry.starts_with(&[0, 0, 1, 0]) {
        let count = u16::from_le_bytes([entry[4], entry[5]]);
        let size = u32::from_le_bytes([entry[14], entry[15], entry[16], entry[17]]);
        let offset = u32::from_le_bytes([entry[18], entry[19], entry[20], entry[21]]);
        return count != 0 && size != 0 && offset >= 6 + 16 * u32::from(count) && u64::from(offset) + u64::from(size) <= meta.len();
    }
    let mut offset = [0; 4];
    if !entry.starts_with(b"MZ") || file.seek(SeekFrom::Start(60)).is_err() || file.read_exact(&mut offset).is_err() {
        return false;
    }
    let offset = u32::from_le_bytes(offset);
    let mut signature = [0; 4];
    offset >= 64 && file.seek(SeekFrom::Start(u64::from(offset))).is_ok() && file.read_exact(&mut signature).is_ok() && (signature == *b"PE\0\0" || signature.starts_with(b"NE"))
}

fn folder(req: &PreviewRequest) -> Option<FolderSummary> {
    let mut s = FolderSummary::default();
    for (n, e) in std::fs::read_dir(std_path(&req.path)).ok()?.enumerate() {
        if n == FOLDER_SCAN {
            return Some(s.finish(false));
        }
        if n % 256 == 0 && !req.cancel.is_current(req.gen) {
            return None;
        }
        let Ok((e, m)) = e.and_then(|e| e.metadata().map(|m| (e, m))) else { continue };
        let file_name = e.file_name();
        let name = file_name.to_string_lossy();
        s.add(name.as_bytes(), m.is_dir(), hidden(&m, &name), m.len(), ticks(&m));
    }
    Some(s.finish(true))
}

fn basic<S: Shell>(shell: &mut S, req: &PreviewRequest, note: Option<Note>) -> PreviewData {
    PreviewData::Basic { poster: shell.poster(&req.path, POSTER_PX), note }
}

fn cannot_open() -> PreviewData {
    PreviewData::Basic { poster: None, note: Some(Note::Message(flit_core::i18n::S::PreviewCannotOpen.t().to_owned())) }
}

fn archive<S: Shell>(shell: &mut S, req: &PreviewRequest) -> Option<PreviewData> {
    let current = || req.cancel.is_current(req.gen);
    let result = parse_process::run(&std_path(&req.path), "archive", &[], TEXT_BYTES * 2 + parse_process::ARCHIVE_HEADER.len(), &current);
    if !current() {
        return None;
    }
    archive_preview(shell, req, result)
}

fn archive_preview<S: Shell>(shell: &mut S, req: &PreviewRequest, result: Result<Vec<u8>, parse_process::Error>) -> Option<PreviewData> {
    use parse_process::Error;
    match result {
        Ok(bytes) => {
            let doc = bytes.strip_prefix(parse_process::ARCHIVE_HEADER).and_then(|payload| postcard::take_from_bytes::<preview::ArchivePreview>(payload).ok()).filter(|(_, trailing)| trailing.is_empty()).and_then(|(archive, _)| archive.into_doc());
            Some(doc.map_or_else(cannot_open, PreviewData::Doc))
        }
        Err(Error::TooLarge) => Some(basic(shell, req, Some(Note::TooLarge))),
        Err(Error::TimedOut | Error::PasswordRequired) => Some(basic(shell, req, None)),
        Err(Error::Cancelled) => None,
        _ => Some(cannot_open()),
    }
}

fn other<S: Shell>(shell: &mut S, req: &PreviewRequest, ext: &[u8]) -> Option<PreviewData> {
    if ext.eq_ignore_ascii_case(b"lnk") {
        let note = shell.link_target(&req.path).map(|t| Note::Shortcut(t.display().into_owned()));
        return Some(PreviewData::Basic { poster: None, note });
    }
    if let Some(clsid) = shell.preview_handler(ext) {
        return Some(PreviewData::Handler(clsid));
    }
    let bytes = head(&req.path, SNIFF_LIMIT as usize)?;
    let current = || req.cancel.is_current(req.gen);
    if bytes.starts_with(preview::document::SQLITE_MAGIC) {
        if let Some(doc) = document::read(&req.path, current).and_then(|extract| extract.into_doc(current)) {
            return Some(PreviewData::Doc(doc));
        }
        if !current() {
            return None;
        }
    }
    if preview::looks_binary(&bytes) {
        let poster = shell.poster(&req.path, POSTER_PX);
        let described = bytes.starts_with(b"MZ") || bytes.starts_with(b"\x7fELF") || flit_fileinfo::kind_of_name(req.path.file_name()).is_some();
        if poster.is_some() || described {
            return Some(PreviewData::Basic { poster, note: None });
        }
        return Some(PreviewData::Doc(preview::hex_doc(&bytes, req.size)));
    }
    let whole = req.size <= SNIFF_LIMIT;
    if whole && bytes.iter().find(|b| !b.is_ascii_whitespace()).is_some_and(|&b| b == b'{' || b == b'[') {
        match preview::json::parse(&bytes, b"json", current) {
            Ok(tree) => return Some(PreviewData::Json(tree)),
            Err(preview::json::Error::Cancelled) => return None,
            Err(_) => {}
        }
    }
    let shown = &bytes[..bytes.len().min(TEXT_BYTES)];
    let mut doc = preview::build(Kind::Text, shown);
    doc.truncated |= !whole || shown.len() < bytes.len();
    Some(PreviewData::Doc(doc))
}

const SIGNED: [&[u8]; 12] = [b"msi", b"msp", b"msm", b"msix", b"msixbundle", b"appx", b"appxbundle", b"cab", b"cat", b"ps1", b"psm1", b"psd1"];

fn extension(path: &FsPath) -> &[u8] {
    let name = path.file_name();
    &name[name.len() - flit_core::name::ext_len(name)..]
}

fn is_ours(ext: &[u8]) -> bool {
    matches!(flit_fileinfo::kind(ext), Some(flit_fileinfo::Kind::Book | flit_fileinfo::Kind::Certificate))
}

fn inspector_rows<ShellType: Shell>(shell: &mut ShellType, req: &PreviewRequest, magic: &[u8]) -> Vec<(String, String)> {
    use flit_core::i18n::S;
    let keys: &[(&str, S)] = match req.kind {
        Kind::Image => &[("System.Image.Dimensions", S::DetailsColumnDimensions), ("System.Image.BitDepth", S::PreviewSummaryDepth), ("System.Photo.CameraModel", S::DetailsColumnCameraModel), ("System.Photo.DateTaken", S::DetailsColumnDateTaken)],
        Kind::Video => &[("System.Media.Duration", S::DetailsColumnDuration), ("System.Video.FrameWidth", S::FileinfoFieldResolution), ("System.Video.Compression", S::PreviewSummaryCodec), ("System.Video.FrameRate", S::PreviewSummaryFrameRate)],
        Kind::Audio => &[
            ("System.Title", S::DetailsColumnTitle),
            ("System.Music.Artist", S::DetailsColumnArtist),
            ("System.Music.AlbumTitle", S::DetailsColumnAlbum),
            ("System.Media.Duration", S::DetailsColumnDuration),
            ("System.Audio.EncodingBitrate", S::PreviewSummaryBitrate),
            ("System.Audio.SampleRate", S::PreviewSummarySampleRate),
        ],
        _ if extension(&req.path).eq_ignore_ascii_case(b"pdf") => &[("System.Title", S::DetailsColumnTitle), ("System.Author", S::DetailsColumnAuthors)],
        _ => return Vec::new(),
    };
    let mut rows = shell.inspector_values(&req.path, keys);
    if req.kind == Kind::Image && !rows.iter().any(|(label, _)| label == S::DetailsColumnDimensions.t()) && req.cancel.is_current(req.gen) {
        if let Some((w, h, bits)) = input::dimensions(&req.path, magic) {
            rows.push((S::DetailsColumnDimensions.t().to_owned(), format!("{w} × {h}")));
            if !rows.iter().any(|(label, _)| label == S::PreviewSummaryDepth.t()) {
                rows.push((S::PreviewSummaryDepth.t().to_owned(), bits.to_string()));
            }
        }
    }
    rows
}

pub fn facts<S: Shell>(shell: &mut S, req: &PreviewRequest) -> Option<PreviewData> {
    let current = || req.cancel.is_current(req.gen);
    if !current() {
        return None;
    }
    let ext = extension(&req.path);
    let kind = flit_fileinfo::kind_of_name(req.path.file_name());
    let magic = input::signature(&req.path, req.kind == Kind::Image);
    let portable = magic.starts_with(b"MZ");
    let info = if kind.is_some() || portable || magic.starts_with(&[0x7f, b'E', b'L', b'F']) { info::read(&req.path, req.px, current) } else { None };
    if !current() {
        return None;
    }
    let mut groups = info.as_ref().map(info::groups).unwrap_or_default();
    if groups.is_empty() {
        let mut rows = inspector_rows(shell, req, &magic);
        if rows.is_empty() && current() {
            rows = shell.summary(&req.path);
        }
        if !rows.is_empty() {
            groups.push(PropGroup { title: String::new(), rows });
        }
    }
    if portable || SIGNED.iter().any(|s| ext.eq_ignore_ascii_case(s)) {
        let mut rows = shell.signature(&req.path);
        if !rows.is_empty() {
            let stamp = flit_core::i18n::S::FileinfoSignatureSignedAt.t();
            match groups.iter().position(info::is_signature) {
                Some(at) => {
                    if !rows.iter().any(|(label, _)| label == stamp) {
                        rows.extend(groups[at].rows.iter().filter(|(label, _)| label == flit_core::i18n::S::FileinfoFieldSignedAt.t()).cloned());
                    }
                    groups[at].rows = rows;
                }
                None => groups.push(PropGroup { title: flit_core::i18n::S::FileinfoSectionSignature.t().to_owned(), rows }),
            }
        }
    }
    current().then(|| PreviewData::Facts { poster: info.and_then(|i| i.cover), groups })
}

fn source(path: &FsPath, ext: &[u8]) -> Option<PreviewData> {
    let bytes = if preview::is_svg(ext) {
        let (file, _) = regular_file(&std_path(path))?;
        let mut reader = BufReader::new(file);
        let mut bytes = Vec::new();
        if reader.fill_buf().ok()?.starts_with(&[0x1f, 0x8b]) {
            flate2::read::MultiGzDecoder::new(reader.take(svg::FILE_LIMIT)).take(TEXT_BYTES as u64).read_to_end(&mut bytes).ok()?;
        } else {
            reader.take(TEXT_BYTES as u64).read_to_end(&mut bytes).ok()?;
        }
        bytes
    } else {
        head(path, TEXT_BYTES)?
    };
    let syntax = std::str::from_utf8(ext).ok().and_then(|e| preview::syntax::by_ext(if e.eq_ignore_ascii_case("fb2") { "xml" } else { e }));
    (!preview::looks_binary(&bytes)).then(|| PreviewData::Doc(preview::build(syntax.map_or(Kind::Source, Kind::Code), &bytes)))
}

fn structured(req: &PreviewRequest, ext: &[u8]) -> Option<PreviewData> {
    let source = req.kind == Kind::Source;
    let current = || req.cancel.is_current(req.gen);
    let html = preview::is_html(ext);
    let (mut file, meta) = regular_file(&std_path(&req.path))?;
    let limit = preview::PRETTY_FILE_LIMIT;
    let large = meta.len() > limit || req.size > limit;
    let cap = if html || large || source { TEXT_BYTES } else { limit as usize + 1 };
    let mut bytes = Vec::with_capacity(cap.min(meta.len() as usize));
    while bytes.len() < cap && current() {
        let n = (cap - bytes.len()).min(TEXT_BYTES);
        if file.by_ref().take(n as u64).read_to_end(&mut bytes).ok()? < n {
            break;
        }
    }
    if !current() || preview::looks_binary(&bytes) {
        return None;
    }
    if html {
        let mut doc = preview::html::build(&bytes, source, current)?;
        doc.truncated |= meta.len() > bytes.len() as u64;
        return Some(PreviewData::Doc(doc));
    }
    let error = if large {
        Some(preview::json::Error::TooLarge)
    } else if source {
        None
    } else {
        match preview::json::parse(&bytes, ext, current) {
            Ok(tree) => return Some(PreviewData::Json(tree)),
            Err(preview::json::Error::Cancelled) => return None,
            Err(error) => Some(error),
        }
    };
    bytes.truncate(TEXT_BYTES);
    let mut doc = preview::build(preview::kind(b"json"), &bytes);
    doc.json_error = error;
    doc.truncated |= meta.len() > bytes.len() as u64;
    Some(PreviewData::Doc(doc))
}

pub fn load<S: Shell>(shell: &mut S, req: &PreviewRequest) -> Option<PreviewData> {
    if !req.cancel.is_current(req.gen) {
        return None;
    }
    if req.details {
        return Some(PreviewData::Props(shell.properties(&req.path, &req.style)));
    }
    let ext = extension(&req.path);
    let current = || req.cancel.is_current(req.gen);
    if req.kind != Kind::Source && ext.eq_ignore_ascii_case(b"ipynb") && req.size <= preview::PRETTY_FILE_LIMIT {
        let limit = preview::PRETTY_FILE_LIMIT as usize;
        if let Some(doc) = head(&req.path, limit + 1).filter(|bytes| bytes.len() <= limit).and_then(|bytes| preview::notebook::doc(&bytes)) {
            return current().then_some(PreviewData::Doc(doc));
        }
    }
    if req.kind != Kind::Source && ext.eq_ignore_ascii_case(b"eml") {
        let limit = preview::mail::MAIL_BYTES;
        let bytes = head(&req.path, limit + 1)?;
        return preview::mail::doc(&bytes[..bytes.len().min(limit)], bytes.len() > limit, req.style.decimal, current).map(PreviewData::Doc);
    }
    if matches!(req.kind, Kind::Source | Kind::Code(_)) && (preview::is_html(ext) || preview::is_json(preview::kind(ext))) {
        let data = structured(req, ext);
        return req.cancel.is_current(req.gen).then(|| data.unwrap_or_else(cannot_open));
    }
    let render_file = !matches!(req.kind, Kind::Folder | Kind::Source);
    if render_file && is_ours(ext) {
        if ext.eq_ignore_ascii_case(b"epub") || ext.eq_ignore_ascii_case(b"kepub") {
            if let Some(doc) = document::read(&req.path, current).and_then(|extract| extract.into_doc(current)) {
                return Some(PreviewData::Doc(doc));
            }
            if !current() {
                return None;
            }
        }
        return Some(PreviewData::Basic { poster: None, note: None });
    }
    if render_file && ext.eq_ignore_ascii_case(b"pdf") {
        if let Some(pages) = shell.pdf_document(req) {
            return Some(PreviewData::Pdf(pages));
        }
        if !req.cancel.is_current(req.gen) {
            return None;
        }
    }
    if render_file && preview::is_svg(ext) {
        let result = svg::load(&req.path, req.px, || req.cancel.is_current(req.gen));
        if !req.cancel.is_current(req.gen) {
            return None;
        }
        let fallback = || {
            let kind = preview::syntax::by_ext("xml").map_or(Kind::Text, Kind::Code);
            match head(&req.path, TEXT_BYTES) {
                Some(bytes) if !preview::looks_binary(&bytes) => PreviewData::Doc(preview::build(kind, &bytes)),
                _ => PreviewData::Basic { poster: None, note: None },
            }
        };
        return Some(result.map_or_else(fallback, PreviewData::Image));
    }
    if render_file && preview::is_raw(ext) {
        let path = std_path(&req.path);
        let result = raw::load(&path, req.px, raw::Source::Inspector, || req.cancel.is_current(req.gen));
        return req.cancel.is_current(req.gen).then(|| {
            result.map_or_else(
                || {
                    if cfg!(windows) && std::fs::metadata(path).is_ok_and(|m| m.is_file()) {
                        shell.preview_image(&req.path, req.px).map_or_else(|| basic(shell, req, None), PreviewData::Image)
                    } else {
                        PreviewData::Basic { poster: None, note: None }
                    }
                },
                PreviewData::Image,
            )
        });
    }
    match req.kind {
        Kind::Source => {
            let data = source(&req.path, ext).unwrap_or_else(cannot_open);
            req.cancel.is_current(req.gen).then_some(data)
        }
        Kind::Folder => folder(req).map(PreviewData::Folder),
        Kind::Image if req.size > IMAGE_FILE_LIMIT => Some(basic(shell, req, Some(Note::TooLarge))),
        Kind::Image => {
            let current = || req.cancel.is_current(req.gen);
            let result = shell.preview_picture(&req.path, req.px, &current);
            current().then(|| match result {
                PreviewPicture::Ready(bitmap) => PreviewData::Image(bitmap),
                PreviewPicture::Missing => basic(shell, req, None),
                PreviewPicture::Failed => cannot_open(),
            })
        }
        Kind::Audio => Some(PreviewData::Media { video: false, poster: shell.poster(&req.path, POSTER_PX) }),
        Kind::Video => Some(PreviewData::Media { video: true, poster: shell.poster(&req.path, req.px.max(POSTER_PX)) }),
        Kind::Rtf => match shell.preview_handler(ext) {
            Some(clsid) => Some(PreviewData::Handler(clsid)),
            None => Some(PreviewData::Doc(preview::build(Kind::Rtf, &head(&req.path, RTF_BYTES)?))),
        },
        Kind::Text | Kind::Markdown | Kind::Code(_) => {
            let bytes = head(&req.path, TEXT_BYTES)?;
            if preview::looks_binary(&bytes) {
                return other(shell, req, ext);
            }
            Some(PreviewData::Doc(preview::build_file(req.kind, ext, &bytes)))
        }
        Kind::Other if flit_core::archive::browsable(req.path.file_name()).is_some() => archive(shell, req),
        Kind::Other => other(shell, req, ext),
    }
}

pub(crate) fn thumbnail<S: Shell>(shell: &mut S, req: &flit_core::ui::IconRequest, current: impl Fn() -> bool) -> Option<flit_core::ui::Bitmap> {
    let ext = extension(&req.path);
    if preview::is_svg(ext) {
        return svg::load(&req.path, req.size, current);
    }
    if flit_fileinfo::kind(ext) == Some(flit_fileinfo::Kind::Book) {
        if let Some(cover) = info::read(&req.path, req.size, &current).and_then(|i| i.cover) {
            return Some(cover);
        }
        if !current() {
            return None;
        }
    }
    if preview::is_raw(ext) {
        let path = std_path(&req.path);
        if let Some(image) = raw::load(&path, req.size, raw::Source::Thumbnail, &current) {
            return Some(image);
        }
        if !cfg!(windows) || !std::fs::metadata(path).is_ok_and(|m| m.is_file()) {
            return None;
        }
    }
    if current() {
        shell.thumbnail_current(req, &current)
    } else {
        None
    }
}

#[cfg(test)]
#[path = "../test/preview.rs"]
mod tests;
