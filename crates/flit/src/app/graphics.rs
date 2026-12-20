use super::*;
use crate::metrics::Step;

const HARDWARE_WAIT: Duration = Duration::from_secs(3);

pub(super) struct Surface<R> {
    pub(super) renderer: R,
    device_gen: u64,
    preview_rev: u64,
    backdrop_rev: u64,
}

impl<R: Renderer> Surface<R> {
    fn upload<T: flit_core::text::TextBackend>(&mut self, gfx: &mut Gfx<T>, app: &App) {
        let renderer = &mut self.renderer;
        for &(slot, off) in &gfx.uploads.rects {
            let len = (slot.w * slot.h * 4) as usize;
            renderer.upload(slot, &gfx.uploads.data[off..off + len]);
        }
        gfx.uploads.clear();
        let thumbs = &mut gfx.thumbs.uploads;
        for &(slot, off) in &thumbs.rects {
            renderer.upload_thumb(slot, &thumbs.data[off..off + (slot.w * slot.h * 4) as usize]);
        }
        thumbs.clear();
        let (rev, image) = app.preview_image();
        if rev != self.preview_rev {
            renderer.upload_preview(image, app.shows_image());
            self.preview_rev = rev;
        }
        let (rev, image) = app.backdrop_image();
        if rev != self.backdrop_rev {
            renderer.upload_backdrop(image);
            self.backdrop_rev = rev;
        }
    }
}

fn filetime_now() -> i64 {
    let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    (unix + 11_644_473_600) * 10_000_000
}

static SHOWN: AtomicBool = AtomicBool::new(false);

pub fn shown() -> bool {
    SHOWN.load(Ordering::Acquire)
}

type Gpu<D> = (bool, Result<D, PlatformError>);

pub(super) struct Graphics<D, Prepared> {
    started: Instant,
    replies: Receiver<Gpu<Prepared>>,
    hw: Option<D>,
    sw: Option<D>,
    pending: usize,
}

