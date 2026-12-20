use flit_core::atlas::Slot;
use flit_core::render::{DrawList, Instance};
use flit_core::thumbs::atlas_size;
use flit_core::ui::Bitmap;
use flit_platform::{PlatformError, RenderError};
use glow::HasContext;
use glutin::api::egl::config::Config;
use glutin::api::egl::context::{NotCurrentContext, PossiblyCurrentContext};
use glutin::api::egl::device::Device;
use glutin::api::egl::display::Display;
use glutin::api::egl::surface::Surface;
use glutin::config::{Api, ColorBufferType, ConfigSurfaceTypes, ConfigTemplateBuilder, GlConfig};
use glutin::context::{ContextApi, ContextAttributesBuilder, Robustness, Version};
use glutin::error::ErrorKind;
use glutin::prelude::*;
use glutin::surface::{SurfaceAttributesBuilder, SwapInterval, WindowSurface};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use std::fs::File;
use std::io::BufWriter;
use std::num::NonZeroU32;
use std::path::Path;
use std::rc::Rc;

mod shader {
    include!(concat!(env!("OUT_DIR"), "/ui_glsl.rs"));
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::NoUninit)]
struct Globals {
    viewport: [f32; 2],
    text_contrast: f32,
    pad: f32,
}

struct ResetStatus(unsafe extern "system" fn() -> u32);

impl ResetStatus {
    fn load(display: &Display) -> Option<Self> {
        [c"glGetGraphicsResetStatusKHR", c"glGetGraphicsResetStatusEXT", c"glGetGraphicsResetStatus"]
            .into_iter()
            .map(|name| display.get_proc_address(name))
            .find(|ptr| !ptr.is_null())
            .map(|ptr| Self(unsafe { std::mem::transmute::<*const std::ffi::c_void, unsafe extern "system" fn() -> u32>(ptr) }))
    }

    fn lost(&self, context: &PossiblyCurrentContext) -> bool {
        context.is_current() && unsafe { (self.0)() } != glow::NO_ERROR
    }
}

struct GlResources {
    gl: glow::Context,
    max_texture_size: u32,
    display: Display,
    config: Config,
    program: glow::Program,
    lcd_program: Option<glow::Program>,
    empty: glow::Texture,
    reset_status: Option<ResetStatus>,
}

pub struct PreparedGlDevice {
    context: NotCurrentContext,
    resources: GlResources,
    software: bool,
}

struct Shared {
    context: PossiblyCurrentContext,
    resources: GlResources,
}

pub struct GlDevice {
    shared: Rc<Shared>,
    pub software: bool,
}

fn err(e: impl std::fmt::Display) -> PlatformError {
    PlatformError::new(-1, e.to_string())
}

fn classify(e: glutin::error::Error) -> RenderError {
    if e.error_kind() == ErrorKind::ContextLost {
        RenderError::DeviceLost
    } else {
        RenderError::Other(err(e))
    }
}

fn size(v: u32) -> NonZeroU32 {
    NonZeroU32::new(v).unwrap_or(NonZeroU32::MIN)
}

pub(crate) const LCD_EXTENSION: &str = "GL_EXT_blend_func_extended";

unsafe fn program(gl: &glow::Context, fragment: &str) -> Result<glow::Program, String> {
    let program = gl.create_program()?;
    let mut shaders = Vec::new();
    for (kind, src) in [(glow::VERTEX_SHADER, shader::VERTEX), (glow::FRAGMENT_SHADER, fragment)] {
        let s = gl.create_shader(kind)?;
        gl.shader_source(s, src);
        gl.compile_shader(s);
        if !gl.get_shader_compile_status(s) {
            return Err(gl.get_shader_info_log(s));
        }
        gl.attach_shader(program, s);
        shaders.push(s);
    }
    gl.link_program(program);
    for s in shaders {
        gl.detach_shader(program, s);
        gl.delete_shader(s);
    }
    if !gl.get_program_link_status(program) {
        return Err(gl.get_program_info_log(program));
    }
    gl.use_program(Some(program));
    for name in shader::UNIFORM_BLOCKS {
        let index = gl.get_uniform_block_index(program, name).ok_or_else(|| format!("uniform block {name}"))?;
        gl.uniform_block_binding(program, index, 0);
    }
    for &(name, unit) in shader::SAMPLERS {
        gl.uniform_1_i32(gl.get_uniform_location(program, name).as_ref(), unit as i32);
    }
    Ok(program)
}

