use crate::context_menu::{ShellUi, WM_SHELL_UI};
use crate::prevhost::WM_HOSTED;
use flit_core::preview::HostCmd;
use crate::err;
use flit_core::input::{CursorIcon, Event, HitArea, Key, Mods, MouseButton, Preedit, PINCH_PER_STEP};
use windows::Win32::System::SystemServices::MK_CONTROL;
use flit_core::a11y::Tree;
use flit_core::render::{Color, Rect};
use flit_core::theme::{SystemColors, CONTRAST_PREVIEW};
use crate::uia::{WM_A11Y_FOCUS, WM_A11Y_INVOKE, WM_A11Y_SELECT};
use windows::Win32::UI::Accessibility::{IRawElementProviderSimple, UiaClientsAreListening, UiaDisconnectProvider, UiaReturnRawElementProvider, UiaRootObjectId, HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use flit_core::ui::{Bitmap, DragEvent, ShellMenu};
use flit_core::FsPath;
use flit_platform::{DropReply, Placement, PlatformError, Waker, Window, WindowControls, WindowFrame, WindowHandler, WindowId, WindowOptions, WindowShell, WindowSystem, WindowTransfer};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows::core::{w, Owned, BOOL, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{
    GetSysColor, SYS_COLOR_INDEX, COLOR_BTNFACE, COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_HOTLIGHT, COLOR_WINDOW, COLOR_WINDOWTEXT, ClientToScreen, GetMonitorInfoW, MonitorFromRect, MonitorFromWindow, ScreenToClient, ValidateRect, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::DataExchange::{AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::Ime::{
    ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext, ImmSetCandidateWindow, ImmSetCompositionWindow, CANDIDATEFORM, CFS_EXCLUDE, CFS_POINT, COMPOSITIONFORM, GCS_COMPSTR, GCS_CURSORPOS, GCS_RESULTSTR, IME_COMPOSITION_STRING, ISC_SHOWUICOMPOSITIONWINDOW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::Touch::{SetGestureConfig, GESTURECONFIG, GID_PAN};
use windows::Win32::System::Threading::WaitForSingleObjectEx;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList, TBPF_NOPROGRESS, TBPF_NORMAL, TBPF_PAUSED};

const WM_WAKE: u32 = WM_APP + 1;
const TOUCH_PAN_BLOCKED: u32 = 1;
const WM_DESTROY_REQUEST: u32 = WM_APP + 2;
const WM_OPEN_WINDOW: u32 = WM_APP + 3;
const TIMER_ID: usize = 1;
const CAPTURE_TIMER_ID: usize = 2;
const CAPTURE_LATE_TIMER_ID: usize = 3;
const CAPTURE_LATE_MS: u32 = 900;

fn capture_keys(keys: &str) -> Vec<Event> {
    keys.split(';')
        .filter(|k| !k.is_empty())
        .flat_map(|k| match k.strip_prefix('\'') {
            Some(text) => text.chars().map(Event::Char).collect(),
            None => vec![capture_key(k)],
        })
        .collect()
}

fn capture_pointer(q: &mut std::collections::VecDeque<Event>) {
    let mouse = std::env::var("FLIT_CAPTURE_MOUSE").ok().and_then(|v| v.split_once(',').and_then(|(x, y)| Some((x.trim().parse().ok()?, y.trim().parse().ok()?))));
    let wheel: f32 = std::env::var("FLIT_CAPTURE_WHEEL").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0);
    if let Some((x, y)) = mouse {
        q.push_back(Event::MouseMove { x, y });
    }
    if wheel != 0.0 {
        q.push_back(Event::Wheel { dx: 0.0, dy: -wheel });
    }
    capture_clicks(q, "FLIT_CAPTURE_CLICKS");
    let drag: Vec<(f32, f32)> = std::env::var("FLIT_CAPTURE_DRAG").unwrap_or_default().split(';').filter_map(|p| p.split_once(',').and_then(|(x, y)| Some((x.trim().parse().ok()?, y.trim().parse().ok()?)))).collect();
    if let Some(&(x, y)) = drag.first() {
        q.extend([Event::MouseMove { x, y }, Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }]);
        q.extend(drag[1..].iter().map(|&(x, y)| Event::MouseMove { x, y }));
    }
    if let Some((x, y)) = mouse {
        q.push_back(Event::MouseMove { x, y });
    }
}
fn capture_clicks(q: &mut std::collections::VecDeque<Event>, var: &str) {
    for p in std::env::var(var).unwrap_or_default().split(';') {
        let p = p.trim();
        let (button, p) = match (p.strip_prefix('r'), p.strip_prefix('m')) {
            (Some(rest), _) => (Some(MouseButton::Right), rest),
            (_, Some(rest)) => (None, rest),
            _ => (Some(MouseButton::Left), p),
        };
        let Some((x, y)) = p.split_once(',').and_then(|(x, y)| Some((x.trim().parse().ok()?, y.trim().parse().ok()?))) else { continue };
        q.push_back(Event::MouseMove { x, y });
        if let Some(button) = button {
            q.extend([Event::MouseDown { x, y, button, clicks: 1 }, Event::MouseUp { x, y, button }]);
        }
    }
}

fn capture_key(text: &str) -> Event {
    let (mods, name) = text.rsplit_once('+').unwrap_or(("", text));
    let has = |m: &str| mods.split('+').any(|x| x.eq_ignore_ascii_case(m));
    let key = match name {
        "Up" => Key::Up,
        "Down" => Key::Down,
        "Enter" => Key::Enter,
        "Escape" => Key::Escape,
        "Tab" => Key::Tab,
        "Space" => Key::Space,
        "Left" => Key::Left,
        "Right" => Key::Right,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        "Delete" => Key::Delete,
        "Backspace" => Key::Backspace,
        f if f.len() > 1 && f.starts_with('F') && f[1..].parse::<u8>().is_ok() => Key::F(f[1..].parse().unwrap_or(1)),
        _ => Key::Char(name.chars().next().unwrap_or(' ').to_ascii_uppercase()),
    };
    Event::Key { key, mods: Mods { ctrl: has("ctrl"), shift: has("shift"), alt: has("alt") }, pressed: true }
}

const COMPACT: (f32, f32) = (560.0, 380.0);

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Mode {
    #[default]
    Normal,
    Full,
    Compact,
}

thread_local! {
    static OPEN: RefCell<Vec<(isize, WindowId)>> = const { RefCell::new(Vec::new()) };
    static TASKBAR: std::cell::OnceCell<Option<ITaskbarList3>> = const { std::cell::OnceCell::new() };
}

fn taskbar_list() -> Option<ITaskbarList3> {
    let list: ITaskbarList3 = windows::core::create_instance(&TaskbarList).map_err(|e| tracing::warn!("no taskbar progress: {}", e.message())).ok()?;
    unsafe { list.HrInit() }.map_err(|e| tracing::warn!("no taskbar progress: {}", e.message())).ok()?;
    Some(list)
}

#[derive(Default)]
pub(crate) struct FrameSync {
    pub waitable: Cell<HANDLE>,
    pub waited: Cell<bool>,
    pub composition: RefCell<Option<crate::d3d::Composition>>,
}

#[derive(Default)]
struct OpenQueue {
    pending: RefCell<VecDeque<WindowOptions>>,
    posted: Cell<bool>,
    draining: Cell<bool>,
}

pub struct Win32Window {
    id: WindowId,
    hub: HWND,
    opens: Rc<OpenQueue>,
    hwnd: Cell<HWND>,
    redraw: Cell<bool>,
    size: Cell<(u32, u32)>,
    dpi: Cell<u32>,
    cursor: Cell<CursorIcon>,
    tracking: Cell<bool>,
    nc_tracking: Cell<bool>,
    high_surrogate: Cell<Option<u16>>,
    ime_area: Cell<Rect>,
    mode: Cell<Mode>,
    restore: Cell<Option<(WINDOWPLACEMENT, isize)>>,
    pub(crate) sync: Rc<FrameSync>,
    a11y: RefCell<Option<crate::uia::Access>>,
}

impl Win32Window {
    fn new(id: WindowId, hub: HWND, opens: Rc<OpenQueue>) -> Self {
        Self {
            id,
            hub,
            opens,
            hwnd: Cell::new(HWND::default()),
            redraw: Cell::new(true),
            size: Cell::new((0, 0)),
            dpi: Cell::new(96),
            cursor: Cell::new(CursorIcon::Default),
            tracking: Cell::new(false),
            nc_tracking: Cell::new(false),
            high_surrogate: Cell::new(None),
            ime_area: Cell::new(Rect::default()),
            mode: Cell::new(Mode::Normal),
            restore: Cell::new(None),
            sync: Rc::new(FrameSync::default()),
            a11y: RefCell::new(None),
        }
    }

    pub(crate) fn hwnd(&self) -> HWND {
        self.hwnd.get()
    }

    fn leave_mode(&self) {
        let Some((wp, style)) = self.restore.take() else { return };
        self.mode.set(Mode::Normal);
        let h = self.hwnd();
        unsafe {
            SetWindowLongPtrW(h, GWL_STYLE, style);
            let _ = SetWindowPos(h, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED | SWP_NOACTIVATE);
            let _ = SetWindowPlacement(h, &wp);
        }
    }

    fn enter_mode(&self, mode: Mode) {
        self.leave_mode();
        let h = self.hwnd();
        unsafe {
            let mut wp = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            let _ = GetWindowPlacement(h, &mut wp);
            let style = GetWindowLongPtrW(h, GWL_STYLE);
            self.restore.set(Some((wp, style)));
            self.mode.set(mode);
            if mode == Mode::Full {
                let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
                let _ = GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi);
                let r = mi.rcMonitor;
                SetWindowLongPtrW(h, GWL_STYLE, style & !(WS_OVERLAPPEDWINDOW.0 as isize));
                let _ = SetWindowPos(h, Some(HWND_TOP), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_FRAMECHANGED | SWP_NOOWNERZORDER);
                return;
            }
            if IsZoomed(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let mut r = RECT::default();
            let _ = GetWindowRect(h, &mut r);
            let sc = self.scale();
            let _ = SetWindowPos(h, Some(HWND_TOPMOST), r.left, r.top, (COMPACT.0 * sc) as i32, (COMPACT.1 * sc) as i32, SWP_NOOWNERZORDER);
        }
    }

    fn post(&self, msg: u32, wp: usize) {
        unsafe {
            let _ = PostMessageW(Some(self.hwnd()), msg, WPARAM(wp), LPARAM(0));
        }
    }
}

fn maximized(wp: &WINDOWPLACEMENT) -> bool {
    let cmd = SHOW_WINDOW_CMD(wp.showCmd as i32);
    cmd == SW_SHOWMAXIMIZED || (cmd == SW_SHOWMINIMIZED && wp.flags.contains(WPF_RESTORETOMAXIMIZED))
}

#[derive(Clone)]
pub struct Win32Waker {
    hwnd: isize,
    pending: Arc<AtomicBool>,
}

impl Waker for Win32Waker {
    fn wake(&self) {
        if !self.pending.swap(true, Ordering::AcqRel) && unsafe { PostMessageW(Some(HWND(self.hwnd as _)), WM_WAKE, WPARAM(0), LPARAM(0)).is_err() } {
            self.pending.store(false, Ordering::Release);
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

impl WindowFrame for Win32Window {
    fn id(&self) -> WindowId {
        self.id
    }

    fn size(&self) -> (u32, u32) {
        self.size.get()
    }

    fn scale(&self) -> f32 {
        self.dpi.get() as f32 / 96.0
    }

    fn request_redraw(&self) {
        self.redraw.set(true);
    }

    fn set_title(&self, title: &str) {
        let w = wide(title);
        unsafe {
            let _ = SetWindowTextW(self.hwnd(), PCWSTR(w.as_ptr()));
        }
    }

    fn set_cursor(&self, cursor: CursorIcon) {
        self.cursor.set(cursor);
        unsafe {
            SetCursor(Some(load_cursor(cursor)));
        }
    }

    fn set_ime_area(&self, area: Rect) {
        self.ime_area.set(area);
    }

    fn is_dark_mode(&self) -> bool {
        crate::dark_mode()
    }

    fn set_dark(&self, dark: bool) {
        apply_dark(self.hwnd(), dark);
    }

    fn set_timer(&self, ms: u32) {
        unsafe { SetTimer(Some(self.hwnd()), TIMER_ID, ms, None) };
    }

    fn to_screen(&self, x: f32, y: f32) -> (i32, i32) {
        let mut p = POINT { x: x as i32, y: y as i32 };
        unsafe {
            let _ = ClientToScreen(self.hwnd(), &mut p);
        }
        (p.x, p.y)
    }

    fn window_at(&self, x: f32, y: f32) -> Option<(WindowId, f32, f32)> {
        let (sx, sy) = self.to_screen(x, y);
        unsafe {
            let root = GetAncestor(WindowFromPoint(POINT { x: sx, y: sy }), GA_ROOT);
            let id = OPEN.with_borrow(|open| open.iter().find(|(h, _)| *h == root.0 as isize).map(|&(_, id)| id))?;
            let mut p = POINT { x: sx, y: sy };
            let _ = ScreenToClient(root, &mut p);
            Some((id, p.x as f32, p.y as f32))
        }
    }
}

impl WindowControls for Win32Window {
    fn activate(&self) {
        unsafe {
            if IsIconic(self.hwnd()).as_bool() {
                let _ = ShowWindow(self.hwnd(), SW_RESTORE);
            }
            let _ = SetForegroundWindow(self.hwnd());
        }
    }

    fn request_attention(&self) {
        let h = self.hwnd();
        if h.is_invalid() || unsafe { GetForegroundWindow() } == h {
            return;
        }
        let info = FLASHWINFO { cbSize: std::mem::size_of::<FLASHWINFO>() as u32, hwnd: h, dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG, uCount: 0, dwTimeout: 0 };
        unsafe {
            let _ = FlashWindowEx(&info);
        }
    }

    fn open_window(&self, opts: WindowOptions) {
        self.opens.pending.borrow_mut().push_back(opts);
        if !self.opens.posted.replace(true) {
            if let Err(e) = unsafe { PostMessageW(Some(self.hub), WM_OPEN_WINDOW, WPARAM(0), LPARAM(0)) } {
                self.opens.posted.set(false);
                tracing::error!("cannot post window request: {e}");
            }
        }
    }

    fn minimize(&self) {
        self.post(WM_SYSCOMMAND, SC_MINIMIZE as usize);
    }

    fn toggle_maximize(&self) {
        if self.mode.get() != Mode::Normal {
            return self.leave_mode();
        }
        let cmd = if self.is_maximized() { SC_RESTORE } else { SC_MAXIMIZE };
        self.post(WM_SYSCOMMAND, cmd as usize);
    }

    fn is_maximized(&self) -> bool {
        unsafe { IsZoomed(self.hwnd()).as_bool() }
    }

    fn close(&self) {
        self.post(WM_DESTROY_REQUEST, 0);
    }

    fn placement(&self) -> Placement {
        let mut wp = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        match self.restore.get() {
            Some((saved, _)) => wp = saved,
            None => unsafe {
                let _ = GetWindowPlacement(self.hwnd(), &mut wp);
            },
        }
        let r = wp.rcNormalPosition;
        Placement { x: r.left, y: r.top, width: r.right - r.left, height: r.bottom - r.top, maximized: maximized(&wp) }
    }

    fn toggle_fullscreen(&self) {
        if self.mode.get() == Mode::Full {
            self.leave_mode();
        } else {
            self.enter_mode(Mode::Full);
        }
    }

    fn set_compact(&self, on: Option<bool>) {
        let compact = self.mode.get() == Mode::Compact;
        match on.unwrap_or(!compact) {
            true if !compact => self.enter_mode(Mode::Compact),
            false if compact => self.leave_mode(),
            _ => {}
        }
    }
}

impl WindowTransfer for Win32Window {
    fn clipboard_text(&self) -> Option<String> {
        unsafe {
            crate::clipboard::open(Some(self.hwnd())).ok()?;
            let text = (|| {
                let h = GetClipboardData(CF_UNICODETEXT.0 as u32).ok()?;
                let units = GlobalSize(HGLOBAL(h.0)) / 2;
                let p = GlobalLock(HGLOBAL(h.0)) as *const u16;
                if p.is_null() {
                    return None;
                }
                let all = std::slice::from_raw_parts(p, units);
                let n = all.iter().position(|&c| c == 0).unwrap_or(units);
                let s = String::from_utf16_lossy(&all[..n]);
                let _ = GlobalUnlock(HGLOBAL(h.0));
                Some(s)
            })();
            let _ = CloseClipboard();
            text
        }
    }

    fn set_clipboard_text(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        let w = wide(text);
        unsafe {
            if crate::clipboard::open(Some(self.hwnd())).is_err() {
                return;
            }
            let _ = EmptyClipboard();
            if let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2) {
                let h = Owned::new(h);
                let p = GlobalLock(*h) as *mut u16;
                if !p.is_null() {
                    std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                    let _ = GlobalUnlock(*h);
                    crate::clipboard::put_global(CF_UNICODETEXT.0 as u32, h);
                }
            }
            let _ = CloseClipboard();
        }
    }

    fn set_clipboard_image(&self, image: &Bitmap) {
        if !crate::clipboard::write_image(self.hwnd(), image) {
            tracing::info!("cannot put the image on the clipboard");
        }
    }

    fn set_clipboard_files(&self, paths: &[FsPath], cut: bool) {
        if cut && !paths.is_empty() && paths.iter().all(crate::context_menu::is_recycled) {
            return crate::context_menu::request(self.hwnd(), ShellUi::Verb(paths.to_vec(), c"cut"));
        }
        crate::clipboard::write_files(self.hwnd(), paths, cut);
    }

    fn start_drag(&self, paths: Vec<FsPath>) {
        crate::context_menu::request(self.hwnd(), ShellUi::Drag(paths));
    }
}

impl WindowShell for Win32Window {
    fn set_taskbar_progress(&self, progress: Option<(u32, bool)>) {
        let h = self.hwnd();
        if h.is_invalid() {
            return;
        }
        let Some(list) = TASKBAR.with(|t| t.get_or_init(taskbar_list).clone()) else { return };
        unsafe {
            match progress {
                Some((percent, waiting)) => {
                    let _ = list.SetProgressState(h, if waiting { TBPF_PAUSED } else { TBPF_NORMAL });
                    let _ = list.SetProgressValue(h, u64::from(percent), 100);
                }
                None => {
                    let _ = list.SetProgressState(h, TBPF_NOPROGRESS);
                }
            }
        }
    }

    fn notify(&self, text: &str) {
        crate::toast::notify(self.hwnd(), text);
    }

    fn set_folder(&self, folder: Option<&FsPath>) {
        crate::shellwin::show(self.hwnd(), self.id, folder);
    }

    fn set_selection(&self, selection: &dyn Fn() -> flit_platform::SelectionSource) -> bool {
        crate::shellwin::select(self.hwnd(), selection)
    }

    fn shell_menu(&self, menu: ShellMenu) {
        crate::context_menu::request(self.hwnd(), ShellUi::Menu(menu));
    }

    fn share(&self, paths: Vec<FsPath>) {
        crate::context_menu::request(self.hwnd(), ShellUi::Verb(paths, crate::context_menu::SHARE_VERB));
    }

    fn set_volume_label(&self, drive: FsPath, label: String) {
        crate::context_menu::request(self.hwnd(), ShellUi::Label(drive, label));
    }

    fn palette_shell(&self, ticket: u64, menu: ShellMenu) {
        crate::context_menu::request(self.hwnd(), ShellUi::Palette(ticket, menu));
    }

    fn palette_shell_pick(&self, ticket: u64, command: Option<u32>) {
        crate::context_menu::request(self.hwnd(), ShellUi::PalettePick(ticket, command));
    }

    fn shell_pick(&self, cmd: Option<u32>) {
        crate::context_menu::pick_now(self.hwnd(), cmd);
    }

    fn shell_prefetch(&self, menu: Option<ShellMenu>) {
        crate::context_menu::prefetch(self.hwnd(), menu);
    }

    fn shell_warm(&self, menus: Vec<ShellMenu>) {
        crate::context_menu::warm_up(menus);
    }

    fn properties(&self, paths: Vec<FsPath>) {
        crate::context_menu::request(self.hwnd(), ShellUi::Properties(paths));
    }

    fn host(&self, cmd: HostCmd) {
        crate::prevhost::command(self.hwnd(), cmd);
    }
}

impl Window for Win32Window {}

pub(crate) fn fit_rect(r: RECT, area: RECT) -> RECT {
    let w = (r.right - r.left).clamp(0, (area.right - area.left).max(0));
    let h = (r.bottom - r.top).clamp(0, (area.bottom - area.top).max(0));
    let left = r.left.clamp(area.left, area.right - w);
    let top = r.top.clamp(area.top, area.bottom - h);
    RECT { left, top, right: left + w, bottom: top + h }
}

fn within_monitor(r: RECT, whole: bool) -> RECT {
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let monitor = unsafe { MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST) };
    if !unsafe { GetMonitorInfoW(monitor, &mut mi) }.as_bool() {
        return r;
    }
    fit_rect(r, if whole { mi.rcMonitor } else { mi.rcWork })
}

pub(crate) fn high_contrast() -> Option<SystemColors> {
    if crate::d3d::capture_path().is_some() && std::env::var_os("FLIT_CAPTURE_CONTRAST").is_some() {
        return Some(CONTRAST_PREVIEW);
    }
    let mut hc = HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
    unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, hc.cbSize, Some(&mut hc as *mut HIGHCONTRASTW as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) }.ok()?;
    if !hc.dwFlags.contains(HCF_HIGHCONTRASTON) {
        return None;
    }
    let c = |i: SYS_COLOR_INDEX| Color(unsafe { GetSysColor(i) } | 0xFF00_0000);
    Some(SystemColors { window: c(COLOR_WINDOW), window_text: c(COLOR_WINDOWTEXT), highlight: c(COLOR_HIGHLIGHT), highlight_text: c(COLOR_HIGHLIGHTTEXT), hotlight: c(COLOR_HOTLIGHT), gray_text: c(COLOR_GRAYTEXT), btn_face: c(COLOR_BTNFACE) })
}

fn clipboard_has_text() -> bool {
    unsafe { IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT.0)) }.is_ok()
}

