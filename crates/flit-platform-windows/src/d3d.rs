use crate::err;
use crate::window::{FrameSync, Win32Window};
use flit_core::atlas::Slot;
use flit_core::render::{DrawList, Instance};
use flit_core::thumbs::THUMB_ATLAS;
use flit_core::ui::Bitmap;
use flit_platform::{PlatformError, RenderError, Renderer, WindowFrame};
use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::thread::ThreadId;
use windows::core::{Error, Interface, Owned, HRESULT, PCSTR};
use windows::Win32::Foundation::{E_INVALIDARG, E_POINTER, HANDLE, HMODULE};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::WaitForSingleObjectEx;

static VS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ui_vs.cso"));
static PS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ui_ps.cso"));

#[repr(C)]
struct Globals {
    viewport: [f32; 2],
    text_contrast: f32,
    _pad: f32,
}

#[derive(Clone)]
struct Gpu {
    max_texture_size: u32,
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    layout: ID3D11InputLayout,
    sampler: ID3D11SamplerState,
    blend: ID3D11BlendState,
    raster: ID3D11RasterizerState,
}

pub struct D3dDevice {
    gpu: Gpu,
    render_thread: Cell<Option<ThreadId>>,
    pub warp: bool,
}

pub(crate) struct Composition {
    device: IDCompositionDesktopDevice,
    _target: IDCompositionTarget,
    visual: IDCompositionVisual2,
}

impl Composition {
    fn new(hwnd: windows::Win32::Foundation::HWND) -> Result<Self, PlatformError> {
        unsafe {
            let device: IDCompositionDesktopDevice = DCompositionCreateDevice2(None::<&windows::core::IUnknown>).map_err(err)?;
            let target = device.CreateTargetForHwnd(hwnd, false).map_err(err)?;
            let visual = device.CreateVisual().map_err(err)?;
            target.SetRoot(&visual).map_err(err)?;
            Ok(Self { device, _target: target, visual })
        }
    }

    unsafe fn show(&self, swap: &IDXGISwapChain2) -> Result<(), PlatformError> {
        self.visual.SetContent(swap).map_err(err)?;
        self.device.Commit().map_err(err)?;
        self.device.WaitForCommitCompletion().map_err(err)
    }
}

pub struct D3dRenderer {
    dev: Gpu,
    present: Option<Presentation>,
    rtv: Option<ID3D11RenderTargetView>,
    instances: ID3D11Buffer,
    capacity: usize,
    globals: ID3D11Buffer,
    atlas_size: u32,
    atlas: ID3D11Texture2D,
    atlas_srv: ID3D11ShaderResourceView,
    thumbs: Option<(ID3D11Texture2D, ID3D11ShaderResourceView)>,
    preview: Option<ID3D11ShaderResourceView>,
    backdrop: Option<ID3D11ShaderResourceView>,
    size: (u32, u32),
}

struct Presentation {
    waitable: Owned<HANDLE>,
    swap: IDXGISwapChain2,
    shown: bool,
    sync: Rc<FrameSync>,
}

fn texture(device: &ID3D11Device, size: u32) -> Result<(ID3D11Texture2D, ID3D11ShaderResourceView), PlatformError> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: size,
        Height: size,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        ..Default::default()
    };
    let (mut tex, mut srv) = (None, None);
    unsafe {
        device.CreateTexture2D(&desc, None, Some(&mut tex)).map_err(err)?;
        let tex = com_output(tex).map_err(err)?;
        device.CreateShaderResourceView(&tex, None, Some(&mut srv)).map_err(err)?;
        Ok((tex, com_output(srv).map_err(err)?))
    }
}

fn upload_pitch(slot: Slot, (width, height): (u32, u32), len: usize) -> Option<u32> {
    if slot.w == 0 || slot.h == 0 || slot.x.checked_add(slot.w)? > width || slot.y.checked_add(slot.h)? > height {
        return None;
    }
    let pitch = slot.w.checked_mul(4)?;
    ((pitch as usize).checked_mul(slot.h as usize)? <= len).then_some(pitch)
}