unsafe fn replace_image(gl: &glow::Context, slot: &mut Option<glow::Texture>, image: Option<&Bitmap>, mipmaps: bool) {
    if let Some(old) = slot.take() {
        gl.delete_texture(old);
    }
    *slot = image.filter(|b| b.width > 0 && b.height > 0).and_then(|b| {
        let levels = if mipmaps { b.width.max(b.height).ilog2() + 1 } else { 1 };
        let tex = texture(gl, b.width, b.height, levels).map_err(|e| tracing::warn!("image texture: {e}")).ok()?;
        update_image(gl, tex, b, mipmaps);
        Some(tex)
    });
}

unsafe fn update_image(gl: &glow::Context, tex: glow::Texture, b: &Bitmap, mipmaps: bool) {
    if update(gl, tex, Slot { x: 0, y: 0, w: b.width, h: b.height }, &b.rgba) && mipmaps {
        gl.generate_mipmap(glow::TEXTURE_2D);
    }
}

unsafe fn texture(gl: &glow::Context, w: u32, h: u32, levels: u32) -> Result<glow::Texture, PlatformError> {
    let t = gl.create_texture().map_err(err)?;
    gl.bind_texture(glow::TEXTURE_2D, Some(t));
    gl.tex_storage_2d(glow::TEXTURE_2D, levels as i32, glow::RGBA8, w as i32, h as i32);
    Ok(t)
}

unsafe fn cleared_texture(gl: &glow::Context, side: u32) -> Result<glow::Texture, PlatformError> {
    let t = texture(gl, side, side, 1)?;
    let fbo = gl.create_framebuffer().map_err(err)?;
    gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
    gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(t), 0);
    let [r, g, b, a] = flit_core::theme::TRANSPARENT.to_f32();
    gl.clear_color(r, g, b, a);
    gl.clear(glow::COLOR_BUFFER_BIT);
    gl.bind_framebuffer(glow::FRAMEBUFFER, None);
    gl.delete_framebuffer(fbo);
    Ok(t)
}

fn rgba_len(w: u32, h: u32) -> Option<usize> {
    (w as usize).checked_mul(h as usize)?.checked_mul(4)
}

fn upload_pixels(slot: Slot, rgba: &[u8]) -> Option<&[u8]> {
    rgba.get(..rgba_len(slot.w, slot.h)?)
}

unsafe fn update(gl: &glow::Context, tex: glow::Texture, slot: Slot, rgba: &[u8]) -> bool {
    let Some(pixels) = upload_pixels(slot, rgba) else {
        tracing::warn!("invalid texture upload size");
        return false;
    };
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, slot.x as i32, slot.y as i32, slot.w as i32, slot.h as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(pixels)));
    true
}

impl PreparedGlDevice {
    pub(crate) unsafe fn from_live_display(display: RawDisplayHandle) -> Result<Self, PlatformError> {
        let display = unsafe { Display::new(display) }.map_err(err)?;
        Self::with_display(display, ConfigSurfaceTypes::WINDOW)
    }

    fn headless() -> Result<Self, PlatformError> {
        let devices: Vec<Device> = Device::query_devices().map_err(err)?.collect();
        let device = devices.iter().find(|d| d.extensions().contains("EGL_MESA_device_software")).or(devices.first()).ok_or_else(|| PlatformError::new(-1, "no EGL device"))?;
        let display = unsafe { Display::with_device(device, None) }.map_err(err)?;
        Self::with_display(display, ConfigSurfaceTypes::empty())
    }

