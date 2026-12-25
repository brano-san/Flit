use flit_core::preview::{HostCmd, HostEvent, Hosted, MediaCmd};
use flit_core::render::Rect;
use flit_core::provider::FileOp;
use flit_core::FsPath;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::core::{w, Interface, Owned, BSTR, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, RPC_E_CALL_CANCELED, WPARAM};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::Com::{CoCancelCall, CoEnableCallCancellation};
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect, HDC, HGDIOBJ};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSIDFromString, CoCreateInstance, CLSCTX_LOCAL_SERVER, STGM_READ, STGM_SHARE_DENY_NONE};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::PropertiesSystem::{IInitializeWithFile, IInitializeWithStream};
use windows::Win32::UI::Shell::{IInitializeWithItem, IPreviewHandler, IPreviewHandlerVisuals, IShellItem, SHCreateItemFromParsingName, SHCreateStreamOnFileEx};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::implement;

pub(crate) const WM_HOSTED: u32 = WM_APP + 0x41;
const WM_JOB: u32 = WM_APP + 1;
const POLL_MS: u32 = 250;
const RELEASE_WAIT: Duration = Duration::from_secs(2);
const HOST_CLASS: PCWSTR = w!("FlitPreviewHost");
const WORKER_CLASS: PCWSTR = w!("FlitPreviewWorker");
const STAGE_WAIT: Duration = Duration::from_secs(6);
const SILENT_LIMIT: Duration = Duration::from_secs(5);
const CALL_LIMIT: Duration = Duration::from_secs(10);
const WATCH_EVERY: Duration = Duration::from_millis(250);
const ANSWER_MS: u32 = 200;
const UNLOAD_WAIT: Duration = Duration::from_secs(2);
const HIDDEN_LIMIT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct Registration {
    hwnd: isize,
    id: u64,
}

struct Inbox {
    owner: Registration,
    events: Vec<HostEvent>,
}

enum Job {
    Show { parent: Registration, host: isize, gen: u64, what: Hosted, path: FsPath, volume: f32, bg: u32 },
    Place { parent: Registration },
    Media { parent: Registration, cmd: MediaCmd },
    Close { parent: Registration },
    Release { paths: Vec<FsPath>, ticket: u64 },
    Silent { parent: Registration, gen: u64, clsid: String, ended: bool },
    Reopen { parent: Registration, gen: u64 },
}

struct Session {
    host: HWND,
    gen: u64,
    path: FsPath,
    bg: u32,
    content: Content,
    shown: (f64, f64, bool),
}

enum Content {
    Handler(Handler),
    Media(Player),
}

struct Handler {
    preview: IPreviewHandler,
    stage: HWND,
    clsid: String,
}

enum OpenError {
    Failed(windows::core::Error),
    Silent,
}

#[derive(Clone, Copy, Default)]
struct Cut {
    placed: Option<Rect>,
    hole: Option<Rect>,
}

struct Watched {
    parent: Registration,
    gen: u64,
    host: isize,
    clsid: String,
    silent_since: Option<Instant>,
    hidden_since: Option<Instant>,
    reported: bool,
}

static EVENTS: LazyLock<Mutex<HashMap<isize, Inbox>>> = LazyLock::new(Default::default);
static QUEUE: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());
static WORKER: OnceLock<isize> = OnceLock::new();
static WORKER_THREAD: AtomicU32 = AtomicU32::new(0);
static TICKETS: AtomicU64 = AtomicU64::new(0);
static RELEASED: Mutex<u64> = Mutex::new(0);
static SETTLED: Condvar = Condvar::new();
static WATCHED: Mutex<Vec<Watched>> = Mutex::new(Vec::new());
static CALL: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
static WATCHDOG: OnceLock<std::thread::Thread> = OnceLock::new();

thread_local! {
    static HOSTS: RefCell<HashMap<isize, (HWND, Registration)>> = RefCell::default();
    static SESSIONS: RefCell<HashMap<Registration, Session>> = RefCell::default();
    static CUTS: RefCell<HashMap<isize, Cut>> = RefCell::default();
    static BUSY: Cell<bool> = const { Cell::new(false) };
    static MF: Cell<bool> = const { Cell::new(false) };
}

fn listen(hwnd: isize) -> Registration {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut events = EVENTS.lock().unwrap_or_else(|e| e.into_inner());
    events.entry(hwnd).or_insert_with(|| Inbox { owner: Registration { hwnd, id: NEXT.fetch_add(1, Ordering::Relaxed) }, events: Vec::new() }).owner
}

fn post(parent: Registration, ev: HostEvent) {
    {
        let mut events = EVENTS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(inbox) = events.get_mut(&parent.hwnd).filter(|inbox| inbox.owner == parent) else { return };
        inbox.events.push(ev);
    }
    unsafe {
        let _ = PostMessageW(Some(HWND(parent.hwnd as _)), WM_HOSTED, WPARAM(0), LPARAM(0));
    }
}

pub(crate) fn take(parent: HWND) -> Vec<HostEvent> {
    EVENTS.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&(parent.0 as isize)).map(|inbox| std::mem::take(&mut inbox.events)).unwrap_or_default()
}

fn send(job: Job) {
    let hwnd = *WORKER.get_or_init(start);
    if hwnd == 0 {
        return;
    }
    QUEUE.lock().unwrap_or_else(|e| e.into_inner()).push_back(job);
    unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as _)), WM_JOB, WPARAM(0), LPARAM(0));
    }
}