fn update(ctx: &ID3D11DeviceContext, tex: &ID3D11Texture2D, size: (u32, u32), slot: Slot, rgba: &[u8]) {
    let Some(pitch) = upload_pitch(slot, size, rgba.len()) else {
        tracing::warn!("invalid texture upload");
        return;
    };
    let b = D3D11_BOX { left: slot.x, top: slot.y, front: 0, right: slot.x + slot.w, bottom: slot.y + slot.h, back: 1 };
    unsafe {
        ctx.UpdateSubresource(tex, 0, Some(&b), rgba.as_ptr().cast(), pitch, 0);
    }
}

const SWAP_FLAGS: DXGI_SWAP_CHAIN_FLAG = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;

pub(crate) fn com_output<T>(output: Option<T>) -> windows::core::Result<T> {
    output.ok_or_else(|| Error::from_hresult(E_POINTER))
}

fn create_device(driver: D3D_DRIVER_TYPE) -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut device, mut ctx) = (None, None);
    let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
    unsafe {
        D3D11CreateDevice(
            None,
            driver,
            HMODULE::default(),
            if driver == D3D_DRIVER_TYPE_WARP { D3D11_CREATE_DEVICE_BGRA_SUPPORT } else { D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS },
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )?;
    }
    Ok((com_output(device)?, com_output(ctx)?))
}

fn buffer(device: &ID3D11Device, bytes: usize, bind: D3D11_BIND_FLAG) -> Result<ID3D11Buffer, PlatformError> {
    let width = u32::try_from(bytes).map_err(|_| err(E_INVALIDARG.into()))?;
    let desc = D3D11_BUFFER_DESC { ByteWidth: width, Usage: D3D11_USAGE_DYNAMIC, BindFlags: bind.0 as u32, CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32, ..Default::default() };
    let mut b = None;
    unsafe { device.CreateBuffer(&desc, None, Some(&mut b)).map_err(err)? };
    com_output(b).map_err(err)
}

impl D3dDevice {
    fn new(warp: bool) -> Result<Self, PlatformError> {
        let _span = tracing::info_span!("d3d_device", warp).entered();
        let (device, ctx) = create_device(if warp { D3D_DRIVER_TYPE_WARP } else { D3D_DRIVER_TYPE_HARDWARE }).map_err(err)?;
        unsafe {
            let (mut vs, mut ps, mut layout) = (None, None, None);
            device.CreateVertexShader(VS, None, Some(&mut vs)).map_err(err)?;
            device.CreatePixelShader(PS, None, Some(&mut ps)).map_err(err)?;
            let el = |name: &'static [u8], format: DXGI_FORMAT, offset: u32| D3D11_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(name.as_ptr()),
                SemanticIndex: 0,
                Format: format,
                InputSlot: 0,
                AlignedByteOffset: offset,
                InputSlotClass: D3D11_INPUT_PER_INSTANCE_DATA,
                InstanceDataStepRate: 1,
            };
            let elements = [
                el(b"RECT\0", DXGI_FORMAT_R32G32B32A32_FLOAT, 0),
                el(b"UV\0", DXGI_FORMAT_R32G32B32A32_FLOAT, 16),
                el(b"CLIP\0", DXGI_FORMAT_R32G32B32A32_FLOAT, 32),
                el(b"COLOR\0", DXGI_FORMAT_R8G8B8A8_UNORM, 48),
                el(b"PARAMS\0", DXGI_FORMAT_R32G32_FLOAT, 52),
                el(b"KIND\0", DXGI_FORMAT_R32_UINT, 60),
            ];
            device.CreateInputLayout(&elements, VS, Some(&mut layout)).map_err(err)?;
            let mut sampler = None;
            let sd = D3D11_SAMPLER_DESC { Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR, AddressU: D3D11_TEXTURE_ADDRESS_CLAMP, AddressV: D3D11_TEXTURE_ADDRESS_CLAMP, AddressW: D3D11_TEXTURE_ADDRESS_CLAMP, MaxLOD: f32::MAX, ..Default::default() };
            device.CreateSamplerState(&sd, Some(&mut sampler)).map_err(err)?;
            let mut bd = D3D11_BLEND_DESC::default();
            bd.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend = None;
            device.CreateBlendState(&bd, Some(&mut blend)).map_err(err)?;
            let rd = D3D11_RASTERIZER_DESC { FillMode: D3D11_FILL_SOLID, CullMode: D3D11_CULL_NONE, DepthClipEnable: true.into(), ..Default::default() };
            let mut raster = None;
            device.CreateRasterizerState(&rd, Some(&mut raster)).map_err(err)?;
            let gpu = Gpu {
                max_texture_size: if device.GetFeatureLevel().0 >= D3D_FEATURE_LEVEL_11_0.0 { 16384 } else { 8192 },
                device,
                ctx,
                vs: com_output(vs).map_err(err)?,
                ps: com_output(ps).map_err(err)?,
                layout: com_output(layout).map_err(err)?,
                sampler: com_output(sampler).map_err(err)?,
                blend: com_output(blend).map_err(err)?,
                raster: com_output(raster).map_err(err)?,
            };
            Ok(Self { gpu, render_thread: Cell::new(None), warp })
        }
    }

    fn bind_to_current_thread(&self) -> Result<(), PlatformError> {
        let me = std::thread::current().id();
        let owner = *self.render_thread.get().get_or_insert(me);
        self.render_thread.set(Some(owner));
        if owner != me {
            return Err(PlatformError::new(-1, "the graphics device already renders on another thread"));
        }
        Ok(())
    }
}