fn mouse_setting(wp: WPARAM) -> bool {
    [SPI_SETWHEELSCROLLLINES, SPI_SETDOUBLECLICKTIME].iter().any(|a| a.0 as usize == wp.0)
}

fn system_accent() -> Option<flit_core::theme::Accent> {
    let mut data = [0u8; 32];
    let mut size = data.len() as u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent"), w!("AccentPalette"), RRF_RT_REG_BINARY, None, Some(data.as_mut_ptr().cast()), Some(&mut size)) }.ok().ok()?;
    flit_core::theme::Accent::from_windows_palette(data.get(..size as usize)?)
}

fn text_scale() -> f32 {
    let mut percent = 100u32;
    let mut size = 4u32;
    let read = unsafe { RegGetValueW(HKEY_CURRENT_USER, w!(r"Software\Microsoft\Accessibility"), w!("TextScaleFactor"), RRF_RT_REG_DWORD, None, Some((&mut percent as *mut u32).cast()), Some(&mut size)) };
    if read.is_ok() {
        percent as f32 / 100.0
    } else {
        1.0
    }
}

fn client_area_animation() -> bool {
    let mut on = BOOL(1);
    unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut BOOL as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) }.ok().is_none_or(|_| on.as_bool())
}

fn load_cursor(c: CursorIcon) -> HCURSOR {
    let id = match c {
        CursorIcon::Default => IDC_ARROW,
        CursorIcon::Text => IDC_IBEAM,
        CursorIcon::Hand => IDC_HAND,
        CursorIcon::ResizeHorizontal => IDC_SIZEWE,
        CursorIcon::ResizeVertical | CursorIcon::Scroll => IDC_SIZENS,
    };
    unsafe { LoadCursorW(None, id).unwrap_or_default() }
}