pub(crate) fn releasing(op: &FileOp) -> Vec<FsPath> {
    match op {
        FileOp::Trash(items) | FileOp::Delete(items) | FileOp::Flatten(items) => items.clone(),
        FileOp::Move { items, .. } => items.clone(),
        FileOp::Rename { item, .. } => vec![item.clone()],
        FileOp::MoveTo(pairs) | FileOp::Restore(pairs) | FileOp::Purge(pairs) => pairs.iter().map(|(from, _)| from.clone()).collect(),
        FileOp::Dedup { keep, candidates, .. } => std::iter::once(keep).chain(candidates).cloned().collect(),
        FileOp::RestoreDedup { keep, backups } => std::iter::once(keep).chain(backups.iter().map(|backup| &backup.target)).cloned().collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn touches(paths: &[FsPath], shown: &FsPath) -> bool {
    let s = shown.as_bytes();
    paths.iter().any(|p| {
        let p = p.as_bytes();
        s.len() >= p.len() && s[..p.len()].eq_ignore_ascii_case(p) && (s.len() == p.len() || s[p.len()] == b'\\' || p.ends_with(b"\\"))
    })
}

pub(crate) fn release(paths: Vec<FsPath>) {
    if paths.is_empty() || WORKER.get().is_none_or(|&w| w == 0) {
        return;
    }
    let ticket = TICKETS.fetch_add(1, Ordering::AcqRel) + 1;
    send(Job::Release { paths, ticket });
    let done = RELEASED.lock().unwrap_or_else(|e| e.into_inner());
    let _ = SETTLED.wait_timeout_while(done, RELEASE_WAIT, |done| *done < ticket);
}

fn released(paths: &[FsPath], ticket: u64) {
    let gone: Vec<_> = SESSIONS.with(|all| {
        let mut all = all.borrow_mut();
        let hit: Vec<_> = all.iter().filter(|(_, s)| touches(paths, &s.path)).map(|(&p, _)| p).collect();
        hit.into_iter().filter_map(|p| all.remove(&p).map(|s| (p, s))).collect()
    });
    for (parent, s) in gone {
        let gen = s.gen;
        close(s);
        post(parent, HostEvent::Released { gen });
    }
    let mut done = RELEASED.lock().unwrap_or_else(|e| e.into_inner());
    *done = (*done).max(ticket);
    SETTLED.notify_all();
}

pub(crate) fn hinst() -> HINSTANCE {
    unsafe { GetModuleHandleW(None).unwrap_or_default().into() }
}

pub(crate) fn register(class: PCWSTR, proc: WNDPROC) -> windows::core::Result<()> {
    unsafe {
        let wc = WNDCLASSEXW { cbSize: size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: proc, hInstance: hinst(), lpszClassName: class, hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(), ..Default::default() };
        crate::window::register_class(&wc)
    }
}

fn start() -> isize {
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().name("flit-prevhost".into()).spawn(move || unsafe {
        if crate::apartment::enter(crate::apartment::Model::Sta).is_err() {
            return;
        }
        if let Err(e) = CoEnableCallCancellation(None) {
            tracing::debug!("preview call cancellation: {e}");
        }
        WORKER_THREAD.store(GetCurrentThreadId(), Ordering::Release);
        if let Err(error) = register(WORKER_CLASS, Some(worker_proc)) {
            tracing::warn!(?error, "preview worker class");
            return;
        }
        let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), WORKER_CLASS, PCWSTR::null(), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(hinst()), None);
        let _ = tx.send(hwnd.as_ref().map_or(0, |h| h.0 as isize));
        if hwnd.is_err() {
            return;
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
    let worker = spawned.ok().and_then(|_| rx.recv().ok()).unwrap_or(0);
    if worker != 0 {
        if let Err(e) = std::thread::Builder::new().name("flit-prevwatch".into()).spawn(watch) {
            tracing::warn!("preview watchdog: {e}");
        }
    }
    worker
}

fn watch() {
    if crate::apartment::enter(crate::apartment::Model::Mta).is_err() {
        return;
    }
    let _ = WATCHDOG.set(std::thread::current());
    loop {
        wait_for_work();
        std::thread::sleep(WATCH_EVERY);
        cancel_stuck_call();
        for (parent, gen, clsid, pids) in silent_handlers(Instant::now()) {
            crate::prevguard::block(&clsid);
            let ended = !pids.is_empty() && pids.iter().all(|&pid| crate::prevguard::end_surrogate(pid));
            tracing::warn!("preview handler {} ({clsid}) stopped responding for {SILENT_LIMIT:?}, {}", crate::prevguard::name(&clsid), if ended { "ended its host process" } else { "its host process is not a preview surrogate and stays" });
            send(Job::Silent { parent, gen, clsid, ended });
        }
        for (parent, gen) in reopens(Instant::now()) {
            send(Job::Reopen { parent, gen });
        }
    }
}

fn watching() -> bool {
    CALL.lock().unwrap_or_else(|e| e.into_inner()).is_some() || !WATCHED.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
}

fn wait_for_work() {
    while !watching() {
        std::thread::park();
    }
}

fn wake_watchdog() {
    if let Some(watchdog) = WATCHDOG.get() {
        watchdog.unpark();
    }
}

fn reopen_due(hidden_since: &mut Option<Instant>, hidden: bool, now: Instant, limit: Duration) -> bool {
    if hidden {
        hidden_since.get_or_insert(now);
        return false;
    }
    hidden_since.take().is_some_and(|since| now.duration_since(since) >= limit)
}

fn subtract(area: RECT, cover: &RECT) -> Vec<RECT> {
    let (left, top, right, bottom) = (area.left.max(cover.left), area.top.max(cover.top), area.right.min(cover.right), area.bottom.min(cover.bottom));
    if left >= right || top >= bottom {
        return vec![area];
    }
    let pieces = [RECT { bottom: top, ..area }, RECT { top: bottom, ..area }, RECT { top, bottom, right: left, ..area }, RECT { top, bottom, left: right, ..area }];
    pieces.into_iter().filter(|p| p.left < p.right && p.top < p.bottom).collect()
}

fn uncovered(area: RECT, covers: &[RECT]) -> bool {
    let mut open = vec![area];
    for cover in covers {
        open = open.into_iter().flat_map(|piece| subtract(piece, cover)).collect();
        if open.is_empty() {
            return false;
        }
    }
    !open.is_empty()
}

unsafe fn cloaked(window: HWND) -> bool {
    let mut value = 0u32;
    windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(window, windows::Win32::Graphics::Dwm::DWMWA_CLOAKED, &mut value as *mut u32 as _, size_of::<u32>() as u32).is_ok() && value != 0
}

unsafe fn window_rect(window: HWND) -> RECT {
    let mut rc = RECT::default();
    let _ = GetWindowRect(window, &mut rc);
    rc
}

unsafe fn in_sight(host: HWND) -> bool {
    let root = GetAncestor(host, GA_ROOT);
    if root.is_invalid() || IsIconic(root).as_bool() || !IsWindowVisible(host).as_bool() || cloaked(root) {
        return false;
    }
    let (x, y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
    let screen = RECT { left: x, top: y, right: x + GetSystemMetrics(SM_CXVIRTUALSCREEN), bottom: y + GetSystemMetrics(SM_CYVIRTUALSCREEN) };
    let mut covers = vec![];
    let mut next = GetWindow(root, GW_HWNDPREV).ok();
    while let Some(window) = next.filter(|w| !w.is_invalid()) {
        let see_through = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0;
        if IsWindowVisible(window).as_bool() && !IsIconic(window).as_bool() && !see_through && !cloaked(window) {
            covers.push(window_rect(window));
        }
        next = GetWindow(window, GW_HWNDPREV).ok();
    }
    let everywhere = RECT { left: i32::MIN, top: i32::MIN, right: i32::MAX, bottom: i32::MAX };
    covers.extend([RECT { right: screen.left, ..everywhere }, RECT { left: screen.right, ..everywhere }, RECT { bottom: screen.top, ..everywhere }, RECT { top: screen.bottom, ..everywhere }]);
    uncovered(window_rect(host), &covers)
}

fn reopens(now: Instant) -> Vec<(Registration, u64)> {
    let shown: Vec<_> = WATCHED.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|w| !w.reported).map(|w| (w.parent, w.gen, w.host)).collect();
    let probed: Vec<_> = shown.into_iter().map(|(parent, gen, host)| (parent, gen, unsafe { in_sight(HWND(host as _)) })).collect();
    let mut watched = WATCHED.lock().unwrap_or_else(|e| e.into_inner());
    probed.into_iter().filter(|&(parent, gen, seen)| watched.iter_mut().find(|w| w.parent == parent && w.gen == gen).is_some_and(|w| reopen_due(&mut w.hidden_since, !seen, now, HIDDEN_LIMIT))).map(|(parent, gen, _)| (parent, gen)).collect()
}

fn cancel_stuck_call() {
    let mut call = CALL.lock().unwrap_or_else(|e| e.into_inner());
    let Some((since, cancelled)) = call.as_mut() else { return };
    if *cancelled || since.elapsed() < CALL_LIMIT {
        return;
    }
    *cancelled = true;
    let result = unsafe { CoCancelCall(WORKER_THREAD.load(Ordering::Acquire), 0) };
    tracing::warn!("a preview handler call has not returned for {CALL_LIMIT:?}, cancelling it: {result:?}");
}

fn calling<T>(call: impl FnOnce() -> windows::core::Result<T>) -> windows::core::Result<T> {
    *CALL.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), false));
    wake_watchdog();
    let result = call();
    *CALL.lock().unwrap_or_else(|e| e.into_inner()) = None;
    result
}

