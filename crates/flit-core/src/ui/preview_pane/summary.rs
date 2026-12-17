use super::*;
use crate::a11y::{Role, Tree};
use crate::archive::Format;

const ARCHIVE: &str = "\u{E7B8}";
const TABLE: &str = "\u{E8A9}";
const CODE: &str = "\u{E756}";
const TEXT: &str = "\u{E8A5}";
const DASH: &str = "—";
const HANDLER_METRICS: usize = 6;

enum Office {
    Spreadsheet,
    Presentation,
    Document,
}

fn office_kind(ext: &str) -> Office {
    match ext {
        "xls" | "xlsx" | "xlsm" | "xlsb" | "xlt" | "xltx" | "xltm" | "ods" | "ots" | "numbers" => Office::Spreadsheet,
        "ppt" | "pptx" | "pptm" | "pps" | "ppsx" | "ppsm" | "pot" | "potx" | "potm" | "odp" | "otp" | "key" => Office::Presentation,
        _ => Office::Document,
    }
}

enum Label {
    Key(S),
    Text(String),
}

impl Label {
    fn t(&self) -> &str {
        match self {
            Self::Key(key) => key.t(),
            Self::Text(text) => text,
        }
    }
}

fn keyed(metrics: impl IntoIterator<Item = (S, String)>) -> Vec<(Label, String)> {
    metrics.into_iter().map(|(key, value)| (Label::Key(key), value)).collect()
}

pub(super) struct Summary {
    icon: &'static str,
    pub(super) subtitle: String,
    metrics: Vec<(Label, String)>,
    packed: Option<f32>,
    stacked: bool,
    multiline: u8,
    pub short: bool,
    scale: f32,
}

fn size(bytes: u64, decimal: bool) -> String {
    let mut value = String::new();
    format::size_in(&mut value, bytes, decimal);
    value
}

fn member_icon(row: &preview::ArchiveRow) -> &'static str {
    let name = row.name.as_bytes();
    if crate::archive::browsable(name).is_some() {
        return ARCHIVE;
    }
    match preview::kind_of(name) {
        Kind::Code(_) => CODE,
        Kind::Text | Kind::Markdown | Kind::Rtf => TEXT,
        Kind::Image => "\u{E8B9}",
        Kind::Video => "\u{E714}",
        Kind::Audio => "\u{E8D6}",
        _ => crate::ui::G_FILE,
    }
}