    fn with_display(display: Display, surfaces: ConfigSurfaceTypes) -> Result<Self, PlatformError> {
        let _span = tracing::info_span!("gl_device").entered();
        let template = ConfigTemplateBuilder::new().with_alpha_size(0).with_depth_size(0).with_stencil_size(0).with_api(Api::GLES3).with_surface_type(surfaces).build();
        let rgb8 = Some(ColorBufferType::Rgb { r_size: 8, g_size: 8, b_size: 8 });
        let config = unsafe { display.find_configs(template) }
            .map_err(err)?
            .filter(|c| c.color_buffer_type() == rgb8 && c.num_samples() <= 1)
            .min_by_key(|c| (c.alpha_size(), c.depth_size(), c.stencil_size()))
            .ok_or_else(|| PlatformError::new(-1, "no 8-bit OpenGL ES 3 config"))?;
        let attrs = |robustness| ContextAttributesBuilder::new().with_context_api(ContextApi::Gles(Some(Version::new(3, 0)))).with_robustness(robustness).build(None);
        let (context, robust) = match unsafe { display.create_context(&config, &attrs(Robustness::RobustLoseContextOnReset)) } {
            Ok(c) => (c, true),
            Err(_) => (unsafe { display.create_context(&config, &attrs(Robustness::NotRobust)) }.map_err(err)?, false),
        };
        let context = context.make_current_surfaceless().map_err(err)?;
        unsafe {
            let gl = glow::Context::from_loader_function_cstr(|s| display.get_proc_address(s));
            let max_texture_size = gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE).max(1) as u32;
            let renderer = gl.get_parameter_string(glow::RENDERER);
            let software = ["llvmpipe", "softpipe", "SwiftShader"].iter().any(|s| renderer.contains(s));
            let reset_status = (robust && ["GL_KHR_robustness", "GL_EXT_robustness"].iter().any(|e| gl.supported_extensions().contains(*e))).then(|| ResetStatus::load(&display)).flatten();
            let program = program(&gl, shader::FRAGMENT).map_err(|e| PlatformError::new(-1, format!("ui shader: {e}")))?;
            let lcd_program = if gl.supported_extensions().contains(LCD_EXTENSION) { self::program(&gl, shader::FRAGMENT_LCD).map_err(|e| tracing::warn!("subpixel text shader: {e}")).ok() } else { None };
            crate::fonts::set_lcd_blend(lcd_program.is_some());
            for (units, min_filter) in [(0..2, glow::LINEAR), (2..3, glow::LINEAR_MIPMAP_LINEAR)] {
                let sampler = gl.create_sampler().map_err(err)?;
                for (name, value) in [(glow::TEXTURE_MIN_FILTER, min_filter), (glow::TEXTURE_MAG_FILTER, glow::LINEAR), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
                    gl.sampler_parameter_i32(sampler, name, value as i32);
                }
                for unit in units {
                    gl.bind_sampler(unit, Some(sampler));
                }
            }
            let empty = cleared_texture(&gl, 1)?;
            gl.disable(glow::DITHER);
            gl.enable(glow::BLEND);
            gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            let context = context.make_not_current().map_err(err)?;
            tracing::info!(renderer, robust, lcd = lcd_program.is_some(), "gl device ready");
            let resources = GlResources { gl, max_texture_size, display, config, program, lcd_program, empty, reset_status };
            Ok(Self { context, resources, software })
        }
    }

    pub(crate) fn activate(self) -> GlDevice {
        let shared = Shared { context: self.context.treat_as_possibly_current(), resources: self.resources };
        GlDevice { shared: Rc::new(shared), software: self.software }
    }
}

impl GlDevice {
    pub fn headless() -> Result<Self, PlatformError> {
        PreparedGlDevice::headless().map(PreparedGlDevice::activate)
    }

    pub fn config(&self) -> &Config {
        &self.shared.resources.config
    }
}

