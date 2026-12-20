use super::*;

#[test]
fn inspector_raster_minification_averages_fine_lines_and_preserves_native_pixels() {
    let dev = D3dDevice::new(true).unwrap();
    assert!(dev.gpu.max_texture_size >= flit_core::preview::RASTER_PX);
    let mut r = D3dRenderer::offscreen(&dev, (16, 16), 32).unwrap();
    let rgba = (0..128 * 128).flat_map(|i| if i % 8 == 0 { [255, 255, 255, 255] } else { [0, 0, 0, 255] }).collect();
    r.upload_preview(Some(&Bitmap { width: 128, height: 128, rgba }), true);
    let path = crate::test_temp().join(format!("flit-d3d-preview-{}.png", std::process::id()));
    let mut sample = |size| {
        let mut dl = DrawList::default();
        dl.reset(flit_core::render::Color::rgb(0xFFFFFF));
        dl.preview(flit_core::render::Rect::new(0.0, 0.0, size, size));
        r.render_capture(&dl, &path).unwrap();
        let data = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        stored(&chunks(&data)[1].1)
    };
    assert!(sample(16.0).as_chunks::<49>().0.iter().all(|row| row[1..].iter().all(|v| v.abs_diff(32) <= 1)));
    assert_eq!(&sample(128.0)[1..7], &[255, 255, 255, 0, 0, 0]);
}

fn chunks(png: &[u8]) -> Vec<(String, Vec<u8>)> {
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let mut out = Vec::new();
    let mut at = 8;
    while at < png.len() {
        let len = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
        let body = &png[at + 4..at + 8 + len];
        assert_eq!(u32::from_be_bytes(png[at + 8 + len..at + 12 + len].try_into().unwrap()), crc32fast::hash(body));
        out.push((String::from_utf8_lossy(&body[..4]).into_owned(), body[4..].to_vec()));
        at += 12 + len;
    }
    out
}

fn stored(z: &[u8]) -> Vec<u8> {
    let mut raw = Vec::new();
    let mut at = 2;
    loop {
        let last = z[at] & 1 == 1;
        let n = u16::from_le_bytes([z[at + 1], z[at + 2]]) as usize;
        assert_eq!(u16::from_le_bytes([z[at + 3], z[at + 4]]), !(n as u16));
        raw.extend_from_slice(&z[at + 5..at + 5 + n]);
        at += 5 + n;
        if last {
            assert_eq!(at + 4, z.len());
            return raw;
        }
    }
}

#[test]
fn png_round_trips_its_rows_and_a_zero_size_window_gives_one_black_pixel() {
    let raw = [0, 1, 2, 3, 0, 4, 5, 6];
    let c = chunks(&png(1, 2, &raw));
    assert_eq!(c.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), ["IHDR", "IDAT", "IEND"]);
    assert_eq!(&c[0].1[..8], &[0, 0, 0, 1, 0, 0, 0, 2]);
    assert_eq!(stored(&c[1].1), raw);
    for (w, h) in [(0, 0), (0, 5), (5, 0)] {
        let c = chunks(&png(w, h, &[]));
        assert_eq!(&c[0].1[..8], &[0, 0, 0, 1, 0, 0, 0, 1]);
        assert_eq!(stored(&c[1].1), [0, 0, 0, 0]);
    }
}

#[test]
fn failed_growth_keeps_the_old_buffer_and_rejects_oversized_writes() {
    let dev = D3dDevice::new(true).unwrap();
    let mut renderer = D3dRenderer::offscreen(&dev, (16, 16), 32).unwrap();
    let old = renderer.capacity;
    let original = renderer.instances.clone();
    assert!(renderer.reserve_instances(usize::MAX).is_err());
    assert!(renderer.reserve_instances(u32::MAX as usize / size_of::<Instance>() + 1).is_err());
    assert_eq!(renderer.capacity, old);
    assert_eq!(renderer.instances, original);
    assert!(renderer.write(&renderer.globals, &[0u8; size_of::<Globals>() + 1]).is_err());
    renderer.reserve_instances(old + 1).unwrap();
    assert_eq!(renderer.capacity, old * 2);
}

#[test]
fn uploads_require_pixels_and_an_in_bounds_box() {
    let slot = Slot { x: 6, y: 5, w: 2, h: 3 };
    let pitch = |s, n| upload_pitch(s, (8, 8), n);
    assert_eq!(pitch(slot, 24), Some(8));
    assert_eq!(pitch(slot, 23), None);
    for s in [Slot { w: 0, ..slot }, Slot { x: u32::MAX, ..slot }, Slot { h: 4, ..slot }] {
        assert_eq!(pitch(s, 24), None);
    }
}