fn cloak(hwnd: HWND, on: bool) {
    let v = BOOL::from(on);
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CLOAK, &v as *const BOOL as _, 4);
    }
}

pub(crate) fn apply_dark(hwnd: HWND, dark: bool) {
    let v = BOOL::from(dark);
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &v as *const BOOL as _, 4);
    }
}

pub(crate) struct Node<H> {
    window: Win32Window,
    queue: RefCell<VecDeque<Event>>,
    ready: Cell<bool>,
    shared: *const Shared<H>,
}

type WindowNodes<H> = Rc<Vec<Rc<Node<H>>>>;

struct Shared<H> {
    class: windows::core::HSTRING,
    handler: RefCell<H>,
    opens: Rc<OpenQueue>,
    nodes: RefCell<WindowNodes<H>>,
    dead: RefCell<Vec<Rc<Node<H>>>>,
    woken: Cell<bool>,
    quit_requested: Cell<bool>,
    next_id: Cell<WindowId>,
    hinst: HINSTANCE,
    hub: HWND,
    wake_pending: Arc<AtomicBool>,
    tray: Option<(crate::tray::Icon, flit_platform::tray::Tray)>,
}

impl<H: WindowHandler<Win32>> Node<H> {
    fn shared(&self) -> &Shared<H> {
        unsafe { &*self.shared }
    }