fn device_lost(code: HRESULT) -> bool {
    code == DXGI_ERROR_DEVICE_REMOVED || code == DXGI_ERROR_DEVICE_RESET || code == DXGI_ERROR_DEVICE_HUNG
}

impl D3dRenderer {
    fn with_target(dev: &D3dDevice, size: (u32, u32), atlas_size: u32, present: Option<Presentation>, rtv: Option<ID3D11RenderTargetView>) -> Result<Self, PlatformError> {
        let device = &dev.gpu.device;
        let capacity = 16 * 1024;
        let instances = buffer(device, capacity * size_of::<Instance>(), D3D11_BIND_VERTEX_BUFFER)?;
        let globals = buffer(device, size_of::<Globals>(), D3D11_BIND_CONSTANT_BUFFER)?;
        let (atlas, atlas_srv) = texture(device, atlas_size)?;
        if let Some(present) = &present {
            present.sync.waitable.set(*present.waitable);
            present.sync.waited.set(false);
        }
        tracing::info!(warp = dev.warp, "renderer ready");
        Ok(Self { dev: dev.gpu.clone(), present, rtv, instances, capacity, globals, atlas_size, atlas, atlas_srv, thumbs: None, preview: None, backdrop: None, size })
    }

    pub fn offscreen(dev: &D3dDevice, (w, h): (u32, u32), atlas_size: u32) -> Result<Self, PlatformError> {
        dev.bind_to_current_thread()?;
        let size = (w.max(1), h.max(1));
        let target = offscreen_target(&dev.gpu.device, size)?;
        Self::with_target(dev, size, atlas_size, None, Some(target))
    }

    pub fn render_capture(&mut self, list: &DrawList, path: &Path) -> Result<(), RenderError> {
        self.draw(list, Some(path)).map_err(|e| self.classify(e))
    }

    fn reserve_instances(&mut self, n: usize) -> Result<(), PlatformError> {
        if n > self.capacity {
            let capacity = n.checked_next_power_of_two().ok_or_else(|| err(E_INVALIDARG.into()))?;
            let bytes = capacity.checked_mul(size_of::<Instance>()).ok_or_else(|| err(E_INVALIDARG.into()))?;
            let instances = buffer(&self.dev.device, bytes, D3D11_BIND_VERTEX_BUFFER)?;
            self.instances = instances;
            self.capacity = capacity;
        }
        Ok(())
    }

