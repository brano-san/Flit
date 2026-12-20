use super::*;

fn frame_thickness(dpi: u32) -> i32 {
    unsafe { GetSystemMetricsForDpi(SM_CXFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) }
}

fn lparam_point(lp: LPARAM) -> POINT {
    POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 }
}

fn mods() -> Mods {
    let down = |vk: VIRTUAL_KEY| unsafe { GetKeyState(vk.0 as i32) } < 0;
    Mods { ctrl: down(VK_CONTROL), shift: down(VK_SHIFT), alt: down(VK_MENU) }
}

fn map_key(vk: u16) -> Key {
    let vk = VIRTUAL_KEY(vk);
    match vk {
        VK_UP => Key::Up,
        VK_DOWN => Key::Down,
        VK_LEFT => Key::Left,
        VK_RIGHT => Key::Right,
        VK_PRIOR => Key::PageUp,
        VK_NEXT => Key::PageDown,
        VK_HOME => Key::Home,
        VK_END => Key::End,
        VK_RETURN => Key::Enter,
        VK_ESCAPE => Key::Escape,
        VK_BACK => Key::Backspace,
        VK_DELETE => Key::Delete,
        VK_INSERT => Key::Insert,
        VK_TAB => Key::Tab,
        VK_SPACE => Key::Space,
        VK_BROWSER_BACK => Key::BrowserBack,
        VK_BROWSER_FORWARD => Key::BrowserForward,
        VK_APPS => Key::Apps,
        VK_OEM_3 => Key::Char('`'),
        VK_OEM_COMMA => Key::Char(','),
        VK_OEM_PERIOD => Key::Char('.'),
        VK_OEM_PLUS => Key::Char('='),
        VK_OEM_MINUS => Key::Char('-'),
        VK_ADD => Key::NumPlus,
        VK_SUBTRACT => Key::NumMinus,
        VK_MULTIPLY => Key::NumStar,
        _ if (VK_F1.0..=VK_F24.0).contains(&vk.0) => Key::F((vk.0 - VK_F1.0 + 1) as u8),
        _ if (VK_NUMPAD0.0..=VK_NUMPAD9.0).contains(&vk.0) => Key::Char((b'0' + (vk.0 - VK_NUMPAD0.0) as u8) as char),
        _ if (b'A' as u16..=b'Z' as u16).contains(&vk.0) || (b'0' as u16..=b'9' as u16).contains(&vk.0) => Key::Char(vk.0 as u8 as char),
        _ => Key::Other,
    }
}

unsafe fn composition(hwnd: HWND) -> Preedit {
    let himc = ImmGetContext(hwnd);
    if himc.is_invalid() {
        return Preedit::default();
    }
    let bytes = ImmGetCompositionStringW(himc, GCS_COMPSTR, None, 0);
    let mut units = vec![0u16; usize::try_from(bytes).unwrap_or(0) / 2];
    let got = if units.is_empty() { 0 } else { ImmGetCompositionStringW(himc, GCS_COMPSTR, Some(units.as_mut_ptr() as _), (units.len() * 2) as u32) };
    units.truncate(usize::try_from(got).unwrap_or(0) / 2);
    let cursor = ImmGetCompositionStringW(himc, GCS_CURSORPOS, None, 0);
    let _ = ImmReleaseContext(hwnd, himc);
    preedit_from_utf16(&units, cursor)
}

fn is_caption_button(wp: WPARAM) -> bool {
    matches!(wp.0 as u32, HTMINBUTTON | HTMAXBUTTON | HTCLOSE)
}

fn mouse_button(msg: u32, wp: WPARAM) -> Option<MouseButton> {
    match msg {
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP => Some(MouseButton::Left),
        WM_RBUTTONDOWN | WM_RBUTTONDBLCLK | WM_RBUTTONUP => Some(MouseButton::Right),
        WM_MBUTTONDOWN | WM_MBUTTONDBLCLK | WM_MBUTTONUP => Some(MouseButton::Middle),
        WM_XBUTTONDOWN | WM_XBUTTONDBLCLK | WM_XBUTTONUP => Some(if (wp.0 >> 16) & 0xFFFF == XBUTTON1 as usize { MouseButton::Back } else { MouseButton::Forward }),
        _ => None,
    }
}