impl Summary {
    pub(super) fn new<B: TextBackend>(g: &mut Gfx<B>, s: &Subject, doc: &Doc, width: f32, scale: f32, decimal: bool, short: bool) -> Option<Self> {
        let bytes = (S::DetailsColumnSize, size(s.entry?.size, decimal));
        let count = |n: usize| {
            let value = crate::ui::thousands(n as u64);
            if doc.truncated {
                format!("≥{value}")
            } else {
                value
            }
        };
        let encoding = (S::PreviewSummaryEncoding, doc.encoding.to_owned());
        if let Some(h) = &doc.html {
            let subtitle = ["HTML", &h.title, &h.lang].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
            let metrics = vec![encoding, (S::PreviewHtmlLinks, count(h.links)), (S::PreviewHtmlImages, count(h.images)), (S::PreviewHtmlScripts, count(h.scripts)), (S::PreviewHtmlTables, count(h.tables)), (S::PreviewHtmlForms, count(h.forms))];
            return Some(Self::structured(g, subtitle, metrics, width, scale));
        }
        if let Some(error) = doc.json_error {
            let subtitle = match error {
                preview::json::Error::TooLarge => S::PreviewJsonTooLarge.t().to_owned(),
                preview::json::Error::Invalid { line, column } => crate::tr!(S::PreviewJsonInvalid, line = line, column = column),
                preview::json::Error::Cancelled => return None,
            };
            return Some(Self::structured(g, subtitle, vec![bytes, encoding], width, scale));
        }
        let mut packed = None;
        let (icon, subtitle, metrics) = if let Some(a) = &doc.archive {
            let format = match a.format {
                Format::TarZst => "TAR · Zstandard",
                Format::TarGz => "TAR · GZip",
                other => other.label(),
            };
            packed = a.unpacked.filter(|&n| n > 0).map(|n| (a.packed as f64 / n as f64).min(1.0) as f32);
            let original = a.unpacked.map_or_else(|| DASH.to_owned(), |n| size(n, decimal));
            let saved = packed.map_or_else(|| DASH.to_owned(), |p| format!("{:.0}%", (1.0 - p) * 100.0));
            (ARCHIVE, crate::tr!(S::PreviewSummaryArchive, format = format), [(S::PreviewSummaryPacked, size(a.packed, decimal)), (S::PreviewSummaryOriginal, original), (S::PreviewSummarySavings, saved)])
        } else if s.ext.eq_ignore_ascii_case(b"csv") || s.ext.eq_ignore_ascii_case(b"tsv") {
            let table = doc.tables.first()?;
            let format = name::display(&s.ext).to_ascii_uppercase();
            (TABLE, crate::tr!(S::PreviewSummaryTable, format = format), [(S::PreviewSummaryRows, count(table.rows.len())), (S::PreviewSummaryColumns, table.align.len().to_string()), bytes])
        } else {
            let (icon, label) = match s.kind {
                Kind::Code(k) => {
                    let syntax = preview::syntax::SYNTAXES.get(k as usize)?;
                    let ext = name::display(&s.ext);
                    let format = if ext.is_empty() || matches!(ext.to_ascii_lowercase().as_str(), "rs" | "py" | "js" | "rb" | "go" | "java" | "sh" | "ps1" | "cs" | "php" | "sql" | "lua") { syntax.name.to_owned() } else { ext.to_ascii_uppercase() };
                    (CODE, crate::tr!(S::PreviewSummarySource, format = format))
                }
                Kind::Text if doc.mono => (TEXT, S::PreviewSummaryText.t().to_owned()),
                _ => return None,
            };
            let tail = usize::from(doc.paras.last().is_some_and(|p| p.runs.is_empty()));
            let encoding = if doc.encoding.is_empty() { DASH } else { doc.encoding };
            (icon, label, [bytes, (S::PreviewSummaryLines, count(doc.paras.len() - tail)), (S::PreviewSummaryEncoding, encoding.to_owned())])
        };
        Some(Self::arrange(g, Self { icon, subtitle, metrics: keyed(metrics), packed, stacked: false, multiline: 0, scale, short }, width))
    }

    fn structured<B: TextBackend>(g: &mut Gfx<B>, subtitle: String, metrics: Vec<(S, String)>, width: f32, scale: f32) -> Self {
        Self::arrange(g, Self { icon: CODE, subtitle, metrics: keyed(metrics), packed: None, stacked: false, multiline: 0, scale, short: false }, width)
    }

    pub(super) fn json<B: TextBackend>(g: &mut Gfx<B>, data: &preview::json::Data, bytes: u64, width: f32, scale: f32, decimal: bool) -> Self {
        let mut metrics = Vec::new();
        let kind = match data.raw(0).as_bytes()[0] {
            b'{' => Some((S::PreviewJsonObject, S::PreviewJsonKeys)),
            b'[' => Some((S::PreviewJsonArray, S::PreviewFieldItems)),
            _ => None,
        };
        let mut subtitle = String::from("JSON");
        if let Some((label, count)) = kind {
            subtitle = format!("JSON · {}", label.t());
            metrics.push((count, crate::ui::thousands(data.nodes[0].count as u64)));
        }
        metrics.extend([(S::PreviewJsonNodes, crate::ui::thousands(data.nodes.len() as u64)), (S::PreviewJsonDepth, data.depth.to_string()), (S::DetailsColumnSize, size(bytes, decimal)), (S::PreviewSummaryEncoding, data.encoding.to_owned())]);
        Self::structured(g, subtitle, metrics, width, scale)
    }