fn overdue(silent_since: &mut Option<Instant>, silent: bool, now: Instant, limit: Duration) -> bool {
    if !silent {
        *silent_since = None;
        return false;
    }
    now.duration_since(*silent_since.get_or_insert(now)) >= limit
}

fn silent_handlers(now: Instant) -> Vec<(Registration, u64, String, Vec<u32>)> {
    let shown: Vec<_> = WATCHED.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|w| !w.reported).map(|w| (w.parent, w.gen, w.host)).collect();
    let probed: Vec<_> = shown.into_iter().map(|(parent, gen, host)| (parent, gen, unsafe { silent_owners(HWND(host as _)) })).collect();
    let mut watched = WATCHED.lock().unwrap_or_else(|e| e.into_inner());
    let mut found = Vec::new();
    for (parent, gen, pids) in probed {
        let Some(w) = watched.iter_mut().find(|w| w.parent == parent && w.gen == gen) else { continue };
        if overdue(&mut w.silent_since, !pids.is_empty(), now, SILENT_LIMIT) {
            w.reported = true;
            found.push((parent, gen, w.clsid.clone(), pids));
        }
    }
    found
}

fn unwatch(host: HWND, gen: u64) {
    WATCHED.lock().unwrap_or_else(|e| e.into_inner()).retain(|w| !(w.host == host.0 as isize && w.gen == gen));
}