fn input_char(pending: &Cell<Option<u16>>, unit: u16) -> Option<char> {
    let high = pending.take();
    match unit {
        0xD800..=0xDBFF => {
            pending.set(Some(unit));
            None
        }
        0xDC00..=0xDFFF => char::decode_utf16([high?, unit]).next()?.ok(),
        _ => char::from_u32(unit as u32),
    }
}

pub(super) unsafe fn handle<H: WindowHandler<Win32>>(s: &Node<H>, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    let w = &s.window;
    let client_xy = || {
        let p = lparam_point(lp);
        (p.x as f32, p.y as f32)
    };
    let screen_xy = || {
        let mut p = lparam_point(lp);
        let _ = ScreenToClient(hwnd, &mut p);
        (p.x as f32, p.y as f32)
    };
    match msg {
        WM_NCCALCSIZE if wp.0 != 0 => {
            let p = lp.0 as *mut NCCALCSIZE_PARAMS;
            let top = (*p).rgrc[0].top;
            let r = DefWindowProcW(hwnd, msg, wp, lp);
            (*p).rgrc[0].top = top;
            if IsZoomed(hwnd).as_bool() && w.mode.get() != Mode::Full {
                (*p).rgrc[0].top += frame_thickness(w.dpi.get());
            }
            Some(r)
        }
        WM_NCHITTEST => {
            let def = DefWindowProcW(hwnd, msg, wp, lp);
            if def.0 as u32 != HTCLIENT {
                return Some(def);
            }
            let (x, y) = screen_xy();
            if !IsZoomed(hwnd).as_bool() && w.mode.get() != Mode::Full && y < frame_thickness(w.dpi.get()) as f32 / 2.0 {
                return Some(LRESULT(HTTOP as isize));
            }
            let area = s.hit_test(x, y);
            let ht = match area {
                HitArea::Client => HTCLIENT,
                HitArea::Caption => HTCAPTION,
                HitArea::Minimize => HTMINBUTTON,
                HitArea::Maximize => HTMAXBUTTON,
                HitArea::Close => HTCLOSE,
            };
            Some(LRESULT(ht as isize))
        }
        WM_NCMOUSEMOVE => {
            if !w.nc_tracking.get() {
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE | TME_NONCLIENT, hwndTrack: hwnd, dwHoverTime: 0 };
                let _ = TrackMouseEvent(&mut t);
                w.nc_tracking.set(true);
            }
            let (x, y) = screen_xy();
            s.send(Event::MouseMove { x, y });
            None
        }
        WM_NCMOUSELEAVE => {
            w.nc_tracking.set(false);
            s.send(Event::MouseLeave);
            None
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if is_caption_button(wp) => {
            let (x, y) = screen_xy();
            s.send(Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 });
            Some(LRESULT(0))
        }
        WM_NCLBUTTONUP if is_caption_button(wp) => {
            let (x, y) = screen_xy();
            s.send(Event::MouseUp { x, y, button: MouseButton::Left });
            Some(LRESULT(0))
        }
        WM_NCMBUTTONDOWN | WM_NCMBUTTONDBLCLK if wp.0 as u32 == HTCAPTION => {
            let (x, y) = screen_xy();
            s.send(Event::MouseDown { x, y, button: MouseButton::Middle, clicks: 1 });
            Some(LRESULT(0))
        }
        WM_NCMBUTTONUP if wp.0 as u32 == HTCAPTION => {
            let (x, y) = screen_xy();
            s.send(Event::MouseUp { x, y, button: MouseButton::Middle });
            Some(LRESULT(0))
        }
        WM_GESTURENOTIFY => {
            let blocked = [GESTURECONFIG { dwID: GID_PAN, dwWant: 0, dwBlock: TOUCH_PAN_BLOCKED }];
            let _ = SetGestureConfig(hwnd, 0, &blocked, size_of::<GESTURECONFIG>() as u32);
            None
        }
        WM_MOUSEMOVE => {
            if !w.tracking.get() {
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                let _ = TrackMouseEvent(&mut t);
                w.tracking.set(true);
            }
            let (x, y) = client_xy();
            s.send(Event::MouseMove { x, y });
            Some(LRESULT(0))
        }
        WM_MOUSELEAVE => {
            w.tracking.set(false);
            s.send(Event::MouseLeave);
            Some(LRESULT(0))
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let delta = ((wp.0 >> 16) & 0xFFFF) as i16 as f32 / WHEEL_DELTA as f32;
            let touchpad_zoom = msg == WM_MOUSEWHEEL && wp.0 & MK_CONTROL.0 as usize != 0 && !mods().ctrl;
            let ev = match (msg == WM_MOUSEWHEEL, touchpad_zoom) {
                (_, true) => Event::Pinch(delta * PINCH_PER_STEP),
                (true, false) => Event::Wheel { dx: 0.0, dy: delta },
                (false, false) => Event::Wheel { dx: delta, dy: 0.0 },
            };
            s.send(ev);
            Some(LRESULT(0))
        }
        _ => {
            let Some(button) = mouse_button(msg, wp) else { return keyboard(s, hwnd, msg, wp, lp) };
            let (x, y) = client_xy();
            if matches!(msg, WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP) {
                const ANY: usize = 0x0001 | 0x0002 | 0x0010 | 0x0020 | 0x0040;
                if wp.0 & ANY == 0 {
                    let _ = ReleaseCapture();
                }
                s.send(Event::MouseUp { x, y, button });
            } else {
                let clicks = if matches!(msg, WM_LBUTTONDBLCLK | WM_RBUTTONDBLCLK | WM_MBUTTONDBLCLK | WM_XBUTTONDBLCLK) { 2 } else { 1 };
                SetCapture(hwnd);
                s.send(Event::Pointer { touch: GetMessageExtraInfo().0 as u32 & 0xFFFF_FF00 == 0xFF51_5700 });
                s.send(Event::MouseDown { x, y, button, clicks });
            }
            Some(LRESULT(isize::from(matches!(button, MouseButton::Back | MouseButton::Forward))))
        }
    }
}