    fn visual<B: TextBackend>(g: &mut Gfx<B>, pane: &PreviewPane, scale: f32) -> Option<Self> {
        let s = pane.subject.as_ref()?;
        if pane.cover_origin.is_some() {
            return None;
        }
        let body = pane.r.body;
        let mut metrics = Vec::new();
        let mut named = Vec::new();
        let mut title = None;
        let value = |key: S| pane.media_rows.iter().find(|(k, _)| *k == key).map(|(_, v)| v.clone()).or_else(|| pane.facts.iter().flat_map(|group| &group.rows).take(64).find(|(k, v)| k == key.t() && !v.trim().is_empty()).map(|(_, v)| v.clone()));
        let push = |metrics: &mut Vec<_>, label, key| {
            if let Some(v) = value(key) {
                metrics.push((label, v));
            }
        };
        let (icon, kind) = match &pane.content {
            Content::Image => {
                let b = pane.image.as_ref()?;
                if let Some(v) = value(S::DetailsColumnDimensions) {
                    metrics.push((S::DetailsColumnDimensions, v));
                } else {
                    metrics.push((S::PreviewSummaryPreviewSize, format!("{} × {}", b.width, b.height)));
                }
                push(&mut metrics, S::PreviewSummaryDepth, S::PreviewSummaryDepth);
                push(&mut metrics, S::PreviewSummaryCamera, S::DetailsColumnCameraModel);
                push(&mut metrics, S::DetailsColumnDateTaken, S::DetailsColumnDateTaken);
                ("\u{E8B9}", S::PreviewSummaryImage)
            }
            Content::Basic(None) => {
                let (icon, kind, keys): (_, _, &[S]) = if pane.facts.iter().any(|g| g.title == S::FileinfoSectionBook.t()) {
                    ("\u{E8F1}", S::FileinfoSectionBook, &[S::FileinfoFieldTitle, S::FileinfoFieldAuthors, S::FileinfoFieldPages, S::FileinfoFieldPublished, S::FileinfoFieldLanguage, S::FileinfoFieldPublisher])
                } else if pane.facts.iter().any(|g| g.title == S::FileinfoSectionProgram.t()) {
                    (CODE, S::FileinfoSectionProgram, &[S::FileinfoFieldArchitecture, S::FileinfoFieldFileVersion, S::FileinfoFieldProduct, S::FileinfoFieldBinaryKind, S::FileinfoFieldLinking, S::FileinfoFieldCompany])
                } else {
                    return None;
                };
                for &key in keys {
                    push(&mut metrics, key, key);
                    if metrics.len() == 3 {
                        break;
                    }
                }
                if metrics.is_empty() {
                    return None;
                }
                (icon, kind)
            }
            Content::Pdf(pdf) => {
                metrics.push((S::FileinfoFieldPages, crate::ui::thousands(pdf.pages.len() as u64)));
                for (key, v) in [(S::DetailsColumnTitle, &pdf.title), (S::DetailsColumnAuthors, &pdf.author)] {
                    if v.is_empty() {
                        push(&mut metrics, key, key)
                    } else {
                        metrics.push((key, v.clone()))
                    }
                }
                (TEXT, S::PreviewSummaryDocument)
            }
            Content::Media { video } => {
                if pane.media.duration.is_finite() && pane.media.duration > 0.0 {
                    let mut duration = String::new();
                    clock(&mut duration, pane.media.duration);
                    metrics.push((S::PreviewSummaryDuration, duration));
                } else {
                    push(&mut metrics, S::PreviewSummaryDuration, S::DetailsColumnDuration);
                }
                if *video {
                    for key in [S::FileinfoFieldResolution, S::PreviewSummaryCodec, S::PreviewSummaryFrameRate] {
                        push(&mut metrics, key, key);
                    }
                    ("\u{E714}", S::UserMenuVideo)
                } else {
                    push(&mut metrics, S::PreviewSummaryArtist, S::DetailsColumnArtist);
                    for key in [S::DetailsColumnAlbum, S::DetailsColumnTitle, S::PreviewSummaryBitrate, S::PreviewSummarySampleRate] {
                        push(&mut metrics, key, key);
                    }
                    ("\u{E8D6}", S::UserMenuAudio)
                }
            }
            Content::Handler => {
                named = pane.facts.iter().flat_map(|group| &group.rows).filter(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty()).take(HANDLER_METRICS).map(|(k, v)| (Label::Text(k.clone()), v.clone())).collect();
                let ext = name::display(&s.ext).to_ascii_lowercase();
                match office_kind(&ext) {
                    Office::Spreadsheet => {
                        title = Some(crate::tr!(S::PreviewSummaryTable, format = ext.to_ascii_uppercase()));
                        (TABLE, S::PreviewSummaryDocument)
                    }
                    Office::Presentation => ("\u{E786}", S::PreviewSummaryPresentation),
                    Office::Document => (TEXT, S::PreviewSummaryDocument),
                }
            }
            _ => return None,
        };
        let ext = name::display(&s.ext).to_ascii_uppercase();
        let subtitle = if ext.is_empty() { kind.t().to_owned() } else { format!("{} · {ext}", kind.t()) };
        let subtitle = title.unwrap_or(subtitle);
        if body.h < 100.0 * scale && !matches!(pane.content, Content::Basic(_)) {
            return None;
        }
        let mut metrics = keyed(metrics);
        metrics.extend(named);
        let short = body.h < 210.0 * scale;
        if short {
            metrics.truncate(3);
        }
        let mut result = Self::arrange(g, Self { icon, subtitle, metrics, packed: None, stacked: false, multiline: 0, scale, short }, body.w);
        if result.height() > body.h - 94.0 * scale {
            result.short = true;
            result.stacked = false;
            result.multiline = 0;
            result.metrics.truncate(3);
        }
        Some(result)
    }