    fn send(&self, ev: Event) {
        self.queue.borrow_mut().push_back(ev);
        self.shared().flush();
    }

    fn hit_test(&self, x: f32, y: f32) -> HitArea {
        if !self.ready.get() {
            return HitArea::Client;
        }
        self.shared().handler.try_borrow_mut().map_or(HitArea::Client, |mut h| h.hit_test(&self.window, x, y))
    }

    fn drag(&self, ev: DragEvent) -> DropReply {
        if !self.ready.get() {
            return DropReply::default();
        }
        let sh = self.shared();
        let reply = sh.handler.try_borrow_mut().map_or_else(|_| DropReply::default(), |mut h| h.drag(&self.window, ev));
        sh.flush();
        if self.window.redraw.get() {
            self.redraw_now();
        }
        reply
    }

    fn sync_a11y(&self, h: &mut H) {
        let access = self.window.a11y.borrow();
        let Some(acc) = access.as_ref() else { return };
        if unsafe { UiaClientsAreListening() }.as_bool() {
            if let Some(tree) = h.accessibility(&self.window) {
                acc.update(tree);
            }
        }
    }

    fn root_provider(&self, hwnd: HWND) -> IRawElementProviderSimple {
        let tree = if self.ready.get() { self.shared().handler.try_borrow_mut().ok().and_then(|mut h| h.accessibility(&self.window)) } else { None };
        if let Some(acc) = self.window.a11y.borrow().as_ref() {
            if let Some(tree) = tree {
                acc.update(tree);
            }
            return acc.root.clone();
        }
        let first = crate::uia::Access::new(hwnd, tree.unwrap_or_else(|| Tree::new(String::new(), Rect::default())));
        let root = first.root.clone();
        *self.window.a11y.borrow_mut() = Some(first);
        root
    }