    fn write<T>(&self, buf: &ID3D11Buffer, data: &[T]) -> Result<(), PlatformError> {
        unsafe {
            let mut desc = D3D11_BUFFER_DESC::default();
            buf.GetDesc(&mut desc);
            let bytes = std::mem::size_of_val(data);
            if bytes > desc.ByteWidth as usize {
                return Err(err(E_INVALIDARG.into()));
            }
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.dev.ctx.Map(buf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m)).map_err(err)?;
            std::ptr::copy_nonoverlapping(data.as_ptr() as *const u8, m.pData as *mut u8, bytes);
            self.dev.ctx.Unmap(buf, 0);
        }
        Ok(())
    }

    fn classify(&self, e: PlatformError) -> RenderError {
        if device_lost(HRESULT(e.code as i32)) || unsafe { self.dev.device.GetDeviceRemovedReason() }.is_err() {
            RenderError::DeviceLost
        } else {
            RenderError::Other(e)
        }
    }

    fn draw(&mut self, list: &DrawList, capture: Option<&Path>) -> Result<(), PlatformError> {
        unsafe {
            if let Some(present) = &self.present {
                let waitable = present.sync.waitable.get();
                if !present.sync.waited.replace(false) && !waitable.is_invalid() {
                    WaitForSingleObjectEx(waitable, 100, true);
                }
            }
            if self.rtv.is_none() {
                let back: ID3D11Texture2D = com_output(self.present.as_ref()).map_err(err)?.swap.GetBuffer(0).map_err(err)?;
                let mut rtv = None;
                self.dev.device.CreateRenderTargetView(&back, None, Some(&mut rtv)).map_err(err)?;
                self.rtv = rtv;
            }
            let n = list.instances.len();
            self.reserve_instances(n)?;
            if n > 0 {
                self.write(&self.instances, &list.instances)?;
            }
            let (w, h) = self.size;
            self.write(&self.globals, &[Globals { viewport: [w as f32, h as f32], text_contrast: 0.5, _pad: 0.0 }])?;

            let d = &self.dev;
            let ctx = &d.ctx;
            let rtv = com_output(self.rtv.as_ref()).map_err(err)?;
            ctx.OMSetRenderTargets(Some(std::slice::from_ref(&self.rtv)), None);
            ctx.ClearRenderTargetView(rtv, &list.clear.to_f32());
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: w as f32, Height: h as f32, MaxDepth: 1.0, ..Default::default() }]));
            ctx.RSSetState(&d.raster);
            ctx.OMSetBlendState(&d.blend, None, u32::MAX);
            ctx.IASetInputLayout(&d.layout);
            ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            let stride = size_of::<Instance>() as u32;
            ctx.IASetVertexBuffers(0, 1, Some(&Some(self.instances.clone())), Some(&stride), Some(&0));
            ctx.VSSetShader(&d.vs, None);
            ctx.VSSetConstantBuffers(0, Some(&[Some(self.globals.clone())]));
            ctx.PSSetShader(&d.ps, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.globals.clone())]));
            ctx.PSSetShaderResources(0, Some(&[Some(self.atlas_srv.clone()), self.thumbs.as_ref().map(|t| t.1.clone()), self.preview.clone(), self.backdrop.clone()]));
            ctx.PSSetSamplers(0, Some(&[Some(d.sampler.clone())]));
            if n > 0 {
                ctx.DrawInstanced(4, n as u32, 0, 0);
            }
            if let Some(path) = capture {
                self.capture(path)?;
            }
            if let Some(present) = &mut self.present {
                present.swap.Present(1, DXGI_PRESENT(0)).ok().map_err(err)?;
                if !present.shown {
                    if let Some(c) = present.sync.composition.borrow().as_ref() {
                        c.show(&present.swap)?;
                    }
                    present.shown = true;
                }
            }
            Ok(())
        }
    }

    unsafe fn capture(&self, path: &Path) -> Result<(), PlatformError> {
        let back: ID3D11Texture2D = com_output(self.rtv.as_ref()).map_err(err)?.GetResource().map_err(err)?.cast().map_err(err)?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        back.GetDesc(&mut desc);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.MiscFlags = 0;
        let mut staging = None;
        self.dev.device.CreateTexture2D(&desc, None, Some(&mut staging)).map_err(err)?;
        let staging = staging.ok_or_else(|| PlatformError::new(-1, "no capture staging texture"))?;
        self.dev.ctx.CopyResource(&staging, &back);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        self.dev.ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map)).map_err(err)?;
        let (w, h) = (desc.Width as usize, desc.Height as usize);
        let mut raw = Vec::with_capacity((w * 3 + 1) * h);
        for y in 0..h {
            let row = std::slice::from_raw_parts((map.pData as *const u8).add(y * map.RowPitch as usize), w * 4);
            raw.push(0);
            raw.extend(row.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0]]));
        }
        self.dev.ctx.Unmap(&staging, 0);
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, png(w as u32, h as u32, &raw)).and_then(|_| std::fs::rename(&tmp, path)).map_err(|error| PlatformError::new(-1, format!("{}: {error}", path.display())))
    }
}