    fn arrange<B: TextBackend>(g: &mut Gfx<B>, mut summary: Self, width: f32) -> Self {
        let scale = summary.scale;
        let cell = (width / summary.cols() as f32).floor() - 6.0 * scale;
        summary.stacked = !summary.short && summary.metrics.iter().any(|(label, value)| g.measure(label.t(), ui(12.0, scale, false)).max(g.measure(value, ui(16.0, scale, true))) > cell);
        if summary.stacked {
            for (i, (label, value)) in summary.metrics.iter().enumerate() {
                if g.measure(label.t(), ui(12.0, scale, false)).ceil() + g.measure(value, ui(13.0, scale, true)).ceil() + 6.0 * scale > width {
                    summary.multiline |= 1 << i;
                }
            }
        }
        summary
    }

    pub(super) fn contains(&self, label: &str, value: &str) -> bool {
        self.metrics.iter().any(|(key, v)| key.t() == label && v == value)
    }

    fn cols(&self) -> usize {
        match self.metrics.len() {
            0 | 1 => 1,
            2 | 4 => 2,
            _ => 3,
        }
    }

    fn px(&self, n: f32) -> f32 {
        (n * self.scale).round()
    }

    pub(super) fn height(&self) -> f32 {
        if self.short {
            return self.px(40.0);
        }
        self.px(if self.metrics.is_empty() {
            68.0
        } else if self.stacked {
            78.0 + 26.0 * self.metrics.len() as f32 + 16.0 * self.multiline.count_ones() as f32
        } else {
            119.0 + 50.0 * ((self.metrics.len() - 1) / self.cols()) as f32
        }) + if self.packed.is_some() { self.px(12.0) } else { 0.0 }
    }