    fn redraw_now(&self) {
        let sh = self.shared();
        match sh.handler.try_borrow_mut() {
            Ok(mut h) if self.ready.get() => {
                self.window.redraw.set(false);
                h.redraw(&self.window);
                self.sync_a11y(&mut *h);
            }
            _ => self.window.redraw.set(true),
        }
        sh.flush();
    }
}

impl<H: WindowHandler<Win32>> Shared<H> {
    fn nodes(&self) -> WindowNodes<H> {
        self.nodes.borrow().clone()
    }

    fn flush(&self) {
        let Ok(mut h) = self.handler.try_borrow_mut() else { return };
        loop {
            let dead = std::mem::take(&mut *self.dead.borrow_mut());
            for n in &dead {
                h.destroyed(&n.window);
            }
            if self.quit_requested.replace(false) {
                h.quit();
            }
            if self.woken.replace(false) {
                for n in self.nodes().iter() {
                    h.woken(&n.window);
                }
            }
            let mut idle = dead.is_empty();
            for n in self.nodes().iter() {
                loop {
                    let next = n.queue.borrow_mut().pop_front();
                    let Some(ev) = next else { break };
                    idle = false;
                    h.event(&n.window, ev);
                }
            }
            if idle && !self.quit_requested.get() && !self.woken.get() && self.dead.borrow().is_empty() {
                break;
            }
        }
    }

    fn drain_opens(&self) {
        self.drain_opens_with(|opts| {
            if let Err(e) = unsafe { self.open(opts) } {
                tracing::error!("cannot open window: {e}");
            }
        });
    }