unsafe fn children(parent: HWND) -> Vec<HWND> {
    let mut found = Vec::new();
    let mut next = GetWindow(parent, GW_CHILD).ok();
    while let Some(child) = next.filter(|c| !c.is_invalid()) {
        found.push(child);
        next = GetWindow(child, GW_HWNDNEXT).ok();
    }
    found
}

fn owner(window: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    pid
}

unsafe fn answers(window: HWND, ms: u32) -> bool {
    let mut result = 0usize;
    !IsWindow(Some(window)).as_bool() || SendMessageTimeoutW(window, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT, ms, Some(&mut result)).0 != 0
}

unsafe fn silent_owners(parent: HWND) -> Vec<u32> {
    let own = GetCurrentProcessId();
    let mut pids: Vec<u32> = children(parent).into_iter().filter(|&c| owner(c) != own && !answers(c, ANSWER_MS)).map(owner).collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

unsafe fn settled(stage: HWND, wait: Duration) -> bool {
    let start = Instant::now();
    let mut answered: Vec<HWND> = Vec::new();
    loop {
        for child in children(stage) {
            if !answered.contains(&child) && answers(child, ANSWER_MS) {
                answered.push(child);
            }
        }
        if children(stage).iter().all(|c| answered.contains(c)) {
            return true;
        }
        if start.elapsed() >= wait {
            return false;
        }
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE);
        std::thread::sleep(Duration::from_millis(20));
    }
}

unsafe extern "system" fn host_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_ERASEBKGND {
        let brush = CreateSolidBrush(COLORREF(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as u32));
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        FillRect(HDC(wp.0 as _), &rc, brush);
        let _ = DeleteObject(HGDIOBJ(brush.0));
        return LRESULT(1);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn host_class() -> windows::core::Result<()> {
    static CLASS: OnceLock<windows::core::Result<()>> = OnceLock::new();
    CLASS.get_or_init(|| register(HOST_CLASS, Some(host_proc))).clone()
}

unsafe fn stage_window(rc: &RECT, bg: u32) -> windows::core::Result<HWND> {
    host_class()?;
    let stage = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, HOST_CLASS, PCWSTR::null(), WS_POPUP | WS_CLIPCHILDREN, -32000, -32000, rc.right - rc.left, rc.bottom - rc.top, None, None, Some(hinst()), None)?;
    SetWindowLongPtrW(stage, GWLP_USERDATA, (bg & 0x00FF_FFFF) as isize);
    Ok(stage)
}

fn host_window(parent: HWND, bg: u32) -> Option<(HWND, Registration)> {
    host_class().map_err(|error| tracing::warn!(?error, "preview host class")).ok()?;
    let key = parent.0 as isize;
    let (hwnd, owner) = match existing(parent) {
        Some(host) => host,
        None => unsafe {
            let style = WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS;
            let h = match CreateWindowExW(WS_EX_NOPARENTNOTIFY, HOST_CLASS, PCWSTR::null(), style, 0, 0, 0, 0, Some(parent), None, Some(hinst()), None) {
                Ok(h) => h,
                Err(e) => {
                    tracing::warn!("preview host window: {e}");
                    return None;
                }
            };
            let host = (h, listen(key));
            HOSTS.with(|m| m.borrow_mut().insert(key, host));
            host
        },
    };
    unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, (bg & 0x00FF_FFFF) as isize) };
    Some((hwnd, owner))
}

fn place(host: HWND, rect: Option<Rect>) {
    unsafe {
        match rect {
            Some(r) => {
                let _ = SetWindowPos(host, Some(HWND_TOP), r.x as i32, r.y as i32, r.w as i32, r.h as i32, SWP_NOACTIVATE | SWP_SHOWWINDOW);
                cut(host, |c| c.placed = Some(r));
            }
            None => {
                let _ = ShowWindow(host, SW_HIDE);
            }
        }
    }
}

fn hole_in(placed: Rect, hole: Rect) -> Option<RECT> {
    let left = (hole.x - placed.x).floor().max(0.0);
    let top = (hole.y - placed.y).floor().max(0.0);
    let right = (hole.right() - placed.x).ceil().min(placed.w.round());
    let bottom = (hole.bottom() - placed.y).ceil().min(placed.h.round());
    (left < right && top < bottom).then_some(RECT { left: left as i32, top: top as i32, right: right as i32, bottom: bottom as i32 })
}

fn cut(host: HWND, change: impl FnOnce(&mut Cut)) {
    use windows::Win32::Graphics::Gdi::{CombineRgn, CreateRectRgn, SetWindowRgn, RGN_DIFF};
    let c = CUTS.with(|all| {
        let mut all = all.borrow_mut();
        let c = all.entry(host.0 as isize).or_default();
        change(c);
        *c
    });
    let gap = c.placed.zip(c.hole).and_then(|(placed, hole)| hole_in(placed, hole).map(|g| (placed, g)));
    unsafe {
        match gap {
            Some((placed, g)) => {
                let region = Owned::new(CreateRectRgn(0, 0, placed.w.round() as i32, placed.h.round() as i32));
                let opening = Owned::new(CreateRectRgn(g.left, g.top, g.right, g.bottom));
                CombineRgn(Some(*region), Some(*region), Some(*opening), RGN_DIFF);
                if SetWindowRgn(host, Some(*region), true) != 0 {
                    let _ = Owned::into_raw(region);
                }
            }
            None => {
                SetWindowRgn(host, None, true);
            }
        }
    }
}