    fn metric(&self, body: Rect, i: usize) -> Rect {
        let top = if self.short { body.y } else { body.y + self.px(49.0) };
        if self.stacked {
            let bit = 1u8 << i;
            let prior = (self.multiline & (bit - 1)).count_ones();
            let y = top + self.px(26.0 * i as f32 + 16.0 * prior as f32);
            let h = self.px(if self.multiline & bit == 0 { 26.0 } else { 42.0 });
            Rect::new(body.x, y, body.w, h)
        } else {
            let w = (body.w / self.cols() as f32).floor();
            Rect::new(body.x + (i % self.cols()) as f32 * w, top + (i / self.cols()) as f32 * self.px(50.0), w, self.px(if self.short { 31.0 } else { 42.0 }))
        }
    }

    pub(super) fn record<B: TextBackend>(&self, fields: &mut facts::Fields, viewport: Rect, body: Rect, g: &mut Gfx<B>, t: &Theme) {
        for (i, (label, value)) in self.metrics.iter().enumerate() {
            let r = self.metric(body, i);
            let Some(k) = fields.record(viewport, r, label.t(), value) else { continue };
            if r.bottom() < viewport.y || r.y > viewport.bottom() {
                continue;
            }
            let font = ui(if self.short || self.stacked { 13.0 } else { 16.0 }, self.scale, true);
            let x = if self.stacked && self.multiline & (1 << i) == 0 { r.right() - g.measure(value, font).ceil() } else { r.x };
            if let Some(selected) = fields.metric_selection(g, k, x, font) {
                g.dl.round_rect(selected, t.selection, self.px(3.0));
            }
        }
    }

    pub(super) fn draw<B: TextBackend>(&self, g: &mut Gfx<B>, t: &Theme, body: Rect, title: &str, icon: FontStyle) {
        let sc = self.scale;
        let small = ui(12.0, sc, false);
        let x = body.x + self.px(40.0);
        let w = (body.right() - x).max(0.0);
        if !self.short {
            centered(g, Rect::new(body.x, body.y, self.px(32.0), self.px(38.0)), self.icon, icon, t.accent);
            g.text(x, body.y + self.px(15.0), title, ui(15.0, sc, true), t.text, w);
            g.text(x, body.y + self.px(34.0), &self.subtitle, small, t.text_dim, w);
        }
        for (i, (label, value)) in self.metrics.iter().enumerate() {
            let r = self.metric(body, i);
            let ink = if i == 2 && self.packed.is_some_and(|p| p < 1.0) {
                let green = tone_color(t, theme::is_dark(t.bg), Tone::Added);
                if theme::contrast(green, t.bg) >= 4.5 {
                    green
                } else {
                    t.accent
                }
            } else {
                t.text
            };
            if self.short || self.multiline & (1 << i) != 0 {
                let w = (r.w - self.px(4.0)).max(0.0);
                g.text(r.x, r.y + self.px(10.0), label.t(), ui(11.0, sc, false), t.text_dim, w);
                g.text(r.x, r.y + self.px(28.0), value, ui(13.0, sc, true), ink, w);
            } else if self.stacked {
                let font = ui(13.0, sc, true);
                let width = g.measure(value, font).ceil().min(r.w);
                let y = r.y + self.px(17.0);
                g.text(r.x, y, label.t(), small, t.text_dim, (r.w - width - self.px(4.0)).max(0.0));
                g.text(r.right() - width, y, value, font, ink, width);
            } else {
                g.text(r.x, r.y + self.px(13.0), label.t(), small, t.text_dim, r.w);
                g.text(r.x, r.y + self.px(38.0), value, ui(16.0, sc, true), ink, r.w);
            }
        }
        let bottom = body.y + self.height();
        if let Some(ratio) = self.packed.filter(|_| !self.short) {
            let bar = Rect::new(body.x, bottom - self.px(37.0), body.w, self.px(5.0));
            g.dl.round_rect(bar, t.input_border, bar.h / 2.0);
            if ratio > 0.0 {
                g.dl.round_rect(Rect { w: (bar.w * ratio).round().max(1.0), ..bar }, t.accent, bar.h / 2.0);
            }
        }
        g.dl.rect(Rect::new(body.x, bottom - self.px(if self.short { 9.0 } else { 13.0 }), body.w, 1.0), t.separator);
    }
}