impl Shared {
    fn has_context(&self) -> bool {
        self.context.is_current() || self.context.make_current_surfaceless().is_ok()
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        if self.context.is_current() {
            let _ = self.context.make_not_current_in_place();
        }
    }
}

enum Target {
    Window(Surface<WindowSurface>),
    Offscreen(glow::Framebuffer, glow::Texture),
}

pub struct GlRenderer {
    shared: Rc<Shared>,
    target: Target,
    vao: glow::VertexArray,
    instances: glow::Buffer,
    globals: glow::Buffer,
    atlas: glow::Texture,
    thumbs: Option<glow::Texture>,
    preview: Option<glow::Texture>,
    preview_size: (u32, u32, bool),
    backdrop: Option<glow::Texture>,
    size: (u32, u32),
}

impl GlRenderer {
    pub(crate) unsafe fn from_live_window(dev: &GlDevice, window: RawWindowHandle, (w, h): (u32, u32), atlas_size: u32) -> Result<Self, PlatformError> {
        let _span = tracing::info_span!("renderer_new", software = dev.software).entered();
        let s = &dev.shared;
        let attrs = SurfaceAttributesBuilder::<WindowSurface>::new().with_srgb(Some(false)).build(window, size(w), size(h));
        let surface = unsafe { s.resources.display.create_window_surface(&s.resources.config, &attrs) }.map_err(err)?;
        s.context.make_current(&surface).map_err(err)?;
        Self::with_target(dev, Target::Window(surface), (w, h), atlas_size)
    }

    pub fn offscreen(dev: &GlDevice, (w, h): (u32, u32), atlas_size: u32) -> Result<Self, PlatformError> {
        let s = &dev.shared;
        s.context.make_current_surfaceless().map_err(err)?;
        unsafe {
            let fbo = s.resources.gl.create_framebuffer().map_err(err)?;
            let tex = texture(&s.resources.gl, w.max(1), h.max(1), 1)?;
            s.resources.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            s.resources.gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
            Self::with_target(dev, Target::Offscreen(fbo, tex), (w, h), atlas_size)
        }
    }

