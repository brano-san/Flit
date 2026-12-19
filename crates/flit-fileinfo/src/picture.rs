use flit_core::ui::Bitmap;
use std::io::Cursor;

pub const MAX_PIXELS: u64 = 64_000_000;

pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0xFF, 0xD8, 0xFF, ..] => Some("jpeg"),
        [0x89, b'P', b'N', b'G', ..] => Some("png"),
        [b'G', b'I', b'F', b'8', ..] => Some("gif"),
        [b'P', b'6', ..] => Some("ppm"),
        _ => None,
    }
}

pub fn dimensions(bytes: &[u8]) -> Option<(u32, u32, u8)> {
    let (w, h, bits) = match sniff(bytes)? {
        "jpeg" => {
            use jpeg_decoder::{Decoder, PixelFormat};
            let mut decoder = Decoder::new(Cursor::new(bytes));
            decoder.read_info().ok()?;
            let info = decoder.info()?;
            let bits = match info.pixel_format {
                PixelFormat::L8 => 8,
                PixelFormat::L16 => 16,
                PixelFormat::RGB24 => 24,
                PixelFormat::CMYK32 => 32,
            };
            (u32::from(info.width), u32::from(info.height), bits)
        }
        "png" if bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") => {
            let w = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
            let h = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
            let channels = match *bytes.get(25)? {
                0 | 3 => 1,
                2 => 3,
                4 => 2,
                6 => 4,
                _ => return None,
            };
            let bits = bytes[24];
            if !matches!(bits, 1 | 2 | 4 | 8 | 16) {
                return None;
            }
            (w, h, channels * bits)
        }
        _ => return None,
    };
    (w > 0 && h > 0).then_some((w, h, bits))
}

pub fn decode(bytes: &[u8], px: u32) -> Option<Bitmap> {
    let image = match sniff(bytes)? {
        "jpeg" => jpeg(bytes, px),
        "png" => png(bytes),
        "gif" => gif(bytes),
        _ => ppm(bytes),
    }?;
    Some(fit(image, px))
}

fn jpeg(bytes: &[u8], px: u32) -> Option<Bitmap> {
    use jpeg_decoder::{Decoder, PixelFormat};
    let mut decoder = Decoder::new(Cursor::new(bytes));
    decoder.set_max_decoding_buffer_size((MAX_PIXELS * 4) as usize);
    decoder.read_info().ok()?;
    let info = decoder.info()?;
    if u64::from(info.width) * u64::from(info.height) > MAX_PIXELS {
        return None;
    }
    let side = u32::from(info.width.max(info.height)).max(1);
    let k = (px.max(1) as f64 / side as f64).min(1.0);
    let (w, h) = decoder.scale(((f64::from(info.width) * k).ceil() as u16).max(1), ((f64::from(info.height) * k).ceil() as u16).max(1)).ok()?;
    let pixels = decoder.decode().ok()?;
    let (w, h) = (u32::from(w), u32::from(h));
    let count = (w * h) as usize;
    let rgba: Vec<u8> = match info.pixel_format {
        PixelFormat::RGB24 if pixels.len() == count * 3 => pixels.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        PixelFormat::L8 if pixels.len() == count => pixels.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        PixelFormat::L16 if pixels.len() == count * 2 => pixels.as_chunks::<2>().0.iter().flat_map(|p| [p[0], p[0], p[0], 255]).collect(),
        PixelFormat::CMYK32 if pixels.len() == count * 4 => pixels
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| {
                let k = u32::from(p[3]);
                let c = |v: u8| (u32::from(v) * k / 255) as u8;
                [c(p[0]), c(p[1]), c(p[2]), 255]
            })
            .collect(),
        _ => return None,
    };
    Some(Bitmap { width: w, height: h, rgba })
}

fn png(bytes: &[u8]) -> Option<Bitmap> {
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(bytes), png::Limits { bytes: (MAX_PIXELS * 4) as usize });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut buf).ok()?;
    let buf = &buf[..frame.buffer_size()];
    let rgba: Vec<u8> = match frame.color_type {
        png::ColorType::Rgba => buf.as_chunks::<4>().0.iter().flat_map(|p| premultiply([p[0], p[1], p[2], p[3]])).collect(),
        png::ColorType::Rgb => buf.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => buf.as_chunks::<2>().0.iter().flat_map(|p| premultiply([p[0], p[0], p[0], p[1]])).collect(),
        png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return None,
    };
    Some(Bitmap { width: frame.width, height: frame.height, rgba }).filter(|b| b.rgba.len() == (b.width * b.height * 4) as usize)
}