    fn drain_opens_with(&self, mut open: impl FnMut(WindowOptions)) {
        if self.opens.posted.get() || self.opens.pending.borrow().is_empty() || self.handler.try_borrow_mut().is_err() || self.opens.draining.replace(true) {
            return;
        }
        while !self.opens.posted.get() {
            let Some(opts) = self.opens.pending.borrow_mut().pop_front() else { break };
            open(opts);
        }
        self.opens.draining.set(false);
    }

    unsafe fn open(&self, opts: WindowOptions) -> Result<(), PlatformError> {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        let node = Rc::new(Node { window: Win32Window::new(id, self.hub, self.opens.clone()), queue: RefCell::default(), ready: Cell::new(false), shared: self });
        let sys = GetDpiForSystem() as f32 / 96.0;
        let title = wide(&opts.title);
        let hidden = crate::d3d::hidden();
        let (ex, at) = if hidden { (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, -32000) } else { (WS_EX_APPWINDOW, CW_USEDEFAULT) };
        let wanted = std::env::var("FLIT_CAPTURE_SIZE").ok().filter(|_| hidden).and_then(|v| v.split_once(',').and_then(|(w, h)| Some((w.trim().parse::<f32>().ok()?, h.trim().parse::<f32>().ok()?))));
        let (width, height) = wanted.unwrap_or((1100.0, 720.0));
        let hwnd = CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP | ex, &self.class, PCWSTR(title.as_ptr()), WS_OVERLAPPEDWINDOW, at, at, (width * sys) as i32, (height * sys) as i32, None, None, Some(self.hinst), Some(Rc::as_ptr(&node) as *const _)).map_err(err)?;
        OPEN.with_borrow_mut(|open| open.push((hwnd.0 as isize, id)));
        let mut maximized = false;
        if let Some(p) = opts.placement.filter(|p| !hidden && p.width > 100 && p.height > 100) {
            let saved = RECT { left: p.x, top: p.y, right: p.x + p.width, bottom: p.y + p.height };
            let room = within_monitor(saved, false);
            let wp = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, showCmd: SW_HIDE.0 as u32, rcNormalPosition: RECT { right: saved.left + (room.right - room.left), bottom: saved.top + (room.bottom - room.top), ..saved }, ..Default::default() };
            let _ = SetWindowPlacement(hwnd, &wp);
            maximized = p.maximized;
        }
        node.window.dpi.set(GetDpiForWindow(hwnd));
        apply_dark(hwnd, opts.dark);
        let isolated = flit_platform::isolated_gui_test();
        if !isolated {
            let _ = AddClipboardFormatListener(hwnd);
            crate::context_menu::prewarm();
        }
        let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        update_size(&node.window);
        Rc::make_mut(&mut self.nodes.borrow_mut()).push(node.clone());
        if let Ok(mut h) = self.handler.try_borrow_mut() {
            h.created(&node.window);
        }
        if let Some(colors) = high_contrast() {
            node.queue.borrow_mut().push_back(Event::Contrast(Some(colors)));
        }
        node.queue.borrow_mut().push_back(Event::Animations(client_area_animation()));
        node.queue.borrow_mut().push_back(Event::Accent(system_accent()));
        node.queue.borrow_mut().push_back(Event::TextScale(text_scale()));
        if !isolated {
            node.queue.borrow_mut().push_back(Event::ClipboardText(clipboard_has_text()));
        }
        let tabs = if hidden { std::env::var("FLIT_CAPTURE_TABS").ok().and_then(|v| v.parse().ok()).unwrap_or(0) } else { 0 };
        for _ in 0..tabs {
            node.queue.borrow_mut().push_back(Event::Key { key: Key::Tab, mods: Mods::default(), pressed: true });
        }
        node.ready.set(true);
        self.flush();
        node.redraw_now();
        if hidden {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            if std::env::var_os("FLIT_CAPTURE_SETTINGS").is_some() {
                node.send(Event::Key { key: Key::Char(','), mods: Mods { ctrl: true, ..Mods::default() }, pressed: true });
                node.redraw_now();
                node.queue.borrow_mut().extend(std::env::var("FLIT_CAPTURE_TYPE").unwrap_or_default().chars().map(Event::Char));
            }
            if let Ok(keys) = std::env::var("FLIT_CAPTURE_KEYS") {
                node.queue.borrow_mut().extend(capture_keys(&keys));
                if std::env::var_os("FLIT_CAPTURE_SETTINGS").is_none() {
                    node.queue.borrow_mut().extend(std::env::var("FLIT_CAPTURE_TYPE").unwrap_or_default().chars().map(Event::Char));
                }
                self.woken.set(true);
            }
            match std::env::var("FLIT_CAPTURE_POINTER_MS").ok().and_then(|v| v.parse().ok()) {
                Some(ms) => {
                    SetTimer(Some(hwnd), CAPTURE_TIMER_ID, ms, None);
                }
                None => {
                    capture_pointer(&mut node.queue.borrow_mut());
                    self.woken.set(true);
                }
            }
            if let Ok(text) = std::env::var("FLIT_CAPTURE_ADDRESS") {
                node.send(Event::Key { key: Key::Char('L'), mods: Mods { ctrl: true, ..Mods::default() }, pressed: true });
                node.redraw_now();
                node.queue.borrow_mut().extend(text.chars().map(Event::Char));
                self.woken.set(true);
            }
            if std::env::var_os("FLIT_CAPTURE_SPLIT").is_some() {
                let ctrl = Mods { ctrl: true, ..Mods::default() };
                node.queue.borrow_mut().extend([Event::Key { key: Key::Char('S'), mods: Mods { shift: true, ..ctrl }, pressed: true }, Event::Key { key: Key::Char('S'), mods: ctrl, pressed: true }]);
                self.woken.set(true);
            }
            let ups: usize = std::env::var("FLIT_CAPTURE_UP").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
            if ups > 0 {
                node.queue.borrow_mut().extend(std::iter::repeat_n(Event::Key { key: Key::Up, mods: Mods { alt: true, ..Mods::default() }, pressed: true }, ups));
                self.woken.set(true);
            }
            if std::env::var_os("FLIT_CAPTURE_PROPERTIES").is_some() {
                let mut q = node.queue.borrow_mut();
                q.push_back(Event::Key { key: Key::Down, mods: Mods::default(), pressed: true });
                q.push_back(Event::Key { key: Key::Enter, mods: Mods { alt: true, shift: true, ..Mods::default() }, pressed: true });
                self.woken.set(true);
            }
        } else {
            cloak(hwnd, true);
            let _ = ShowWindow(hwnd, if maximized { SW_SHOWMAXIMIZED } else { SW_SHOW });
            update_size(&node.window);
            self.flush();
            node.redraw_now();
            cloak(hwnd, false);
        }
        crate::dragdrop::register(hwnd, Rc::as_ptr(&node) as *const (), drag_thunk::<H>);
        Ok(())
    }

    fn destroyed(&self, hwnd: HWND) {
        let mut nodes = self.nodes.borrow_mut();
        if let Some(i) = nodes.iter().position(|n| n.window.hwnd() == hwnd) {
            self.dead.borrow_mut().push(Rc::make_mut(&mut nodes).remove(i));
        }
        drop(nodes);
        self.flush();
    }
}