#[derive(Clone, Copy)]
pub(super) struct Columns {
    pub name: f32,
    pub gutter: f32,
    pub head: f32,
    mode: f32,
    scale: f32,
}

const HEADINGS: [S; 3] = [S::DetailsColumnName, S::DetailsColumnSize, S::PreviewSummaryMode];

impl Columns {
    pub(super) fn new(width: f32, scale: f32) -> Self {
        let mode = (width * 0.21).round().min((78.0 * scale).round());
        let size = (width * 0.28).round().min((110.0 * scale).round());
        let name = (width - mode - size).max(0.0);
        Self { name, mode, gutter: (20.0 * scale).round().min((name * 0.18).round()), head: (27.0 * scale).round(), scale }
    }

    fn cells(&self, r: Rect) -> [Rect; 3] {
        let x = r.x + self.name;
        let mode = r.right() - self.mode;
        [Rect { w: self.name, ..r }, Rect::new(x, r.y, mode - x, r.h), Rect::new(mode, r.y, self.mode, r.h)]
    }

    fn values(row: &preview::ArchiveRow, decimal: bool) -> [String; 2] {
        [row.size.map_or_else(|| DASH.to_owned(), |n| size(n, decimal)), row.mode.map_or_else(|| DASH.to_owned(), |m| format!("{m:04o}"))]
    }

    pub(super) fn header<B: TextBackend>(&self, g: &mut Gfx<B>, t: &Theme, body: Rect, y: f32) {
        let r = Rect { y, h: self.head, ..body };
        for (cell, label) in self.cells(r).into_iter().zip(HEADINGS) {
            g.text(cell.x, y + (self.head * 0.65).round(), label.t(), ui(11.5, self.scale, false), t.text_dim, cell.w);
        }
        g.dl.rect(Rect::new(r.x, r.bottom() - 1.0, r.w, 1.0), t.separator);
    }

    pub(super) fn row<B: TextBackend>(&self, g: &mut Gfx<B>, t: &Theme, r: Rect, row: &preview::ArchiveRow, icons: FontStyle, decimal: bool) {
        let icon = Rect { w: (self.gutter * 0.8).round(), ..r };
        if row.dir {
            let w = icon.w.min((12.0 * self.scale).round());
            let h = (w * 0.7).round();
            let x = (icon.x + (icon.w - w) / 2.0).round();
            let y = (icon.y + (icon.h - h) / 2.0).round();
            let lip = (2.0 * self.scale).round();
            g.dl.round_rect(Rect::new(x, y - lip, (w * 0.48).round(), lip + 1.0), t.accent, 1.0);
            g.dl.outline(Rect::new(x, y, w, h), t.accent, self.scale, self.scale.max(1.0));
        } else {
            centered(g, icon, member_icon(row), icons, t.text_dim);
        }
        let font = ui(12.0, self.scale, false);
        let m = g.metrics(font);
        let base = (r.y + (r.h + m.ascent - m.descent) / 2.0).round();
        for (cell, value) in self.cells(r).into_iter().skip(1).zip(Self::values(row, decimal)) {
            g.text(cell.x, base, &value, font, t.text_dim, cell.w);
        }
    }
}

impl PreviewPane {
    pub(super) fn canvas(&self) -> Rect {
        let b = self.r.body;
        let h = self.visual.as_ref().map_or(0.0, Summary::height).min(b.h);
        Rect { y: b.y + h, h: b.h - h, ..b }
    }