fn gif(bytes: &[u8]) -> Option<Bitmap> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    options.set_memory_limit(gif::MemoryLimit::Bytes(std::num::NonZeroU64::new(MAX_PIXELS * 4).unwrap_or(std::num::NonZeroU64::MIN)));
    let mut decoder = options.read_info(Cursor::new(bytes)).ok()?;
    let (w, h) = (u32::from(decoder.width()), u32::from(decoder.height()));
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return None;
    }
    let frame = decoder.read_next_frame().ok()??;
    let mut rgba = vec![255u8; (w * h * 4) as usize];
    let (fx, fy, fw, fh) = (u32::from(frame.left), u32::from(frame.top), u32::from(frame.width), u32::from(frame.height));
    for y in 0..fh.min(h.saturating_sub(fy)) {
        for x in 0..fw.min(w.saturating_sub(fx)) {
            let s = ((y * fw + x) * 4) as usize;
            let d = (((fy + y) * w + fx + x) * 4) as usize;
            if let (Some(src), Some(dst)) = (frame.buffer.get(s..s + 4), rgba.get_mut(d..d + 4)) {
                if src[3] != 0 {
                    dst.copy_from_slice(src);
                }
            }
        }
    }
    Some(Bitmap { width: w, height: h, rgba })
}

fn ppm(bytes: &[u8]) -> Option<Bitmap> {
    let mut fields = Vec::new();
    let mut at = 2;
    while fields.len() < 3 {
        while bytes.get(at)?.is_ascii_whitespace() || *bytes.get(at)? == b'#' {
            if bytes[at] == b'#' {
                while *bytes.get(at)? != b'\n' {
                    at += 1;
                }
            }
            at += 1;
        }
        let start = at;
        while bytes.get(at)?.is_ascii_digit() {
            at += 1;
        }
        fields.push(std::str::from_utf8(&bytes[start..at]).ok()?.parse::<u32>().ok()?);
    }
    let (w, h, max) = (fields[0], fields[1], fields[2]);
    if w == 0 || h == 0 || max != 255 || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return None;
    }
    let data = bytes.get(at + 1..at + 1 + (w * h * 3) as usize)?;
    Some(Bitmap { width: w, height: h, rgba: data.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect() })
}

pub fn premultiply([r, g, b, a]: [u8; 4]) -> [u8; 4] {
    let m = |v: u8| ((u16::from(v) * u16::from(a) + 127) / 255) as u8;
    [m(r), m(g), m(b), a]
}

pub fn fit(image: Bitmap, px: u32) -> Bitmap {
    let side = image.width.max(image.height);
    if side <= px || px == 0 {
        return image;
    }
    let (dw, dh) = (((image.width as u64 * px as u64 / side as u64) as u32).max(1), ((image.height as u64 * px as u64 / side as u64) as u32).max(1));
    let mut rgba = Vec::with_capacity((dw * dh * 4) as usize);
    for y in 0..dh {
        let (y0, y1) = (y * image.height / dh, ((y + 1) * image.height / dh).max(y * image.height / dh + 1));
        for x in 0..dw {
            let (x0, x1) = (x * image.width / dw, ((x + 1) * image.width / dw).max(x * image.width / dw + 1));
            let mut sum = [0u64; 4];
            for sy in y0..y1.min(image.height) {
                for sx in x0..x1.min(image.width) {
                    let i = ((sy * image.width + sx) * 4) as usize;
                    for (c, s) in sum.iter_mut().enumerate() {
                        *s += u64::from(image.rgba[i + c]);
                    }
                }
            }
            let n = (u64::from(y1.min(image.height) - y0) * u64::from(x1.min(image.width) - x0)).max(1);
            rgba.extend(sum.iter().map(|s| (s / n) as u8));
        }
    }
    Bitmap { width: dw, height: dh, rgba }
}