unsafe fn keyboard<H: WindowHandler<Win32>>(s: &Node<H>, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    let w = &s.window;
    match msg {
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            let vk = wp.0 as u16;
            let sys = matches!(msg, WM_SYSKEYDOWN | WM_SYSKEYUP);
            if sys && (vk == VK_F4.0 || vk == VK_SPACE.0) {
                return None;
            }
            let pressed = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
            s.send(Event::Key { key: map_key(vk), mods: mods(), pressed });
            Some(LRESULT(0))
        }
        WM_CHAR => {
            if let Some(c) = input_char(&w.high_surrogate, wp.0 as u16) {
                s.send(Event::Char(c));
            }
            Some(LRESULT(0))
        }
        WM_SYSCHAR if wp.0 != ' ' as usize => Some(LRESULT(0)),
        WM_IME_SETCONTEXT => Some(DefWindowProcW(hwnd, msg, wp, LPARAM(lp.0 & !(ISC_SHOWUICOMPOSITIONWINDOW as isize)))),
        WM_IME_STARTCOMPOSITION => {
            let a = w.ime_area.get();
            let himc = ImmGetContext(hwnd);
            let cf = COMPOSITIONFORM { dwStyle: CFS_POINT, ptCurrentPos: POINT { x: a.x as i32, y: a.y as i32 }, ..Default::default() };
            let _ = ImmSetCompositionWindow(himc, &cf);
            let area = RECT { left: a.x as i32, top: a.y as i32, right: a.right() as i32, bottom: a.bottom() as i32 };
            let cand = CANDIDATEFORM { dwIndex: 0, dwStyle: CFS_EXCLUDE, ptCurrentPos: POINT { x: a.x as i32, y: a.bottom() as i32 }, rcArea: area };
            let _ = ImmSetCandidateWindow(himc, &cand);
            let _ = ImmReleaseContext(hwnd, himc);
            Some(LRESULT(0))
        }
        WM_IME_COMPOSITION => {
            let flags = IME_COMPOSITION_STRING(lp.0 as u32);
            let committed = (flags.0 & GCS_RESULTSTR.0) != 0;
            let r = if committed { DefWindowProcW(hwnd, msg, wp, lp) } else { LRESULT(0) };
            let preedit = if (flags.0 & GCS_COMPSTR.0) != 0 { composition(hwnd) } else { Preedit::default() };
            if committed || (flags.0 & GCS_COMPSTR.0) != 0 {
                s.send(Event::Preedit(preedit));
            }
            Some(r)
        }
        WM_IME_ENDCOMPOSITION => {
            s.send(Event::Preedit(Preedit::default()));
            Some(LRESULT(0))
        }
        _ => window_message(s, hwnd, msg, wp, lp),
    }
}