fn existing(parent: HWND) -> Option<(HWND, Registration)> {
    HOSTS.with(|h| h.borrow().get(&(parent.0 as isize)).copied())
}

pub(crate) fn command(parent: HWND, cmd: HostCmd) {
    match cmd {
        HostCmd::Show { gen, what, path, rect, volume, bg } => match host_window(parent, bg) {
            Some((host, key)) => {
                place(host, None);
                cut(host, |c| c.hole = None);
                if let Some(r) = rect {
                    unsafe {
                        let _ = SetWindowPos(host, Some(HWND_TOP), r.x as i32, r.y as i32, r.w as i32, r.h as i32, SWP_NOACTIVATE | SWP_HIDEWINDOW);
                    }
                }
                send(Job::Show { parent: key, host: host.0 as isize, gen, what, path, volume, bg });
            }
            None => post(listen(parent.0 as isize), HostEvent::Failed { gen, message: "Cannot create the preview window".into() }),
        },
        HostCmd::Place(rect) => {
            if let Some((host, key)) = existing(parent) {
                place(host, rect);
                if rect.is_some() {
                    send(Job::Place { parent: key });
                }
            }
        }
        HostCmd::Hole(hole) => {
            if let Some((host, _)) = existing(parent) {
                cut(host, |c| c.hole = hole);
            }
        }
        HostCmd::Media(cmd) => {
            if let Some((_, key)) = existing(parent) {
                send(Job::Media { parent: key, cmd });
            }
        }
        HostCmd::Close => {
            if let Some((host, key)) = existing(parent) {
                place(host, None);
                send(Job::Close { parent: key });
            }
        }
    }
}

pub(crate) fn forget(parent: HWND) {
    EVENTS.lock().unwrap_or_else(|e| e.into_inner()).remove(&(parent.0 as isize));
    if let Some((host, key)) = HOSTS.with(|h| h.borrow_mut().remove(&(parent.0 as isize))) {
        CUTS.with(|all| all.borrow_mut().remove(&(host.0 as isize)));
        send(Job::Close { parent: key });
    }
}

#[implement(IMFMediaEngineNotify)]
struct Notify;

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, _: u32, _: usize, _: u32) -> windows_core::Result<()> {
        Ok(())
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn client(host: HWND) -> RECT {
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(host, &mut rc);
    }
    rc
}

unsafe fn preview_in(handler: &IPreviewHandler, path: &FsPath, stage: HWND, rc: &RECT, bg: u32) -> windows::core::Result<()> {
    let file = path.to_wide(false);
    if let Ok(init) = handler.cast::<IInitializeWithFile>() {
        init.Initialize(PCWSTR(file.as_ptr()), STGM_READ.0)?;
    } else if let Ok(init) = handler.cast::<IInitializeWithItem>() {
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(file.as_ptr()), None)?;
        init.Initialize(&item, STGM_READ.0)?;
    } else {
        let init: IInitializeWithStream = handler.cast()?;
        let stream = SHCreateStreamOnFileEx(PCWSTR(file.as_ptr()), STGM_READ.0 | STGM_SHARE_DENY_NONE.0, 0, false, None)?;
        init.Initialize(&stream, STGM_READ.0)?;
    }
    handler.SetWindow(stage, rc)?;
    if let Ok(visuals) = handler.cast::<IPreviewHandlerVisuals>() {
        let _ = visuals.SetBackgroundColor(COLORREF(bg & 0x00FF_FFFF));
    }
    handler.DoPreview()
}

unsafe fn open_handler(clsid: &str, path: &FsPath, host: HWND, bg: u32) -> Result<Handler, OpenError> {
    let rc = client(host);
    let id = CLSIDFromString(PCWSTR(wide(clsid).as_ptr())).map_err(OpenError::Failed)?;
    let stage = stage_window(&rc, bg).map_err(OpenError::Failed)?;
    let preview: IPreviewHandler = match calling(|| CoCreateInstance(&id, None, CLSCTX_LOCAL_SERVER)) {
        Ok(preview) => preview,
        Err(e) => return Err(give_up(clsid, stage, None, Some(e))),
    };
    if let Err(e) = calling(|| preview_in(&preview, path, stage, &rc, bg)) {
        return Err(give_up(clsid, stage, Some(preview), Some(e)));
    }
    if !settled(stage, STAGE_WAIT) {
        return Err(give_up(clsid, stage, Some(preview), None));
    }
    let staged = children(stage);
    if let Err(e) = calling(|| preview.SetWindow(host, &rc)) {
        if staged.is_empty() || e.code() == RPC_E_CALL_CANCELED {
            return Err(give_up(clsid, stage, Some(preview), Some(e)));
        }
        tracing::info!("preview handler {} ({clsid}) refused to move to the Inspector ({}), opening it again there", crate::prevguard::name(clsid), crate::error_reason(&e));
        return reopen_in(clsid, &id, preview, path, host, stage, bg);
    }
    for child in staged {
        if IsChild(stage, child).as_bool() {
            let _ = SetParent(child, Some(host));
        }
    }
    let _ = calling(|| preview.SetRect(&rc));
    Ok(Handler { preview, stage, clsid: clsid.to_owned() })
}