pub(crate) unsafe fn register_class(wc: &WNDCLASSEXW) -> windows::core::Result<()> {
    if RegisterClassExW(wc) != 0 {
        return Ok(());
    }
    let error = windows::core::Error::from_thread();
    if error.code() == windows::Win32::Foundation::ERROR_CLASS_ALREADY_EXISTS.to_hresult() {
        let mut current = WNDCLASSEXW { cbSize: wc.cbSize, ..Default::default() };
        GetClassInfoExW(Some(wc.hInstance), wc.lpszClassName, &mut current)?;
        if current.lpfnWndProc.zip(wc.lpfnWndProc).is_some_and(|(a, b)| std::ptr::fn_addr_eq(a, b)) {
            return Ok(());
        }
    }
    Err(error)
}
const HUB_CLASS: PCWSTR = w!("FlitHub");

type HubDispatch = unsafe fn(*const (), u32, WPARAM, LPARAM) -> bool;

thread_local! {
    static HUB: Cell<Option<(*const (), HubDispatch)>> = const { Cell::new(None) };
    static DEFERRED_WAKE: Cell<Option<HWND>> = const { Cell::new(None) };
    static HUB_QUIT: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "system" fn hub_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match HUB.get() {
        Some((ctx, dispatch)) if dispatch(ctx, msg, wp, lp) => LRESULT(0),
        None if msg == WM_WAKE => {
            DEFERRED_WAKE.set(Some(hwnd));
            LRESULT(0)
        }
        None if msg == WM_OPEN_WINDOW => LRESULT(0),
        None if msg == WM_CLOSE => {
            HUB_QUIT.set(true);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn hub_dispatch<H: WindowHandler<Win32>>(ctx: *const (), msg: u32, wp: WPARAM, lp: LPARAM) -> bool {
    let sh = &*(ctx as *const Shared<H>);
    if msg == WM_CLOSE {
        sh.quit_requested.set(true);
        sh.woken.set(true);
        sh.flush();
        return true;
    }
    if msg == WM_WAKE {
        sh.wake_pending.store(false, Ordering::Release);
        sh.woken.set(true);
        sh.flush();
        return true;
    }
    if let Some((icon, tray)) = &sh.tray {
        if msg == crate::tray::CALLBACK {
            icon.message(tray, wp, lp);
            return true;
        }
        if msg == WM_TIMER && wp.0 == crate::tray::RETRY_TIMER {
            icon.refresh(tray, crate::tray::Refresh::Timer);
            return true;
        }
        let created = icon.taskbar_created != 0 && msg == icon.taskbar_created;
        if created {
            icon.refresh(tray, crate::tray::Refresh::Taskbar);
            return true;
        }
        if matches!(msg, WM_SETTINGCHANGE | WM_THEMECHANGED | WM_SYSCOLORCHANGE) {
            icon.refresh(tray, crate::tray::Refresh::Theme);
            return true;
        }
    }
    if msg == WM_ENDSESSION && wp.0 != 0 && sh.nodes.borrow().is_empty() {
        if let Ok(mut h) = sh.handler.try_borrow_mut() {
            h.session_ending_without_windows();
        }
        return true;
    }
    if msg != WM_OPEN_WINDOW {
        return false;
    }
    sh.opens.posted.set(false);
    sh.drain_opens();
    true
}

pub struct Win32 {
    hinst: HINSTANCE,
    hub: HWND,
    wake_pending: Arc<AtomicBool>,
}

impl WindowSystem for Win32 {
    type Window = Win32Window;
    type Waker = Win32Waker;

    fn new() -> Result<Self, PlatformError> {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let hinst: HINSTANCE = GetModuleHandleW(None).map_err(err)?.into();
            let wc = WNDCLASSEXW { cbSize: size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(hub_proc), hInstance: hinst, lpszClassName: HUB_CLASS, ..Default::default() };
            register_class(&wc).map_err(err)?;
            let hub = CreateWindowExW(WS_EX_TOOLWINDOW, HUB_CLASS, PCWSTR::null(), WS_POPUP, 0, 0, 0, 0, None, None, Some(hinst), None).map_err(err)?;
            Ok(Self { hinst, hub, wake_pending: Arc::new(AtomicBool::new(false)) })
        }
    }

    fn waker(&self) -> Win32Waker {
        Win32Waker { hwnd: self.hub.0 as isize, pending: self.wake_pending.clone() }
    }

    fn run<H: WindowHandler<Self>>(self, first: Option<WindowOptions>, tray: Option<flit_platform::tray::Tray>, handler: H) -> Result<(), PlatformError> {
        let _ole = crate::apartment::OleGuard;
        unsafe {
            let class = windows::core::HSTRING::from(format!("FlitWindow.{:p}", wndproc::<H> as *const ()));
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS,
                lpfnWndProc: Some(wndproc::<H>),
                hInstance: self.hinst,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hIcon: LoadIconW(Some(self.hinst), PCWSTR(1 as _)).unwrap_or_default(),
                lpszClassName: PCWSTR(class.as_ptr()),
                ..Default::default()
            };
            register_class(&wc).map_err(err)?;
            let shared = Shared {
                class,
                handler: RefCell::new(handler),
                opens: Rc::default(),
                nodes: RefCell::default(),
                dead: RefCell::default(),
                woken: Cell::new(false),
                quit_requested: Cell::new(HUB_QUIT.replace(false)),
                next_id: Cell::new(1),
                hinst: self.hinst,
                hub: self.hub,
                wake_pending: self.wake_pending.clone(),
                tray: tray.map(|tray| (crate::tray::Icon::new(self.hub), tray)),
            };
            HUB.set(Some((&shared as *const Shared<H> as *const (), hub_dispatch::<H> as HubDispatch)));
            if shared.quit_requested.get() && first.is_none() {
                shared.flush();
            }
            if let Some((icon, tray)) = &shared.tray {
                icon.refresh(tray, crate::tray::Refresh::Normal);
            }
            let result = first.map_or(Ok(()), |opts| shared.open(opts)).and_then(|()| message_loop(&shared));
            HUB.set(None);
            for n in shared.nodes().iter() {
                SetWindowLongPtrW(n.window.hwnd(), GWLP_USERDATA, 0);
            }
            drop(shared);
            let _ = DestroyWindow(self.hub);
            result
        }
    }
}

unsafe fn drag_thunk<H: WindowHandler<Win32>>(node: *const (), ev: DragEvent) -> DropReply {
    (*(node as *const Node<H>)).drag(ev)
}

unsafe fn update_size(w: &Win32Window) -> bool {
    let mut rc = RECT::default();
    let _ = GetClientRect(w.hwnd(), &mut rc);
    let size = ((rc.right - rc.left).max(0) as u32, (rc.bottom - rc.top).max(0) as u32);
    let changed = size != w.size.get();
    w.size.set(size);
    changed
}

unsafe fn pump(msg: &mut MSG) -> bool {
    while PeekMessageW(msg, None, 0, 0, PM_REMOVE).as_bool() {
        if msg.message == WM_QUIT {
            return false;
        }
        let _ = TranslateMessage(msg);
        DispatchMessageW(msg);
    }
    true
}

unsafe fn message_loop<H: WindowHandler<Win32>>(sh: &Shared<H>) -> Result<(), PlatformError> {
    if DEFERRED_WAKE.take() == Some(sh.hub) {
        PostMessageW(Some(sh.hub), WM_WAKE, WPARAM(0), LPARAM(0)).map_err(err)?;
    }
    let mut msg = MSG::default();
    let mut dirty = Vec::new();
    let mut handles = Vec::new();
    loop {
        dirty.clear();
        handles.clear();
        if !pump(&mut msg) && sh.nodes().is_empty() {
            return Ok(());
        }
        sh.drain_opens();
        if let Some((icon, tray)) = &sh.tray {
            icon.refresh(tray, crate::tray::Refresh::Normal);
        }
        if sh.nodes.borrow().is_empty() {
            let idle = sh.handler.borrow_mut().idle();
            match idle {
                flit_platform::Idle::Exit => return Ok(()),
                flit_platform::Idle::Wait => {}
                flit_platform::Idle::Open(opts) => sh.open(opts)?,
            }
        }
        for n in sh.nodes.borrow().iter().filter(|n| n.window.redraw.get()) {
            let handle = n.window.sync.waitable.get();
            let index = (!handle.is_invalid()).then(|| {
                handles.push(handle);
                handles.len() - 1
            });
            dirty.push((n.clone(), index));
        }
        if dirty.is_empty() {
            let _ = WaitMessage();
            continue;
        }
        if !handles.is_empty() {
            let r = MsgWaitForMultipleObjectsEx(Some(&handles), 1000, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            let k = r.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
            if k == handles.len() {
                continue;
            }
            for (n, index) in &dirty {
                if index.is_some_and(|i| i == k || WaitForSingleObjectEx(handles[i], 0, false) == WAIT_OBJECT_0) {
                    n.window.sync.waited.set(true);
                }
            }
            if !pump(&mut msg) && sh.nodes().is_empty() {
                return Ok(());
            }
        }
        for (n, _) in &dirty {
            let s = &n.window.sync;
            if n.window.redraw.get() && (s.waited.get() || s.waitable.get().is_invalid()) {
                n.redraw_now();
            }
        }
    }
}

mod messages;

pub(crate) fn preedit_from_utf16(units: &[u16], cursor: i32) -> Preedit {
    let text = String::from_utf16_lossy(units);
    let cursor = usize::try_from(cursor).ok().filter(|&c| c <= units.len()).map(|c| String::from_utf16_lossy(&units[..c]).len());
    Preedit::new(text, cursor)
}

unsafe extern "system" fn wndproc<H: WindowHandler<Win32>>(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lp.0 as *const CREATESTRUCTW);
        let state = cs.lpCreateParams as *const Node<H>;
        (*state).window.hwnd.set(hwnd);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize);
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Node<H>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    if msg == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    Rc::increment_strong_count(ptr);
    let node = Rc::from_raw(ptr);
    match messages::handle(&node, hwnd, msg, wp, lp) {
        Some(r) => r,
        None => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
#[path = "../test/window.rs"]
mod tests;