unsafe fn window_message<H: WindowHandler<Win32>>(s: &Node<H>, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    let w = &s.window;
    match msg {
        WM_SIZE => {
            if wp.0 as u32 != SIZE_MINIMIZED && update_size(w) {
                let (width, height) = w.size.get();
                s.send(Event::Resized { width, height });
                s.redraw_now();
            }
            Some(LRESULT(0))
        }
        WM_DPICHANGED => {
            let dpi = ((wp.0 >> 16) & 0xFFFF) as u32;
            w.dpi.set(dpi);
            s.send(Event::ScaleChanged(dpi as f32 / 96.0));
            if !IsZoomed(hwnd).as_bool() {
                let r = within_monitor(*(lp.0 as *const RECT), w.mode.get() == Mode::Full);
                let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            Some(LRESULT(0))
        }
        WM_GETMINMAXINFO => {
            let mmi = &mut *(lp.0 as *mut MINMAXINFO);
            let sc = w.dpi.get() as f32 / 96.0;
            mmi.ptMinTrackSize = POINT { x: (520.0 * sc) as i32, y: (320.0 * sc) as i32 };
            Some(LRESULT(0))
        }
        WM_PAINT => {
            let _ = ValidateRect(Some(hwnd), None);
            s.redraw_now();
            Some(LRESULT(0))
        }
        WM_ENTERIDLE => {
            if w.redraw.get() {
                s.redraw_now();
            }
            None
        }
        WM_ERASEBKGND => Some(LRESULT(1)),
        WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
            SetCursor(Some(load_cursor(w.cursor.get())));
            Some(LRESULT(1))
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            s.send(Event::Focus(msg == WM_SETFOCUS));
            None
        }
        WM_CLOSE => {
            s.send(Event::CloseRequested);
            Some(LRESULT(0))
        }
        WM_DESTROY_REQUEST => {
            let _ = DestroyWindow(hwnd);
            Some(LRESULT(0))
        }
        WM_ENDSESSION => {
            if wp.0 != 0 {
                s.send(Event::SessionEnding);
                let _ = DestroyWindow(hwnd);
            }
            Some(LRESULT(0))
        }
        WM_DESTROY => {
            if let Some(acc) = w.a11y.take() {
                let _ = UiaReturnRawElementProvider(hwnd, WPARAM(0), LPARAM(0), None::<&IRawElementProviderSimple>);
                let _ = UiaDisconnectProvider(&acc.root);
            }
            crate::dragdrop::revoke(hwnd);
            OPEN.with_borrow_mut(|open| open.retain(|(h, _)| *h != hwnd.0 as isize));
            crate::prevhost::forget(hwnd);
            crate::shellwin::show(hwnd, w.id, None);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            s.shared().destroyed(hwnd);
            Some(LRESULT(0))
        }
        WM_DEVICECHANGE if matches!(wp.0 as u32, DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE) => {
            s.send(Event::DevicesChanged);
            None
        }
        WM_TIMER if wp.0 == CAPTURE_TIMER_ID => {
            let _ = KillTimer(Some(hwnd), CAPTURE_TIMER_ID);
            capture_pointer(&mut s.queue.borrow_mut());
            s.shared().flush();
            s.redraw_now();
            if std::env::var_os("FLIT_CAPTURE_LATE").is_some() {
                SetTimer(Some(hwnd), CAPTURE_LATE_TIMER_ID, CAPTURE_LATE_MS, None);
            }
            Some(LRESULT(0))
        }
        WM_TIMER if wp.0 == CAPTURE_LATE_TIMER_ID => {
            let _ = KillTimer(Some(hwnd), CAPTURE_LATE_TIMER_ID);
            s.queue.borrow_mut().extend(capture_keys(&std::env::var("FLIT_CAPTURE_LATE").unwrap_or_default()));
            capture_clicks(&mut s.queue.borrow_mut(), "FLIT_CAPTURE_LATE_CLICKS");
            s.shared().flush();
            s.redraw_now();
            Some(LRESULT(0))
        }
        WM_TIMER if wp.0 == TIMER_ID => {
            let _ = KillTimer(Some(hwnd), TIMER_ID);
            s.send(Event::Timer);
            Some(LRESULT(0))
        }
        WM_CLIPBOARDUPDATE => {
            s.send(Event::ClipboardChanged(GetClipboardSequenceNumber()));
            s.send(Event::ClipboardText(clipboard_has_text()));
            Some(LRESULT(0))
        }
        _ => system_message(s, hwnd, msg, wp, lp),
    }
}