unsafe fn reopen_in(clsid: &str, id: &windows::core::GUID, staged: IPreviewHandler, path: &FsPath, host: HWND, stage: HWND, bg: u32) -> Result<Handler, OpenError> {
    let rc = &client(host);
    if let Err(e) = calling(|| staged.Unload()) {
        return Err(give_up(clsid, stage, Some(staged), Some(e)));
    }
    drop(staged);
    let preview: IPreviewHandler = match calling(|| CoCreateInstance(id, None, CLSCTX_LOCAL_SERVER)) {
        Ok(preview) => preview,
        Err(e) => return Err(give_up(clsid, stage, None, Some(e))),
    };
    if let Err(e) = calling(|| preview_in(&preview, path, host, rc, bg)) {
        let _ = calling(|| preview.Unload());
        return Err(give_up(clsid, stage, None, Some(e)));
    }
    Ok(Handler { preview, stage, clsid: clsid.to_owned() })
}

unsafe fn give_up(clsid: &str, stage: HWND, preview: Option<IPreviewHandler>, error: Option<windows::core::Error>) -> OpenError {
    if let Some(e) = error.filter(|e| e.code() != RPC_E_CALL_CANCELED) {
        if let Some(p) = preview {
            let _ = calling(|| p.Unload());
        }
        let _ = DestroyWindow(stage);
        return OpenError::Failed(e);
    }
    crate::prevguard::block(clsid);
    let own = GetCurrentProcessId();
    let mut pids: Vec<u32> = children(stage).into_iter().map(owner).filter(|&pid| pid != own).collect();
    pids.sort_unstable();
    pids.dedup();
    let ended = !pids.is_empty() && pids.iter().all(|&pid| crate::prevguard::end_surrogate(pid));
    tracing::warn!("preview handler {} ({clsid}) did not respond while opening, {}", crate::prevguard::name(clsid), if ended { "ended its host process" } else { "left it outside Flit's windows" });
    if ended || pids.is_empty() {
        if ended {
            drop(preview);
        } else {
            std::mem::forget(preview);
        }
        let _ = DestroyWindow(stage);
    } else {
        std::mem::forget(preview);
    }
    OpenError::Silent
}

unsafe fn video_device() -> windows::core::Result<VideoDevice> {
    let mut device = None;
    D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, None)?;
    let device = device.ok_or_else(windows::core::Error::empty)?;
    let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
    let (mut token, mut manager) = (0, None);
    MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
    let manager = manager.ok_or_else(windows::core::Error::empty)?;
    manager.ResetDevice(&device, token)?;
    Ok(VideoDevice { device, manager, effect_failed: Arc::new(AtomicBool::new(false)) })
}

#[derive(Clone)]
struct VideoDevice {
    device: ID3D11Device,
    manager: IMFDXGIDeviceManager,
    effect_failed: Arc<AtomicBool>,
}

fn video_or_legacy<G, T>(device: windows::core::Result<G>, mut create: impl FnMut(Option<&G>) -> windows::core::Result<T>) -> windows::core::Result<T> {
    match device.and_then(|gpu| create(Some(&gpu))) {
        Ok(engine) => Ok(engine),
        Err(e) => {
            tracing::debug!("preview video device: {e}");
            create(None)
        }
    }
}

unsafe fn start_mf() -> windows::core::Result<()> {
    if !MF.get() {
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        MF.set(true);
    }
    Ok(())
}

unsafe fn open_media(path: &FsPath, host: HWND, video: bool, volume: f32) -> windows::core::Result<Player> {
    start_mf()?;
    let host = video.then_some(host);
    let player = if video { video_or_legacy(video_device(), |gpu| create_player(host, true, gpu))? } else { create_player(None, false, None)? };
    load_media(&player.engine, path, volume)?;
    Ok(player)
}

unsafe fn create_player(host: Option<HWND>, video: bool, gpu: Option<&VideoDevice>) -> windows::core::Result<Player> {
    let factory: IMFMediaEngineClassFactory = windows::core::create_instance(&CLSID_MFMediaEngineClassFactory)?;
    let mut attrs = None;
    MFCreateAttributes(&mut attrs, 4)?;
    let attrs = attrs.ok_or_else(windows::core::Error::empty)?;
    let notify: IMFMediaEngineNotify = Notify.into();
    attrs.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)?;
    if let Some(hwnd) = host {
        attrs.SetUINT64(&MF_MEDIA_ENGINE_PLAYBACK_HWND, hwnd.0 as u64)?;
    }
    if let Some(gpu) = gpu {
        attrs.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &gpu.manager)?;
        attrs.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)?;
    }
    let flags = if video { 0 } else { MF_MEDIA_ENGINE_AUDIOONLY.0 as u32 };
    let player = Player { engine: factory.CreateInstance(flags, &attrs)?, gpu: gpu.cloned(), resume_at: None, play_requested: false, stopped: false };
    if let Some(gpu) = gpu {
        let effect = crate::hdr_effect::create(&gpu.device, Arc::clone(&gpu.effect_failed))?;
        player.engine.cast::<IMFMediaEngineEx>()?.InsertVideoEffect(&effect, true)?;
    }
    Ok(player)
}

unsafe fn load_media(engine: &IMFMediaEngine, path: &FsPath, volume: f32) -> windows::core::Result<()> {
    engine.SetVolume(volume as f64)?;
    engine.SetSource(&BSTR::from(path.display().as_ref()))
}