    pub(super) fn draw_visual_summary<B: TextBackend>(&mut self, g: &mut Gfx<B>, t: &Theme, scale: f32, icon: FontStyle) -> f32 {
        let b = self.r.body;
        let key = hash::hash(&(self.gen, std::mem::discriminant(&self.content), self.cover_origin.is_some(), b.w.to_bits(), b.h.to_bits(), scale.to_bits(), crate::i18n::lang(), self.media.duration as u64));
        if self.visual_key != key {
            self.visual = Summary::visual(g, self, scale);
            self.visual_key = key;
        }
        let (Some(s), Some(subject)) = (&self.visual, &self.subject) else { return 0.0 };
        let y = if matches!(self.content, Content::Basic(_)) { b.y - self.scroll } else { b.y };
        let body = Rect { y, ..b };
        s.record(&mut self.fields, b, body, g, t);
        s.draw(g, t, body, &subject.title, icon);
        s.height()
    }
}

impl App {
    pub(in crate::ui) fn preview_subtitle(&self) -> Option<String> {
        Some(self.preview.doc.as_ref()?.summary.as_ref()?.subtitle.clone())
    }

    pub(in crate::ui) fn archive_path_tip(&self, index: u32) -> Option<String> {
        let Content::Doc(doc) = &self.preview.content else { return None };
        let row = doc.archive.as_ref()?.rows.get(index as usize)?;
        Some(row.name.clone())
    }

    pub(in crate::ui) fn summary_accessibility(&self, t: &mut Tree, parent: usize) {
        let p = &self.preview;
        let Some(s) = &p.subject else { return };
        let Some(summary) = p.visual.as_ref().or_else(|| p.doc.as_ref()?.summary.as_ref()) else { return };
        let b = p.r.body;
        let body = Rect { y: if matches!(p.content, Content::Basic(_) | Content::Doc(_) | Content::Json(_)) { b.y - p.scroll } else { b.y }, ..b };
        let id = |key: usize| hash::hash(&("preview summary", p.gen, key));
        let title = t.add(parent, id(0), Role::Text, &s.title, if summary.short { p.r.title } else { Rect { h: self.s(41.0), ..body } });
        t.nodes[title].help.clone_from(&summary.subtitle);

        let (Content::Doc(doc), Some(lay)) = (&p.content, &p.doc) else { return };
        let Some(archive) = doc.archive.as_deref() else { return };
        let cols = Columns::new(b.w, self.scale);
        let y = body.y + summary.height();
        let grid = t.add(parent, id(4), Role::DataGrid, &summary.subtitle, Rect { y: y.max(b.y), h: (b.bottom() - y.max(b.y)).max(0.0), ..b });
        let head = Rect { y, h: cols.head, ..body };
        let header = t.add(grid, id(5), Role::Header, S::A11yRegionColumns.t(), head);
        for (i, (cell, label)) in cols.cells(head).into_iter().zip(HEADINGS).enumerate() {
            t.add(header, id(i + 6), Role::HeaderItem, label.t(), cell);
        }
        let mut last = None;
        for l in lay.visible(b.h, p.scroll) {
            if last == Some(l.para) {
                continue;
            }
            last = Some(l.para);
            let Some(row) = archive.rows.get(l.para as usize) else { continue };
            let rect = Rect { y: body.y + l.y, h: l.h, ..b };
            let key = 10 + l.para as usize * 4;
            let k = t.add(grid, id(key), Role::DataItem, &row.name, rect);
            let [size, mode] = Columns::values(row, self.style.decimal);
            t.nodes[k].value = format!("{} {size}, {} {mode}", HEADINGS[1].t(), HEADINGS[2].t());
            for (i, (cell, value)) in cols.cells(rect).into_iter().zip([&row.name, &size, &mode]).enumerate() {
                let item = t.add(k, id(key + 1 + i), Role::Text, value, cell);
                t.nodes[item].help = HEADINGS[i].t().into();
            }
        }
    }
}

impl DocLayout {
    pub(super) fn visible(&self, height: f32, scroll: f32) -> &[VLine] {
        let first = self.lines.partition_point(|l| l.y + l.h < scroll);
        let last = self.lines.partition_point(|l| l.y <= scroll + height).max(first);
        &self.lines[first..last]
    }
}
