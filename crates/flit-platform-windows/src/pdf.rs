use flit_core::preview::{pdf, PreviewRequest};
use flit_core::ui::Bitmap;
use flit_core::path::PathKind;
use windows::core::PCWSTR;
use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Storage::Streams::{DataReader, IRandomAccessStream, InMemoryRandomAccessStream};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::WinRT::CreateRandomAccessStreamOnFile;
use windows::Win32::UI::Shell::SHCreateMemStream;

const INITIAL_PAGES: u32 = 128;
const MAX_PAGES: u32 = 100_000;
const MAX_IMAGE: u32 = 16 << 20;
const POINTS_PER_DIP: f32 = 72.0 / 96.0;

fn open(req: &PreviewRequest) -> Option<PdfDocument> {
    let path = flit_core::location::wsl_drive_path(req.path.as_bytes()).unwrap_or_else(|| req.path.clone());
    if !req.cancel.is_current(req.gen) || !matches!(path.kind(), PathKind::Drive | PathKind::Unc | PathKind::Verbatim) {
        return None;
    }
    let name = path.to_wide(true);
    let stream: IRandomAccessStream = unsafe { CreateRandomAccessStreamOnFile(PCWSTR(name.as_ptr()), 0) }.ok()?;
    let doc = PdfDocument::LoadFromStreamAsync(&stream).ok()?.join().ok()?;
    req.cancel.is_current(req.gen).then_some(doc)
}

fn size(page: &windows::Data::Pdf::PdfPage) -> Option<pdf::Size> {
    let s = page.Size().ok()?;
    (s.Width > 0.0 && s.Height > 0.0 && s.Width.is_finite() && s.Height.is_finite()).then_some(pdf::Size { width: s.Width * POINTS_PER_DIP, height: s.Height * POINTS_PER_DIP })
}

pub(crate) fn document(req: &PreviewRequest) -> Option<Vec<Option<pdf::Size>>> {
    let doc = open(req)?;
    let count = doc.PageCount().ok()?;
    if !(1..=MAX_PAGES).contains(&count) {
        return None;
    }
    let mut sizes = vec![None; count as usize];
    for (i, slot) in sizes.iter_mut().enumerate().take(INITIAL_PAGES as usize) {
        *slot = doc.GetPage(i as u32).ok().as_ref().and_then(size);
    }
    Some(sizes)
}

pub(crate) fn page(req: &PreviewRequest, page: u32, tile: Option<pdf::Tile>) -> Option<Bitmap> {
    let doc = open(req)?;
    let page = doc.GetPage(page.checked_sub(1)?).ok()?;
    let s = size(&page)?;
    let options = PdfPageRenderOptions::new().ok()?;
    let (w, h) = if let Some(tile) = tile {
        let (w, h) = tile.dimensions()?;
        let (dx, dy) = (s.width / POINTS_PER_DIP / tile.width as f32, s.height / POINTS_PER_DIP / tile.height as f32);
        options.SetSourceRect(windows::Foundation::Rect { X: tile.x as f32 * dx, Y: tile.y as f32 * dy, Width: w as f32 * dx, Height: h as f32 * dy }).ok()?;
        (w, h)
    } else {
        let k = req.px.clamp(1, pdf::PAGE_PX) as f32 / s.width.max(s.height);
        (((s.width * k).round() as u32).max(1), ((s.height * k).round() as u32).max(1))
    };
    options.SetDestinationWidth(w).ok()?;
    options.SetDestinationHeight(h).ok()?;
    let stream = InMemoryRandomAccessStream::new().ok()?;
    page.RenderWithOptionsToStreamAsync(&stream, &options).ok()?.join().ok()?;
    if !req.cancel.is_current(req.gen) {
        return None;
    }
    let n = u32::try_from(stream.Size().ok()?).ok().filter(|&n| n > 0 && n <= MAX_IMAGE)?;
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0).ok()?).ok()?;
    if reader.LoadAsync(n).ok()?.join().ok()? != n {
        return None;
    }
    let mut bytes = vec![0u8; n as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    decode(&bytes).filter(|b| (b.width, b.height) == (w, h))
}

fn decode(bytes: &[u8]) -> Option<Bitmap> {
    unsafe {
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = SHCreateMemStream(Some(bytes))?;
        let decoder = factory.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let conv = factory.CreateFormatConverter().ok()?;
        conv.Initialize(&frame, &GUID_WICPixelFormat32bppPRGBA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
        let (mut width, mut height) = (0u32, 0u32);
        conv.GetSize(&mut width, &mut height).ok()?;
        let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
        conv.CopyPixels(std::ptr::null(), width * 4, &mut rgba).ok()?;
        Some(Bitmap { width, height, rgba })
    }
}

#[cfg(test)]
#[path = "../test/pdf.rs"]
mod tests;