fn offscreen_target(device: &ID3D11Device, (width, height): (u32, u32)) -> Result<ID3D11RenderTargetView, PlatformError> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        ..Default::default()
    };
    let (mut texture, mut view) = (None, None);
    unsafe {
        device.CreateTexture2D(&desc, None, Some(&mut texture)).map_err(err)?;
        let texture = texture.ok_or_else(|| PlatformError::new(-1, "no offscreen texture"))?;
        device.CreateRenderTargetView(&texture, None, Some(&mut view)).map_err(err)?;
    }
    view.ok_or_else(|| PlatformError::new(-1, "no offscreen render target"))
}

fn schedule_capture_exit() {
    static EXIT: std::sync::Once = std::sync::Once::new();
    EXIT.call_once(|| {
        let ms = std::env::var("FLIT_CAPTURE_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(4000);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            std::process::exit(0);
        });
    });
}

pub fn capture_path() -> Option<&'static std::path::Path> {
    static PATH: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    PATH.get_or_init(|| std::env::var_os("FLIT_HIDDEN_CAPTURE").map(Into::into)).as_deref()
}

pub fn hidden() -> bool {
    capture_path().is_some() || std::env::var_os("FLIT_HIDDEN").is_some()
}

fn png(w: u32, h: u32, raw: &[u8]) -> Vec<u8> {
    let (w, h, raw) = if w == 0 || h == 0 || raw.is_empty() { (1, 1, &flit_core::theme::CLEAR_PIXEL[..]) } else { (w, h, raw) };
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(0xFFFF).collect();
    for (i, b) in blocks.iter().enumerate() {
        let n = b.len() as u16;
        z.push(u8::from(i + 1 == blocks.len()));
        z.extend(n.to_le_bytes());
        z.extend((!n).to_le_bytes());
        z.extend_from_slice(b);
    }
    let (a, b) = raw.iter().fold((1u32, 0u32), |(a, b), &x| ((a + x as u32) % 65521, (b + a + x as u32) % 65521));
    z.extend(((b << 16) | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], data: &[u8]| {
        out.extend((data.len() as u32).to_be_bytes());
        let body = [kind, data].concat();
        out.extend_from_slice(&body);
        out.extend(crc32fast::hash(&body).to_be_bytes());
    };
    chunk(b"IHDR", &[&w.to_be_bytes()[..], &h.to_be_bytes(), &[8, 2, 0, 0, 0]].concat());
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}

impl Drop for Presentation {
    fn drop(&mut self) {
        if self.sync.waitable.get() == *self.waitable {
            self.sync.waitable.set(HANDLE::default());
            self.sync.waited.set(false);
        }
    }
}

impl Renderer for D3dRenderer {
    type Window = Win32Window;
    type PreparedDevice = D3dDevice;
    type Device = D3dDevice;

    fn activate(prepared: D3dDevice) -> D3dDevice {
        prepared
    }

    fn prepare(software: bool) -> Result<D3dDevice, PlatformError> {
        D3dDevice::new(software)
    }

    fn new(dev: &D3dDevice, window: &Win32Window, atlas_size: u32) -> Result<Self, PlatformError> {
        let _span = tracing::info_span!("renderer_new", warp = dev.warp).entered();
        dev.bind_to_current_thread()?;
        let device = &dev.gpu.device;
        unsafe {
            let dxgi: IDXGIDevice = device.cast().map_err(err)?;
            let factory: IDXGIFactory2 = dxgi.GetAdapter().map_err(err)?.GetParent().map_err(err)?;
            let (w, h) = window.size();
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w.max(1),
                Height: h.max(1),
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: SWAP_FLAGS.0 as u32,
                ..Default::default()
            };
            let swap: IDXGISwapChain2 = factory.CreateSwapChainForComposition(device, &desc, None).map_err(err)?.cast().map_err(err)?;
            swap.SetMaximumFrameLatency(1).map_err(err)?;
            let waitable = Owned::new(swap.GetFrameLatencyWaitableObject());

            if window.sync.composition.borrow().is_none() {
                *window.sync.composition.borrow_mut() = Some(Composition::new(window.hwnd())?);
            }

            let present = Presentation { waitable, swap, shown: false, sync: window.sync.clone() };
            Self::with_target(dev, (w.max(1), h.max(1)), atlas_size, Some(present), None)
        }
    }

    fn resize(&mut self, width: u32, height: u32) {
        let (width, height) = (width.max(1), height.max(1));
        if (width, height) == self.size {
            return;
        }
        let Some(present) = &self.present else {
            match offscreen_target(&self.dev.device, (width, height)) {
                Ok(target) => {
                    self.rtv = Some(target);
                    self.size = (width, height);
                }
                Err(error) => tracing::warn!("offscreen resize: {error}"),
            }
            return;
        };
        self.size = (width, height);
        self.rtv = None;
        unsafe {
            self.dev.ctx.OMSetRenderTargets(None, None);
            self.dev.ctx.Flush();
            if let Err(e) = present.swap.ResizeBuffers(0, width, height, DXGI_FORMAT_UNKNOWN, SWAP_FLAGS) {
                tracing::warn!("ResizeBuffers: {e}");
            }
        }
    }

    fn upload(&mut self, slot: Slot, rgba: &[u8]) {
        update(&self.dev.ctx, &self.atlas, (self.atlas_size, self.atlas_size), slot, rgba);
    }

    fn max_texture_size(&self) -> u32 {
        self.dev.max_texture_size
    }

    fn upload_thumb(&mut self, slot: Slot, rgba: &[u8]) {
        if self.thumbs.is_none() {
            match texture(&self.dev.device, THUMB_ATLAS) {
                Ok(t) => self.thumbs = Some(t),
                Err(e) => return tracing::warn!("thumbnail texture: {e}"),
            }
        }
        if let Some((tex, _)) = &self.thumbs {
            update(&self.dev.ctx, tex, (THUMB_ATLAS, THUMB_ATLAS), slot, rgba);
        }
    }

    fn upload_backdrop(&mut self, image: Option<&Bitmap>) {
        self.backdrop = image.and_then(|b| self.image_view(b, false));
    }

    fn upload_preview(&mut self, image: Option<&Bitmap>, mipmaps: bool) {
        let limit = self.dev.max_texture_size;
        let reduced = image.filter(|b| b.width.max(b.height) > limit).and_then(|b| flit_core::preview::reduced_raster(b, limit));
        self.preview = reduced.as_ref().or(image).and_then(|b| self.image_view(b, mipmaps));
    }

    fn render(&mut self, list: &DrawList) -> Result<(), RenderError> {
        let _span = tracing::trace_span!("render", n = list.instances.len()).entered();
        let capture = self.present.as_ref().and(capture_path());
        if capture.is_some() {
            schedule_capture_exit();
        }
        self.draw(list, capture).map_err(|e| self.classify(e))
    }
}