    fn with_target(dev: &GlDevice, target: Target, (w, h): (u32, u32), atlas_size: u32) -> Result<Self, PlatformError> {
        let gl = &dev.shared.resources.gl;
        unsafe {
            let instances = gl.create_buffer().map_err(err)?;
            let globals = gl.create_buffer().map_err(err)?;
            let vao = gl.create_vertex_array().map_err(err)?;
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(instances));
            let stride = size_of::<Instance>() as i32;
            for (loc, n, ty, offset) in [(0, 4, glow::FLOAT, 0), (1, 4, glow::FLOAT, 16), (2, 4, glow::FLOAT, 32), (3, 4, glow::UNSIGNED_BYTE, 48), (4, 2, glow::FLOAT, 52)] {
                gl.vertex_attrib_pointer_f32(loc, n, ty, ty == glow::UNSIGNED_BYTE, stride, offset);
            }
            gl.vertex_attrib_pointer_i32(5, 1, glow::UNSIGNED_INT, stride, 60);
            for loc in 0..6 {
                gl.enable_vertex_attrib_array(loc);
                gl.vertex_attrib_divisor(loc, 1);
            }
            gl.bind_vertex_array(None);
            let atlas = cleared_texture(gl, atlas_size)?;
            tracing::info!(software = dev.software, "renderer ready");
            Ok(Self { shared: dev.shared.clone(), target, vao, instances, globals, atlas, thumbs: None, preview: None, preview_size: (0, 0, false), backdrop: None, size: (w.max(1), h.max(1)) })
        }
    }

    fn make_current(&self) -> Result<(), RenderError> {
        let s = &self.shared;
        match &self.target {
            Target::Window(surface) => s.context.make_current(surface),
            Target::Offscreen(..) => s.context.make_current_surfaceless(),
        }
        .map_err(classify)
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        let (width, height) = (width.max(1), height.max(1));
        if (width, height) == self.size {
            return;
        }
        self.size = (width, height);
        let s = &self.shared;
        match &mut self.target {
            Target::Window(surface) => surface.resize(&s.context, size(width), size(height)),
            Target::Offscreen(fbo, tex) => unsafe {
                if !s.has_context() {
                    return;
                }
                s.resources.gl.delete_texture(*tex);
                match texture(&s.resources.gl, width, height, 1) {
                    Ok(t) => *tex = t,
                    Err(e) => return tracing::warn!("offscreen texture: {e}"),
                }
                s.resources.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(*fbo));
                s.resources.gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(*tex), 0);
            },
        }
    }

    pub fn set_swap_interval(&self, interval: u32) -> Result<(), RenderError> {
        let Target::Window(surface) = &self.target else { return Ok(()) };
        self.make_current()?;
        let interval = NonZeroU32::new(interval).map_or(SwapInterval::DontWait, SwapInterval::Wait);
        surface.set_swap_interval(&self.shared.context, interval).map_err(classify)
    }

    pub fn upload(&mut self, slot: Slot, rgba: &[u8]) {
        if self.shared.has_context() {
            unsafe { update(&self.shared.resources.gl, self.atlas, slot, rgba) };
        }
    }

    pub fn max_texture_size(&self) -> u32 {
        self.shared.resources.max_texture_size
    }

    pub fn upload_thumb(&mut self, slot: Slot, rgba: &[u8]) {
        if !self.shared.has_context() {
            return;
        }
        let gl = &self.shared.resources.gl;
        if self.thumbs.is_none() {
            match unsafe { cleared_texture(gl, atlas_size(self.max_texture_size())) } {
                Ok(t) => self.thumbs = Some(t),
                Err(e) => return tracing::warn!("thumbnail texture: {e}"),
            }
        }
        if let Some(tex) = self.thumbs {
            unsafe { update(gl, tex, slot, rgba) };
        }
    }

    pub fn upload_preview(&mut self, image: Option<&Bitmap>, mipmaps: bool) {
        if !self.shared.has_context() {
            return;
        }
        let limit = self.shared.resources.max_texture_size;
        let reduced = image.filter(|b| b.width.max(b.height) > limit).and_then(|b| flit_core::preview::reduced_raster(b, limit));
        let image = reduced.as_ref().or(image).filter(|b| b.width.max(b.height) <= limit);
        let size = image.map_or((0, 0, false), |b| (b.width, b.height, mipmaps));
        match (self.preview, image) {
            (Some(tex), Some(b)) if size == self.preview_size => unsafe { update_image(&self.shared.resources.gl, tex, b, mipmaps) },
            _ => {
                unsafe { replace_image(&self.shared.resources.gl, &mut self.preview, image, mipmaps) };
                self.preview_size = size;
            }
        }
    }

    pub fn upload_backdrop(&mut self, image: Option<&Bitmap>) {
        if self.shared.has_context() {
            unsafe { replace_image(&self.shared.resources.gl, &mut self.backdrop, image, false) };
        }
    }

    pub fn render(&mut self, list: &DrawList) -> Result<(), RenderError> {
        let _span = tracing::trace_span!("render", n = list.instances.len()).entered();
        self.make_current()?;
        let s = &*self.shared;
        let gl = &s.resources.gl;
        let (w, h) = self.size;
        unsafe {
            let fbo = match &self.target {
                Target::Window(_) => None,
                Target::Offscreen(fbo, _) => Some(*fbo),
            };
            gl.bind_framebuffer(glow::FRAMEBUFFER, fbo);
            gl.viewport(0, 0, w as i32, h as i32);
            let [r, g, b, a] = list.clear.to_f32();
            gl.clear_color(r, g, b, a);
            gl.clear(glow::COLOR_BUFFER_BIT);
            let lcd = s.resources.lcd_program.filter(|_| list.has_lcd());
            gl.use_program(Some(lcd.unwrap_or(s.resources.program)));
            let dst = if lcd.is_some() { glow::ONE_MINUS_SRC1_COLOR } else { glow::ONE_MINUS_SRC_ALPHA };
            gl.blend_func_separate(glow::ONE, dst, glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            let globals = Globals { viewport: [w as f32, h as f32], text_contrast: 0.5, pad: 0.0 };
            gl.bind_buffer(glow::UNIFORM_BUFFER, Some(self.globals));
            gl.buffer_data_u8_slice(glow::UNIFORM_BUFFER, bytemuck::cast_slice(std::slice::from_ref(&globals)), glow::STREAM_DRAW);
            gl.bind_buffer_base(glow::UNIFORM_BUFFER, 0, Some(self.globals));
            for (unit, tex) in [Some(self.atlas), self.thumbs, self.preview, self.backdrop].into_iter().enumerate() {
                gl.active_texture(glow::TEXTURE0 + unit as u32);
                gl.bind_texture(glow::TEXTURE_2D, Some(tex.unwrap_or(s.resources.empty)));
            }
            let n = list.instances.len();
            if n > 0 {
                gl.bind_vertex_array(Some(self.vao));
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.instances));
                gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytemuck::cast_slice(&list.instances), glow::STREAM_DRAW);
                gl.draw_arrays_instanced(glow::TRIANGLE_STRIP, 0, 4, n as i32);
                gl.bind_vertex_array(None);
            }
            if s.resources.reset_status.as_ref().is_some_and(|status| status.lost(&s.context)) {
                return Err(RenderError::DeviceLost);
            }
        }
        match &self.target {
            Target::Window(surface) => surface.swap_buffers(&s.context).map_err(classify),
            Target::Offscreen(..) => Ok(()),
        }
    }

    pub fn render_capture(&mut self, list: &DrawList, path: &Path) -> Result<(), RenderError> {
        if !matches!(self.target, Target::Offscreen(..)) {
            return Err(RenderError::Other(err("capture requires an offscreen render target")));
        }
        self.render(list)?;
        let pixels = self.read_rgba()?;
        let (width, height) = self.size;
        let file = File::create(path).map_err(|e| RenderError::Other(err(e)))?;
        let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| RenderError::Other(err(e)))?;
        writer.write_image_data(&pixels).map_err(|e| RenderError::Other(err(e)))?;
        writer.finish().map_err(|e| RenderError::Other(err(e)))
    }

    fn read_rgba(&self) -> Result<Vec<u8>, RenderError> {
        let (w, h) = self.size;
        let len = rgba_len(w, h).ok_or_else(|| RenderError::Other(err("pixel buffer size overflow")))?;
        let row = w as usize * 4;
        let mut pixels = vec![0; len];
        let gl = &self.shared.resources.gl;
        let error = unsafe {
            gl.read_pixels(0, 0, w as i32, h as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut pixels)));
            gl.get_error()
        };
        match error {
            glow::NO_ERROR => Ok(pixels.chunks_exact(row).rev().flatten().copied().collect()),
            glow::CONTEXT_LOST => Err(RenderError::DeviceLost),
            _ => Err(RenderError::Other(err(format!("OpenGL pixel readback failed: {error:#x}")))),
        }
    }
}

impl Drop for GlRenderer {
    fn drop(&mut self) {
        let s = &self.shared;
        if !s.has_context() {
            return;
        }
        let gl = &s.resources.gl;
        unsafe {
            gl.delete_vertex_array(self.vao);
            gl.delete_buffer(self.instances);
            gl.delete_buffer(self.globals);
            for tex in [Some(self.atlas), self.thumbs, self.preview, self.backdrop].into_iter().flatten() {
                gl.delete_texture(tex);
            }
            if let Target::Offscreen(fbo, tex) = self.target {
                gl.delete_framebuffer(fbo);
                gl.delete_texture(tex);
            }
        }
    }
}

#[cfg(test)]
#[path = "../test/gl.rs"]
pub(crate) mod tests;
