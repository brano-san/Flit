use flit_core::ui::Bitmap;
use std::ffi::{c_int, c_void};
use std::sync::OnceLock;

#[repr(C)]
struct Viewport {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

crate::symbols::library_api! {
    struct Rsvg from ["librsvg-2.so.2"] {
        new_from_data = c"rsvg_handle_new_from_data": fn(*const u8, usize, *mut *mut c_void) -> *mut c_void;
        render_document = c"rsvg_handle_render_document": fn(*mut c_void, *mut c_void, *const Viewport, *mut *mut c_void) -> c_int;
        unref = c"g_object_unref": fn(*mut c_void);
        surface_create = c"cairo_image_surface_create": fn(c_int, c_int, c_int) -> *mut c_void;
        surface_flush = c"cairo_surface_flush": fn(*mut c_void);
        surface_data = c"cairo_image_surface_get_data": fn(*mut c_void) -> *mut u8;
        surface_stride = c"cairo_image_surface_get_stride": fn(*mut c_void) -> c_int;
        surface_destroy = c"cairo_surface_destroy": fn(*mut c_void);
        cairo_create = c"cairo_create": fn(*mut c_void) -> *mut c_void;
        cairo_destroy = c"cairo_destroy": fn(*mut c_void);
    }
}

pub fn available() -> bool {
    api().is_some()
}

fn api() -> Option<&'static Rsvg> {
    static API: OnceLock<Option<Rsvg>> = OnceLock::new();
    API.get_or_init(Rsvg::load).as_ref()
}

pub fn render(data: &[u8], size: u32) -> Option<Bitmap> {
    let r = api()?;
    let side = size.clamp(1, 4096) as c_int;
    unsafe {
        let handle = (r.new_from_data)(data.as_ptr(), data.len(), std::ptr::null_mut());
        if handle.is_null() {
            return None;
        }
        let surface = (r.surface_create)(0, side, side);
        let cr = (r.cairo_create)(surface);
        let viewport = Viewport { x: 0.0, y: 0.0, width: side as f64, height: side as f64 };
        let ok = (r.render_document)(handle, cr, &viewport, std::ptr::null_mut()) != 0;
        (r.cairo_destroy)(cr);
        (r.unref)(handle);
        (r.surface_flush)(surface);
        let (data, stride) = ((r.surface_data)(surface), (r.surface_stride)(surface) as usize);
        let out = (ok && !data.is_null()).then(|| {
            let mut rgba = Vec::with_capacity(side as usize * side as usize * 4);
            for y in 0..side as usize {
                let row = std::slice::from_raw_parts(data.add(y * stride), side as usize * 4);
                rgba.extend(row.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0], p[3]]));
            }
            Bitmap { width: side as u32, height: side as u32, rgba }
        });
        (r.surface_destroy)(surface);
        out
    }
}