unsafe fn system_message<H: WindowHandler<Win32>>(s: &Node<H>, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    let w = &s.window;
    match msg {
        WM_GETOBJECT if lp.0 as i32 == UiaRootObjectId => Some(UiaReturnRawElementProvider(hwnd, wp, lp, &s.root_provider(hwnd))),
        WM_A11Y_INVOKE => {
            s.send(Event::Invoke(wp.0 as u64));
            Some(LRESULT(0))
        }
        WM_A11Y_FOCUS => {
            s.send(Event::A11yFocus(wp.0 as u64));
            Some(LRESULT(0))
        }
        WM_A11Y_SELECT => {
            s.send(Event::A11ySelect(wp.0 as u64));
            Some(LRESULT(0))
        }
        WM_SYSCOLORCHANGE => {
            s.send(Event::Contrast(high_contrast()));
            None
        }
        WM_SETTINGCHANGE if wp.0 as u32 == SPI_SETHIGHCONTRAST.0 => {
            s.send(Event::Contrast(high_contrast()));
            None
        }
        WM_SETTINGCHANGE if mouse_setting(wp) => {
            s.send(Event::MouseSettings { double_click: crate::double_click_time(), wheel_lines: crate::wheel_lines() });
            None
        }
        WM_SETTINGCHANGE => {
            if lp.0 != 0 && PCWSTR(lp.0 as *const u16).to_string().is_ok_and(|v| v == "ImmersiveColorSet") {
                s.send(Event::ThemeChanged { dark: crate::dark_mode() });
            }
            s.send(Event::Animations(client_area_animation()));
            s.send(Event::Accent(system_accent()));
            s.send(Event::TextScale(text_scale()));
            None
        }
        WM_SHELL_UI => {
            for req in crate::context_menu::take(hwnd) {
                crate::context_menu::run(hwnd, req, &|ev| {
                    s.send(ev);
                    if s.window.redraw.get() {
                        s.redraw_now();
                    }
                });
            }
            Some(LRESULT(0))
        }
        crate::shellwin::WM_SHELL_HISTORY => {
            s.send(Event::ShellVerb(if wp.0 == 1 { "forward" } else { "back" }.into()));
            Some(LRESULT(0))
        }
        crate::toast::WM_TOAST_CLICKED => {
            w.activate();
            Some(LRESULT(0))
        }
        WM_HOSTED => {
            for ev in crate::prevhost::take(hwnd) {
                s.send(Event::Hosted(ev));
            }
            Some(LRESULT(0))
        }
        _ => None,
    }
}

#[cfg(test)]
#[path = "../../test/messages.rs"]
mod tests;