impl D3dRenderer {
    fn image_view(&self, b: &Bitmap, mipmaps: bool) -> Option<ID3D11ShaderResourceView> {
        if b.width == 0 || b.height == 0 || b.width.checked_mul(b.height)?.checked_mul(4)? as usize > b.rgba.len() {
            return None;
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: b.width,
            Height: b.height,
            MipLevels: if mipmaps { 0 } else { 1 },
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: if mipmaps { D3D11_USAGE_DEFAULT } else { D3D11_USAGE_IMMUTABLE },
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32 | if mipmaps { D3D11_BIND_RENDER_TARGET.0 as u32 } else { 0 },
            MiscFlags: if mipmaps { D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32 } else { 0 },
            ..Default::default()
        };
        let data = D3D11_SUBRESOURCE_DATA { pSysMem: b.rgba.as_ptr().cast(), SysMemPitch: b.width * 4, SysMemSlicePitch: 0 };
        let (mut tex, mut srv) = (None, None);
        unsafe {
            self.dev.device.CreateTexture2D(&desc, if mipmaps { None } else { Some(&data) }, Some(&mut tex)).map_err(|e| tracing::warn!("image texture: {e}")).ok()?;
            let tex = tex?;
            self.dev.device.CreateShaderResourceView(&tex, None, Some(&mut srv)).ok()?;
            if mipmaps {
                update(&self.dev.ctx, &tex, (b.width, b.height), Slot { x: 0, y: 0, w: b.width, h: b.height }, &b.rgba);
                self.dev.ctx.GenerateMips(srv.as_ref()?);
            }
        }
        srv
    }
}

#[cfg(test)]
#[path = "../test/d3d.rs"]
mod tests;