fn close(s: Session) {
    unwatch(s.host, s.gen);
    unsafe {
        if let Content::Handler(h) = s.content {
            let unloaded = calling(|| h.preview.Unload());
            let stuck = unloaded.is_err_and(|e| e.code() == RPC_E_CALL_CANCELED) || !settled(s.host, UNLOAD_WAIT);
            if stuck {
                crate::prevguard::block(&h.clsid);
                let pids = silent_owners(s.host);
                let ended = !pids.is_empty() && pids.iter().all(|&pid| crate::prevguard::end_surrogate(pid));
                tracing::warn!("preview handler {} ({}) did not respond while closing, {}", crate::prevguard::name(&h.clsid), h.clsid, if ended { "ended its host process" } else { "its host process is not a preview surrogate and stays" });
                if !ended {
                    std::mem::forget(h.preview);
                    return;
                }
            }
            drop(h.preview);
            if children(h.stage).is_empty() {
                let _ = DestroyWindow(h.stage);
            }
        }
    }
}

fn abandon(s: Session) {
    unwatch(s.host, s.gen);
    if let Content::Handler(h) = s.content {
        unsafe {
            if children(h.stage).is_empty() {
                let _ = DestroyWindow(h.stage);
            }
        }
        std::mem::forget(h.preview);
    }
}

fn silenced(parent: Registration, gen: u64, clsid: &str, ended: bool) {
    let found = SESSIONS.with(|all| {
        let mut all = all.borrow_mut();
        if all.get(&parent).is_some_and(|s| s.gen == gen) {
            all.remove(&parent)
        } else {
            None
        }
    });
    if let Some(s) = found {
        if ended {
            close(s);
        } else {
            abandon(s);
        }
    }
    post(parent, HostEvent::Hung { gen, handler: crate::prevguard::name(clsid) });
}

unsafe fn reopen(parent: Registration, gen: u64) {
    let found = SESSIONS.with(|all| {
        all.borrow().get(&parent).filter(|s| s.gen == gen).and_then(|s| match &s.content {
            Content::Handler(h) => Some((s.host, h.clsid.clone(), s.path.clone(), s.bg)),
            Content::Media(_) => None,
        })
    });
    let Some((host, clsid, path, bg)) = found else { return };
    tracing::info!("preview handler {} ({clsid}) was out of sight for {HIDDEN_LIMIT:?} or longer, opening it again", crate::prevguard::name(&clsid));
    show(parent, host, gen, Hosted::Handler(clsid), &path, 1.0, bg);
}

unsafe fn show(parent: Registration, host: HWND, gen: u64, what: Hosted, path: &FsPath, volume: f32, bg: u32) {
    if let Some(old) = SESSIONS.with(|s| s.borrow_mut().remove(&parent)) {
        close(old);
    }
    let t = Instant::now();
    let opened = match &what {
        Hosted::Handler(clsid) => open_handler(clsid, path, host, bg).map(Content::Handler),
        Hosted::Media { video } => open_media(path, host, *video, volume).map(Content::Media).map_err(OpenError::Failed),
    };
    match opened {
        Ok(content) => {
            post(parent, HostEvent::Ready { gen, ms: t.elapsed().as_millis() as u32 });
            if let Content::Handler(Handler { clsid, .. }) = &content {
                WATCHED.lock().unwrap_or_else(|e| e.into_inner()).push(Watched { parent, gen, host: host.0 as isize, clsid: clsid.clone(), silent_since: None, hidden_since: None, reported: false });
                wake_watchdog();
            }
            SESSIONS.with(|s| s.borrow_mut().insert(parent, Session { host, gen, path: path.clone(), bg, content, shown: (-1.0, -1.0, false) }));
        }
        Err(OpenError::Failed(_)) if matches!(what, Hosted::Handler(_)) && crate::preview::blocked(path) => post(parent, HostEvent::FromWeb { gen }),
        Err(OpenError::Failed(e)) => post(parent, HostEvent::Failed { gen, message: format!("The preview could not be shown: {}", crate::error_reason(&e)) }),
        Err(OpenError::Silent) => {
            let Hosted::Handler(clsid) = &what else { return };
            post(parent, HostEvent::Hung { gen, handler: crate::prevguard::name(clsid) });
        }
    }
}