impl<D, Prepared> Default for Graphics<D, Prepared> {
    fn default() -> Self {
        Self { started: Instant::now(), replies: crossbeam_channel::never(), hw: None, sw: None, pending: 0 }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GpuChoice {
    Hardware,
    Software,
    Wait,
    WaitUntil(Duration),
    Unavailable,
}

fn gpu_choice(windows: bool, hardware: bool, software: bool, pending: usize, elapsed: Duration) -> GpuChoice {
    if hardware {
        GpuChoice::Hardware
    } else if software && (!windows || pending == 0 || elapsed >= HARDWARE_WAIT) {
        GpuChoice::Software
    } else if pending == 0 {
        GpuChoice::Unavailable
    } else if windows && elapsed < HARDWARE_WAIT {
        GpuChoice::WaitUntil(HARDWARE_WAIT - elapsed)
    } else {
        GpuChoice::Wait
    }
}

impl<D, Prepared> Graphics<D, Prepared> {
    fn poll(&mut self, block: bool, windows: bool, activate: fn(Prepared) -> D) -> bool {
        use crossbeam_channel::{RecvTimeoutError, TryRecvError};
        let mut received_device = false;
        while self.pending > 0 {
            let reply = match self.replies.try_recv() {
                Ok(msg) => Some(msg),
                Err(TryRecvError::Disconnected) => None,
                Err(TryRecvError::Empty) if !block => break,
                Err(TryRecvError::Empty) => match gpu_choice(windows, self.hw.is_some(), self.sw.is_some(), self.pending, self.started.elapsed()) {
                    GpuChoice::Wait => self.replies.recv().ok(),
                    GpuChoice::WaitUntil(left) => match self.replies.recv_timeout(left) {
                        Ok(msg) => Some(msg),
                        Err(RecvTimeoutError::Disconnected) => None,
                        Err(RecvTimeoutError::Timeout) => continue,
                    },
                    GpuChoice::Software if windows => {
                        tracing::warn!("hardware graphics device did not respond within {HARDWARE_WAIT:?}; the window will use WARP");
                        self.replies = crossbeam_channel::never();
                        self.pending = 0;
                        break;
                    }
                    _ => break,
                },
            };
            let Some((software, result)) = reply else {
                self.pending = 0;
                break;
            };
            self.pending -= 1;
            received_device |= result.is_ok();
            match result {
                Ok(d) if software => self.sw = Some(activate(d)),
                Ok(d) => self.hw = Some(activate(d)),
                Err(e) => tracing::warn!("graphics device (software: {software}): {e}"),
            }
        }
        received_device
    }

    pub(super) fn release(&mut self) {
        *self = Self::default();
    }
}

pub(super) fn start<P: WindowPlatform>(wake: Wake) -> Result<Devices<P>, PlatformError> {
    const SOFTWARE_FIRST: [bool; 2] = [true, false];
    let started = Instant::now();
    let (tx, rx) = unbounded();
    spawn("flit-gpu", move || {
        for software in SOFTWARE_FIRST {
            if tx.send((software, P::Renderer::prepare(software))).is_err() {
                break;
            }
            wake();
        }
    })?;
    Ok(Graphics { started, replies: rx, pending: SOFTWARE_FIRST.len(), hw: None, sw: None })
}

impl<P: Platform> Handler<P> {
    pub(super) fn start_gpu(&mut self) {
        if self.graphics.pending == 0 && self.graphics.hw.is_none() && self.graphics.sw.is_none() {
            match start::<P>(self.wake.clone()) {
                Ok(graphics) => self.graphics = Graphics { started: Instant::now(), ..graphics },
                Err(e) => tracing::error!("{e}"),
            }
        }
    }

    pub(super) fn poll_gpu(&mut self, block: bool) -> bool {
        self.graphics.poll(block, cfg!(windows), P::Renderer::activate)
    }

    pub(super) fn needs_device_redraw(&self, id: WindowId, received_device: bool) -> bool {
        self.windows.get(&id).is_some_and(|st| (self.graphics.hw.is_some() && st.software) || (cfg!(windows) && received_device && st.surface.is_none()))
    }

    fn prepare_surface(&mut self, window: &Win<P>) -> bool {
        let Some(st) = self.windows.get_mut(&window.id()) else { return false };
        if st.surface.is_none() || (st.software && self.graphics.hw.is_some()) {
            let (dev, software) = match (&self.graphics.hw, &self.graphics.sw) {
                (Some(d), _) => (d, false),
                (None, Some(d)) => (d, true),
                (None, None) => {
                    tracing::error!("no graphics device");
                    return false;
                }
            };
            st.surface = None;
            match P::Renderer::new(dev, window, ATLAS) {
                Ok(r) => {
                    st.gfx.reset_atlas();
                    st.gfx.set_texture_limit(r.max_texture_size());
                    st.surface = Some(Surface { renderer: r, device_gen: self.device_gen, preview_rev: u64::MAX, backdrop_rev: u64::MAX });
                    st.software = software;
                }
                Err(e) => {
                    tracing::error!("renderer: {e}");
                    return false;
                }
            }
            if self.graphics.hw.is_some() && self.windows.values().all(|w| !w.software) {
                self.graphics.sw = None;
            }
        }
        true
    }

    pub(super) fn render(&mut self, window: &Win<P>) {
        let id = window.id();
        let needs = self.windows.get(&id).is_some_and(|st| st.surface.is_none());
        self.poll_gpu(needs);
        if !self.prepare_surface(window) {
            return;
        }
        let Some(st) = self.windows.get_mut(&id) else { return };
        if st.dark != Some(st.app.is_dark()) {
            st.dark = Some(st.app.is_dark());
            window.set_dark(st.app.is_dark());
        }
        st.app.set_clock(filetime_now());
        let t = Instant::now();
        let animating = st.app.frame(&mut st.gfx, t);
        *st.visible.content.lock().unwrap_or_else(|e| e.into_inner()) = st.app.visible_content_icons();
        *st.visible.overlays.lock().unwrap_or_else(|e| e.into_inner()) = st.app.visible_overlays();
        let Some(surface) = &mut st.surface else { return };
        surface.upload(&mut st.gfx, &st.app);
        let lost = matches!(surface.renderer.render(&st.gfx.dl), Err(RenderError::DeviceLost));
        if lost {
            let (software, stale) = (st.software, surface.device_gen != self.device_gen);
            st.surface = None;
            if !stale {
                self.device_gen += 1;
                if software {
                    self.graphics.sw = None;
                } else {
                    self.graphics.hw = P::Renderer::device(false).map_err(|e| tracing::error!("graphics device: {e}")).ok();
                }
                if self.graphics.hw.is_none() && self.graphics.sw.is_none() {
                    self.graphics.sw = P::Renderer::device(true).map_err(|e| tracing::error!("software device: {e}")).ok();
                }
            }
            window.request_redraw();
            return;
        }
        if let Some(b) = st.born.take() {
            let (ms, tabs) = (b.elapsed().as_secs_f64() * 1e3, st.app.tabs().len());
            SHOWN.store(true, Ordering::Release);
            tracing::info!("window ready in {ms:.1} ms with {tabs} tabs, software rendering: {}", st.software);
            if self.timing {
                eprintln!("window ready in {ms:.1} ms with {tabs} tabs, software rendering: {}", st.software);
            }
        }
        st.visible.pane.store(st.app.visible_rows());
        *st.visible.parked.lock().unwrap_or_else(|e| e.into_inner()) = st.app.parked_rows().collect();
        self.places.start_once();
        let now = Instant::now();
        if animating {
            window.request_redraw();
        }
        if let Some(m) = &mut self.metrics {
            let cpu = (now - t).as_secs_f32() * 1e3;
            match m.after_frame(&st.app, st.software, cpu, now) {
                Step::None => {}
                Step::Inject(ev) => st.app.on_event(&ev, now),
                Step::InjectAfter(delay, ev) => {
                    self.injection = Some((now + delay, ev));
                    let wake = self.wake.clone();
                    let _ = spawn("flit-metrics-input", move || {
                        std::thread::sleep(delay);
                        wake();
                    });
                }
                Step::Finish => {
                    self.metrics = None;
                    window.close();
                }
            }
            window.request_redraw();
        }
        self.flush(window);
    }
}

#[cfg(test)]
#[path = "../../test/graphics.rs"]
mod tests;