struct Player {
    engine: IMFMediaEngine,
    gpu: Option<VideoDevice>,
    resume_at: Option<f64>,
    play_requested: bool,
    stopped: bool,
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Player {
    fn shutdown(&mut self) {
        if !self.stopped {
            self.stopped = true;
            unsafe {
                let _ = self.engine.Shutdown();
            }
        }
    }

    unsafe fn resize(&self, rect: &RECT) {
        if let Ok(ex) = self.engine.cast::<IMFMediaEngineEx>() {
            let _ = ex.UpdateVideoStream(None, Some(rect), None);
        }
    }

    unsafe fn update(&mut self, path: &FsPath, host: HWND, last_position: f64) -> Result<bool, String> {
        let error = self.engine.GetError().ok();
        if self.gpu.as_ref().is_some_and(|gpu| gpu.effect_failed.load(Ordering::Relaxed) || gpu.device.GetDeviceRemovedReason().is_err()) {
            let current = self.engine.GetCurrentTime();
            let position = if current.is_finite() && current > 0.0 { current } else { last_position.max(0.0) };
            let volume = self.engine.GetVolume();
            self.shutdown();
            self.gpu = None;
            let mut replacement = create_player(Some(host), true, None).map_err(|e| crate::error_reason(&e))?;
            replacement.play_requested = self.play_requested;
            *self = replacement;
            load_media(&self.engine, path, volume as f32).map_err(|e| crate::error_reason(&e))?;
            self.resume_at = Some(position);
            return Ok(false);
        }
        if let Some(e) = error {
            return Err(format!("media error {}", e.GetErrorCode()));
        }
        if let Some(position) = self.resume_at {
            if self.engine.GetReadyState() < MF_MEDIA_ENGINE_READY_HAVE_METADATA.0 as u16 {
                return Ok(false);
            }
            self.resize(&client(host));
            if position > 0.0 {
                self.engine.SetCurrentTime(position).map_err(|e| crate::error_reason(&e))?;
            }
            if self.play_requested {
                self.engine.Play().map_err(|e| crate::error_reason(&e))?;
            }
            self.resume_at = None;
        }
        Ok(true)
    }

    unsafe fn command(&mut self, cmd: MediaCmd) {
        let m = &self.engine;
        let _ = match cmd {
            MediaCmd::Play => {
                self.play_requested = true;
                if self.resume_at.is_some() {
                    return;
                }
                if m.IsEnded().as_bool() {
                    let _ = m.SetCurrentTime(0.0);
                }
                m.Play()
            }
            MediaCmd::Pause => {
                self.play_requested = false;
                m.Pause()
            }
            MediaCmd::Seek(t) => {
                if let Some(position) = &mut self.resume_at {
                    *position = t;
                    return;
                }
                m.SetCurrentTime(t)
            }
            MediaCmd::Volume(v) => m.SetVolume(v as f64),
        };
    }
}

unsafe fn poll(worker: HWND) {
    let mut failed = Vec::new();
    let (dead, any) = SESSIONS.with(|all| {
        let mut all = all.borrow_mut();
        for (&parent, s) in all.iter_mut() {
            let Content::Media(player) = &mut s.content else { continue };
            match player.update(&s.path, s.host, s.shown.0) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(message) => {
                    failed.push((parent, s.gen, message));
                    continue;
                }
            }
            let m = &player.engine;
            let ended = m.IsEnded().as_bool();
            if ended {
                player.play_requested = false;
            }
            let dur = m.GetDuration();
            let dur = if dur.is_finite() { dur } else { 0.0 };
            let now = (if ended { dur } else { m.GetCurrentTime() }, dur, !ended && !m.IsPaused().as_bool());
            if now != s.shown {
                s.shown = now;
                post(parent, HostEvent::Media { gen: s.gen, position: now.0, duration: now.1, playing: now.2 });
            }
        }
        let dead: Vec<_> = failed.into_iter().map(|(parent, gen, message)| (parent, gen, message, all.remove(&parent))).collect();
        (dead, all.values().any(|s| matches!(s.content, Content::Media(_))))
    });
    for (parent, gen, message, session) in dead {
        if let Some(s) = session {
            close(s);
        }
        post(parent, HostEvent::Failed { gen, message });
    }
    if any {
        SetTimer(Some(worker), 1, POLL_MS, None);
    } else {
        let _ = KillTimer(Some(worker), 1);
    }
}

unsafe fn process(worker: HWND) {
    if BUSY.replace(true) {
        return;
    }
    loop {
        let batch: Vec<Job> = QUEUE.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
        if batch.is_empty() {
            break;
        }
        let mut last = HashMap::new();
        for (i, j) in batch.iter().enumerate() {
            if let Job::Show { parent, .. } | Job::Close { parent } = j {
                last.insert(*parent, i);
            }
        }
        for (i, job) in batch.into_iter().enumerate() {
            match job {
                Job::Show { parent, .. } if last.get(&parent) != Some(&i) => {}
                Job::Show { parent, host, gen, what, path, volume, bg } => show(parent, HWND(host as _), gen, what, &path, volume, bg),
                Job::Place { parent } => SESSIONS.with(|s| {
                    if let Some(s) = s.borrow().get(&parent) {
                        let rc = client(s.host);
                        match &s.content {
                            Content::Handler(h) => {
                                let _ = calling(|| h.preview.SetRect(&rc));
                            }
                            Content::Media(player) => player.resize(&rc),
                        }
                    }
                }),
                Job::Media { parent, cmd } => SESSIONS.with(|s| {
                    if let Some(Session { content: Content::Media(player), .. }) = s.borrow_mut().get_mut(&parent) {
                        player.command(cmd);
                    }
                }),
                Job::Close { parent } => {
                    if let Some(s) = SESSIONS.with(|s| s.borrow_mut().remove(&parent)) {
                        close(s);
                    }
                }
                Job::Release { paths, ticket } => released(&paths, ticket),
                Job::Silent { parent, gen, clsid, ended } => silenced(parent, gen, &clsid, ended),
                Job::Reopen { parent, gen } => reopen(parent, gen),
            }
        }
        poll(worker);
    }
    BUSY.set(false);
}

unsafe extern "system" fn worker_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_JOB => process(hwnd),
        WM_TIMER if !BUSY.replace(true) => {
            poll(hwnd);
            BUSY.set(false);
            if !QUEUE.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
                process(hwnd);
            }
        }
        WM_TIMER => {}
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

#[cfg(test)]
#[path = "../test/prevhost.rs"]
mod tests;

#[cfg(test)]
#[path = "../test/preview_video.rs"]
mod preview_video;
