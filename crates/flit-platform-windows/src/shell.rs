use crate::fileops::{is_dir, std_path};
use crate::{com_sta, err};
use flit_core::cmdline::quote_windows;
use flit_core::desktop_ini::DesktopIni;
use flit_core::preview::PropGroup;
use flit_core::ui::{Bitmap, IconKind, IconRequest};
use flit_core::path::PathKind;
use flit_core::provider::Launch;
use flit_core::{FsPath, Location};
use flit_platform::{PlatformError, Shell};
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{ERROR_CANCELLED, HWND, SIZE};
use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetFileAttributesW, FILE_FLAGS_AND_ATTRIBUTES, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM, INVALID_FILE_ATTRIBUTES};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{CreatePopupMenu, DestroyIcon, DestroyMenu, GetForegroundWindow, GetIconInfo, GetWindowThreadProcessId, HICON, ICONINFO, SW_SHOWNORMAL};

pub struct ShellCom {
    lists: Vec<(u32, IImageList)>,
    overlay_folder: Option<(FsPath, Option<OverlayFolder>)>,
}

struct OverlayFolder {
    folder: IShellFolder,
    overlay: IShellIconOverlay,
}

const DRIVE_FIXED: u32 = 3;

pub(crate) fn overlay_allowed(dir: &FsPath) -> bool {
    let Some(letter) = crate::network::letter(dir) else { return false };
    let root: Vec<u16> = format!("{letter}\\").encode_utf16().chain(Some(0)).collect();
    unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) == DRIVE_FIXED }
}

pub(crate) fn overlay_result(hr: windows::core::HRESULT, index: i32) -> Option<u8> {
    (hr == windows::Win32::Foundation::S_OK).then_some(index).and_then(|i| u8::try_from(i).ok()).filter(|i| flit_core::ui::OVERLAY_SLOTS.contains(i))
}

fn launch_commands(runs: &[flit_core::provider::CommandRun], dir: Option<&FsPath>, mut notify: impl FnMut(&str)) -> Result<(), PlatformError> {
    runs.iter().try_for_each(|(argv, env)| {
        let Some((program, args)) = argv.split_first() else { return Ok(()) };
        let args = args.iter().map(|a| quote_windows(a)).collect::<Vec<_>>().join(" ");
        let explorer = program.eq_ignore_ascii_case("explorer.exe") || program.eq_ignore_ascii_case("explorer");
        let started = (explorer && crate::shellwin::explorer_place(&args).is_some_and(crate::shellwin::raise_explorer))
            || shell_execute(&Command { program: program.clone(), args, dir: dir.map(|p| p.display().into_owned()), admin: false }, SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI)?;
        if started && env.iter().any(|(k, v)| k == "FLIT_STARTUP_NOTIFY" && v == "1") {
            notify(&flit_core::tr!(flit_core::i18n::S::UserMenuStarted, program = program));
        }
        Ok(())
    })
}

fn wide(p: &FsPath) -> Vec<u16> {
    p.to_wide(false)
}

pub(crate) fn owner_window() -> Option<HWND> {
    unsafe {
        let hwnd = GetForegroundWindow();
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        (!hwnd.is_invalid() && pid == GetCurrentProcessId()).then_some(hwnd)
    }
}

pub(crate) fn desktop_ini(dir: &FsPath) -> Option<DesktopIni> {
    std::fs::read(std_path(&dir.join(b"desktop.ini"))).ok().map(|b| flit_core::desktop_ini::parse(&b))
}

pub(crate) fn localized_name(dir: &FsPath) -> Option<String> {
    let a = unsafe { GetFileAttributesW(PCWSTR(dir.to_wide(true).as_ptr())) };
    let special = FILE_ATTRIBUTE_READONLY.0 | FILE_ATTRIBUTE_SYSTEM.0;
    if a == INVALID_FILE_ATTRIBUTES || a & FILE_ATTRIBUTE_DIRECTORY.0 == 0 || a & special == 0 {
        return None;
    }
    resolve_name(&desktop_ini(dir)?.name?)
}

pub(crate) fn resolve_name(raw: &str) -> Option<String> {
    static RESOLVED: std::sync::Mutex<Option<std::collections::HashMap<String, Option<String>>>> = std::sync::Mutex::new(None);
    if !raw.starts_with('@') {
        return Some(raw.to_owned());
    }
    let mut resolved = RESOLVED.lock().unwrap_or_else(|e| e.into_inner());
    resolved.get_or_insert_with(Default::default).entry(raw.to_owned()).or_insert_with(|| crate::places::indirect(raw.to_owned())).clone()
}

pub(crate) fn thumbnail_flags(not_local: bool) -> SIIGBF {
    if not_local {
        SIIGBF_THUMBNAILONLY | SIIGBF_INCACHEONLY
    } else {
        SIIGBF_THUMBNAILONLY
    }
}

pub(crate) fn icon_flags(not_local: bool) -> SIIGBF {
    if not_local {
        SIIGBF_ICONONLY | SIIGBF_INCACHEONLY
    } else {
        SIIGBF_ICONONLY
    }
}

pub(crate) fn recent_worthy(path: &FsPath) -> bool {
    matches!(path.kind(), PathKind::Drive | PathKind::Unc) && std::fs::metadata(crate::fileops::std_path(path)).is_ok_and(|m| m.is_file())
}

pub(crate) fn shell_addressable(p: &FsPath) -> Result<(), PlatformError> {
    if p.components().any(|c| c.ends_with(b".") || c.ends_with(b" ")) {
        return Err(PlatformError::new(-1, flit_core::tr_en!(flit_core::i18n::S::ErrorsEngineUnaddressable, path = p.display())));
    }
    Ok(())
}

unsafe fn dib_bits(hbm: HBITMAP) -> Option<(u32, u32, Vec<u8>)> {
    let mut bm = BITMAP::default();
    if GetObjectW(HGDIOBJ(hbm.0), size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as _)) == 0 {
        return None;
    }
    let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
    if w <= 0 || h <= 0 {
        return None;
    }
    let mut bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() }, ..Default::default() };
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let dc = GetDC(None);
    let lines = GetDIBits(dc, hbm, 0, h as u32, Some(buf.as_mut_ptr() as _), &mut bi, DIB_RGB_COLORS);
    ReleaseDC(None, dc);
    (lines == h).then_some((w as u32, h as u32, buf))
}

pub(crate) unsafe fn menu_bitmap(hbm: HBITMAP) -> Option<Bitmap> {
    let (width, height, mut rgba) = dib_bits(hbm)?;
    let opaque = !rgba.as_chunks::<4>().0.iter().any(|p| p[3] != 0);
    for p in rgba.as_chunks_mut::<4>().0.iter_mut() {
        p.swap(0, 2);
        if opaque {
            p[3] = 255;
        }
        let a = p[3];
        p[..3].iter_mut().for_each(|c| *c = (*c).min(a));
    }
    Some(Bitmap { width, height, rgba })
}

fn bgra_to_rgba(px: &mut [u8], premultiply: bool) {
    for p in px.as_chunks_mut::<4>().0.iter_mut() {
        p.swap(0, 2);
        if premultiply {
            let a = p[3] as u32;
            for c in &mut p[..3] {
                *c = ((*c as u32 * a + 127) / 255) as u8;
            }
        }
    }
}

fn box_span(i: u32, dst: u32, src: u32) -> (u32, u32) {
    let start = i * src / dst;
    (start, ((i + 1) * src / dst).max(start + 1))
}

pub(crate) fn unpad(b: Bitmap) -> Bitmap {
    let (mut right, mut bottom) = (0, 0);
    for (k, px) in b.rgba.as_chunks::<4>().0.iter().enumerate() {
        if px[3] != 0 {
            let (x, y) = (k as u32 % b.width.max(1), k as u32 / b.width.max(1));
            (right, bottom) = (right.max(x + 1), bottom.max(y + 1));
        }
    }
    let side = right.max(bottom);
    if side == 0 || side * 2 > b.width.min(b.height) {
        return b;
    }
    let mut rgba = Vec::with_capacity((side * side * 4) as usize);
    for y in 0..side {
        let start = ((y * b.width) * 4) as usize;
        rgba.extend_from_slice(&b.rgba[start..start + (side * 4) as usize]);
    }
    Bitmap { width: side, height: side, rgba }
}

pub(crate) fn fit(b: Bitmap, size: u32) -> Bitmap {
    let (size, longest) = (size.max(1), b.width.max(b.height));
    if longest <= size {
        return b;
    }
    let (dw, dh) = ((b.width * size / longest).max(1), (b.height * size / longest).max(1));
    let mut rgba = Vec::with_capacity((dw * dh * 4) as usize);
    for dy in 0..dh {
        let (y0, y1) = box_span(dy, dh, b.height);
        for dx in 0..dw {
            let (x0, x1) = box_span(dx, dw, b.width);
            let mut sum = [0u32; 4];
            for y in y0..y1 {
                let row = ((y * b.width + x0) * 4) as usize..((y * b.width + x1) * 4) as usize;
                for px in b.rgba[row].as_chunks::<4>().0.iter() {
                    sum.iter_mut().zip(px).for_each(|(s, &v)| *s += v as u32);
                }
            }
            let n = (x1 - x0) * (y1 - y0);
            rgba.extend(sum.map(|s| ((s + n / 2) / n) as u8));
        }
    }
    Bitmap { width: dw, height: dh, rgba }
}

pub(crate) fn stamp(mut base: Bitmap, badge: &Bitmap) -> Bitmap {
    let badge = fit(badge.clone(), base.width.max(base.height));
    let dy = base.height.saturating_sub(badge.height);
    for y in 0..badge.height.min(base.height) {
        for x in 0..badge.width.min(base.width) {
            let s = ((y * badge.width + x) * 4) as usize;
            let d = (((y + dy) * base.width + x) * 4) as usize;
            let keep = 255 - u32::from(badge.rgba[s + 3]);
            for c in 0..4 {
                base.rgba[d + c] = (u32::from(badge.rgba[s + c]) + (u32::from(base.rgba[d + c]) * keep + 127) / 255).min(255) as u8;
            }
        }
    }
    base
}

pub(crate) fn overlaid(kind: IconKind, path: &FsPath) -> bool {
    matches!(kind, IconKind::File | IconKind::CustomFolder) && matches!(path.kind(), PathKind::Drive | PathKind::Unc)
}

unsafe fn bind_overlay_folder(dir: &FsPath) -> Option<OverlayFolder> {
    let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide(dir).as_ptr()), None).ok()?;
    let folder: IShellFolder = item.BindToHandler(None, &BHID_SFObject).ok()?;
    let overlay = folder.cast::<IShellIconOverlay>().ok()?;
    Some(OverlayFolder { folder, overlay })
}

unsafe fn icon_bitmap(icon: HICON) -> Option<Bitmap> {
    let mut ii = ICONINFO::default();
    let got = GetIconInfo(icon, &mut ii).is_ok();
    let _ = DestroyIcon(icon);
    if !got {
        return None;
    }
    let color = dib_bits(ii.hbmColor);
    let mask = dib_bits(ii.hbmMask);
    let _ = DeleteObject(HGDIOBJ(ii.hbmColor.0));
    let _ = DeleteObject(HGDIOBJ(ii.hbmMask.0));
    let (width, height, mut rgba) = color?;
    if !rgba.as_chunks::<4>().0.iter().any(|p| p[3] != 0) {
        let (_, _, m) = mask?;
        for (p, m) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(m.as_chunks::<4>().0.iter()) {
            p[3] = if m[0] == 0 { 255 } else { 0 };
        }
    }
    bgra_to_rgba(&mut rgba, true);
    Some(Bitmap { width, height, rgba })
}

impl ShellCom {
    fn list_for(&mut self, size: u32) -> Option<&IImageList> {
        if self.lists.is_empty() {
            for id in [SHIL_SMALL, SHIL_LARGE, SHIL_EXTRALARGE, SHIL_JUMBO] {
                if let Ok(list) = unsafe { SHGetImageList::<IImageList>(id as i32) } {
                    let (mut cx, mut cy) = (0, 0);
                    if unsafe { list.GetIconSize(&mut cx, &mut cy) }.is_ok() {
                        self.lists.push((cx as u32, list));
                    }
                }
            }
            self.lists.sort_by_key(|l| l.0);
        }
        self.lists.iter().find(|l| l.0 >= size).or(self.lists.last()).map(|l| &l.1)
    }

    fn bin_icon(&mut self, size: u32) -> Option<Bitmap> {
        let kind = if crate::recycle::full(&crate::recycle::roots()) { SIID_RECYCLERFULL } else { SIID_RECYCLER };
        let mut info = SHSTOCKICONINFO { cbSize: size_of::<SHSTOCKICONINFO>() as u32, ..Default::default() };
        unsafe { SHGetStockIconInfo(kind, SHGSI_SYSICONINDEX, &mut info) }.ok()?;
        let icon = unsafe { self.list_for(size)?.GetIcon(info.iSysImageIndex, ILD_TRANSPARENT.0) }.ok()?;
        unsafe { icon_bitmap(icon) }.map(|b| fit(unpad(b), size))
    }

    fn generic_icon(&mut self, path: &FsPath, dir: bool, size: u32) -> Option<Bitmap> {
        let attrs = if dir { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_NORMAL };
        let w = wide(path);
        let mut info = SHFILEINFOW::default();
        let ok = unsafe { SHGetFileInfoW(PCWSTR(w.as_ptr()), attrs, Some(&mut info), size_of::<SHFILEINFOW>() as u32, SHGFI_SYSICONINDEX | SHGFI_USEFILEATTRIBUTES) };
        if ok == 0 {
            return None;
        }
        let list = self.list_for(size)?;
        let icon = unsafe { list.GetIcon(info.iIcon, ILD_TRANSPARENT.0) }.ok()?;
        unsafe { icon_bitmap(icon) }.map(|b| fit(unpad(b), size))
    }

    fn slot_bitmap(&mut self, slot: u8, size: u32) -> Option<Bitmap> {
        let list = self.list_for(size)?;
        let image = unsafe { list.GetOverlayImage(i32::from(slot)) }.ok()?;
        let icon = unsafe { list.GetIcon(image, ILD_TRANSPARENT.0) }.ok()?;
        unsafe { icon_bitmap(icon) }
    }

    fn overlay_folder(&mut self, dir: &FsPath) -> Option<&OverlayFolder> {
        if self.overlay_folder.as_ref().is_none_or(|(d, _)| d != dir) {
            let bound = if overlay_allowed(dir) { unsafe { bind_overlay_folder(dir) } } else { None };
            self.overlay_folder = Some((dir.clone(), bound));
        }
        self.overlay_folder.as_ref().and_then(|(_, f)| f.as_ref())
    }

    pub(crate) fn overlay(&mut self, path: &FsPath, size: u32) -> Option<Bitmap> {
        let w = wide(path);
        let mut info = SHFILEINFOW::default();
        let flags = SHGFI_ICON | SHGFI_SMALLICON | SHGFI_SYSICONINDEX | SHGFI_OVERLAYINDEX;
        let ok = unsafe { SHGetFileInfoW(PCWSTR(w.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(0), Some(&mut info), size_of::<SHFILEINFOW>() as u32, flags) };
        if !info.hIcon.is_invalid() {
            let _ = unsafe { DestroyIcon(info.hIcon) };
        }
        let index = ((info.iIcon as u32 >> 24) & 0xFF) as u8;
        if ok == 0 || index == 0 {
            return None;
        }
        self.slot_bitmap(index, size)
    }

    pub(crate) fn overlay_index(&mut self, path: &FsPath) -> Option<u8> {
        let dir = path.parent()?;
        let name = path.file_name().to_vec();
        let f = self.overlay_folder(&dir)?;
        let mut w = Vec::new();
        flit_core::name::to_utf16(&name, &mut w);
        w.push(0);
        unsafe {
            let mut pidl: *mut windows::Win32::UI::Shell::Common::ITEMIDLIST = std::ptr::null_mut();
            f.folder.ParseDisplayName(HWND::default(), None, PCWSTR(w.as_ptr()), None, &mut pidl, std::ptr::null_mut()).ok()?;
            if pidl.is_null() {
                return None;
            }
            let mut index = 0i32;
            let hr = (Interface::vtable(&f.overlay).GetOverlayIndex)(Interface::as_raw(&f.overlay), pidl, &mut index);
            windows::Win32::System::Com::CoTaskMemFree(Some(pidl as _));
            overlay_result(hr, index)
        }
    }

    fn item_image(&self, path: &FsPath, size: u32, flags: SIIGBF) -> Option<Bitmap> {
        unsafe {
            let factory: IShellItemImageFactory = match path.kind() {
                PathKind::Shell => crate::namespace::item(path).ok()?.cast().ok()?,
                PathKind::Computer => SHCreateItemFromParsingName(w!("shell:MyComputerFolder"), None).ok()?,
                _ => SHCreateItemFromParsingName(PCWSTR(wide(path).as_ptr()), None).ok()?,
            };
            let image = factory.GetImage(SIZE { cx: size as i32, cy: size as i32 }, flags);
            crate::crash::rearm();
            let hbm = image.ok()?;
            let bits = dib_bits(hbm);
            let _ = DeleteObject(HGDIOBJ(hbm.0));
            let (width, height, mut rgba) = bits?;
            if !rgba.as_chunks::<4>().0.iter().any(|p| p[3] != 0) {
                rgba.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255);
            }
            bgra_to_rgba(&mut rgba, true);
            let bitmap = Bitmap { width, height, rgba };
            Some(fit(if flags.0 & SIIGBF_ICONONLY.0 != 0 { unpad(bitmap) } else { bitmap }, size))
        }
    }
}

impl Shell for ShellCom {
    const ICON_OVERLAYS: bool = true;

    fn new() -> Result<Self, PlatformError> {
        com_sta();
        crate::engine::start_pending_recovery();
        static INIT: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = INIT.lock().unwrap_or_else(|e| e.into_inner());
        let mut shell = Self { lists: Vec::new(), overlay_folder: None };
        shell.list_for(0);
        let mut info = SHFILEINFOW::default();
        unsafe { SHGetFileInfoW(w!("x"), FILE_ATTRIBUTE_NORMAL, Some(&mut info), size_of::<SHFILEINFOW>() as u32, SHGFI_SYSICONINDEX | SHGFI_USEFILEATTRIBUTES) };
        Ok(shell)
    }

    fn icon(&mut self, req: &IconRequest) -> Option<Bitmap> {
        if let Some(path) = flit_core::location::wsl_drive_path(req.path.as_bytes()) {
            return self.icon(&IconRequest { path, ..req.clone() });
        }
        let base = match req.kind {
            IconKind::Type => self.generic_icon(&req.path, false, req.size),
            IconKind::Folder => self.generic_icon(&req.path, true, req.size),
            IconKind::Volume => match Location::from_local(req.path.clone()) {
                Location::Wsl { distro, .. } => crate::places::wsl_shortcut(&distro).and_then(|lnk| self.item_image(&lnk, req.size, SIIGBF_ICONONLY)),
                _ => self.item_image(&req.path, req.size, SIIGBF_ICONONLY).or_else(|| self.generic_icon(&req.path, false, req.size)),
            },
            IconKind::Place if req.path.kind() == PathKind::RecycleBin => self.bin_icon(req.size).or_else(|| self.item_image(&req.path, req.size, SIIGBF_ICONONLY)),
            IconKind::Place => self.item_image(&req.path, req.size, SIIGBF_ICONONLY).or_else(|| self.generic_icon(&req.path, true, req.size)),
            IconKind::File => self.item_image(&req.path, req.size, icon_flags(crate::fs::not_local(&req.path))).or_else(|| self.generic_icon(&req.path, false, req.size)),
            IconKind::CustomFolder => desktop_ini(&req.path).filter(|ini| ini.icon).and_then(|_| self.item_image(&req.path, req.size, SIIGBF_ICONONLY)).or_else(|| self.generic_icon(&req.path, true, req.size)),
            IconKind::Thumbnail => self.thumbnail(req),
            IconKind::Content | IconKind::LinkEmblem | IconKind::UnreadableEmblem => None,
        }?;
        let badge = if overlaid(req.kind, &req.path) { self.overlay(&req.path, req.size) } else { None };
        Some(match badge {
            Some(b) => stamp(base, &b),
            None => base,
        })
    }

    fn overlay_slot(&mut self, path: &FsPath) -> Option<u8> {
        self.overlay_index(path)
    }

    fn overlay_image(&mut self, slot: u8, size: u32) -> Option<Bitmap> {
        self.slot_bitmap(slot, size).map(|b| fit(b, size))
    }

    fn thumbnail(&mut self, req: &IconRequest) -> Option<Bitmap> {
        let path = flit_core::location::wsl_drive_path(req.path.as_bytes()).unwrap_or_else(|| req.path.clone());
        self.item_image(&path, req.size, thumbnail_flags(crate::fs::not_local(&path)))
    }

    fn type_name(&mut self, ext: &[u8]) -> Option<String> {
        let mut name = b"x.".to_vec();
        name.extend_from_slice(ext);
        let mut w = Vec::new();
        flit_core::name::to_utf16(&name, &mut w);
        w.push(0);
        let mut info = SHFILEINFOW::default();
        let ok = unsafe { SHGetFileInfoW(PCWSTR(w.as_ptr()), FILE_ATTRIBUTE_NORMAL, Some(&mut info), size_of::<SHFILEINFOW>() as u32, SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES) };
        if ok == 0 {
            return None;
        }
        let n = info.szTypeName.iter().position(|&c| c == 0).unwrap_or(info.szTypeName.len());
        Some(String::from_utf16_lossy(&info.szTypeName[..n])).filter(|s| !s.is_empty())
    }

    fn open(&mut self, path: &FsPath) -> Result<(), PlatformError> {
        shell_addressable(path)?;
        let file = wide(path);
        let dir = path.parent().filter(|p| p.kind() != PathKind::Computer).map(|p| wide(&p));
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_LOG_USAGE,
            hwnd: owner_window().unwrap_or_default(),
            lpFile: PCWSTR(file.as_ptr()),
            lpDirectory: dir.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        unsafe { ShellExecuteExW(&mut info) }.map_err(err)?;
        if recent_worthy(path) {
            unsafe { SHAddToRecentDocs(SHARD_PATHW.0 as u32, Some(file.as_ptr().cast())) };
        }
        Ok(())
    }

    fn launch(&mut self, launch: &Launch) -> Result<(), PlatformError> {
        match launch {
            Launch::Eject(drive) => return eject(drive),
            Launch::MapDrive(prefill) => return crate::network::map_dialog(prefill.as_ref()),
            Launch::Disconnect(drive) => return crate::network::disconnect_dialog(drive.as_ref()),
            Launch::Wallpaper(image) => return crate::install::wallpaper(image),
            Launch::Command { runs, dir } => {
                let owner = owner_window().unwrap_or_default();
                return launch_commands(runs, dir.as_ref(), |text| crate::toast::notify(owner, &flit_core::redact::passwords(text)));
            }
            Launch::Run { program, args, .. } if program.eq_ignore_ascii_case("explorer.exe") && crate::shellwin::explorer_place(args).is_some_and(crate::shellwin::raise_explorer) => return Ok(()),
            _ => {}
        }
        commands(launch, windows_terminal().as_deref()).iter().try_for_each(|c| execute(c).map(|_| ()))
    }

    fn mount(&mut self, device: &FsPath) -> Result<FsPath, PlatformError> {
        crate::network::reconnect(device)
    }

    fn connect(&mut self, uri: &str) -> Result<FsPath, PlatformError> {
        let path = crate::network::server_path(uri).map_err(|scheme| PlatformError::new(-1, flit_core::tr_en!(flit_core::i18n::S::ErrorsEngineServerScheme, scheme = scheme)))?;
        crate::network::remember_ftp(&path, uri);
        Ok(path)
    }

    fn shortcut_folder(&mut self, link: &FsPath) -> Option<FsPath> {
        unsafe { link_target(link) }.filter(is_dir)
    }

    fn link_target(&mut self, link: &FsPath) -> Option<FsPath> {
        unsafe { link_target(link) }
    }

    fn preview_image(&mut self, path: &FsPath, max: u32) -> Option<Bitmap> {
        crate::preview::decode_image(&flit_core::location::wsl_drive_path(path.as_bytes()).unwrap_or_else(|| path.clone()), max)
    }

    fn poster(&mut self, path: &FsPath, size: u32) -> Option<Bitmap> {
        let path = flit_core::location::wsl_drive_path(path.as_bytes()).unwrap_or_else(|| path.clone());
        self.item_image(&path, size, thumbnail_flags(crate::fs::not_local(&path)))
    }

    fn column_props(&mut self, path: &FsPath) -> flit_core::listing::ColumnValues {
        crate::preview::column_props(path)
    }

    fn properties(&mut self, path: &FsPath) -> Vec<PropGroup> {
        crate::preview::properties(path)
    }

    fn inspector_values(&mut self, path: &FsPath, keys: &[(&str, flit_core::i18n::S)]) -> Vec<(String, String)> {
        crate::preview::inspector_values(path, keys)
    }

    fn summary(&mut self, path: &FsPath) -> Vec<(String, String)> {
        crate::preview::summary(path)
    }

    fn signature(&mut self, path: &FsPath) -> Vec<(String, String)> {
        crate::signature::rows(path)
    }

    fn preview_handler(&mut self, ext: &[u8]) -> Option<String> {
        crate::preview::handler(ext)
    }

    fn pdf_document(&mut self, req: &flit_core::preview::PreviewRequest) -> Option<flit_core::preview::pdf::Document> {
        crate::pdf::document(req).map(|pages| flit_core::preview::pdf::Document { pages, ..Default::default() })
    }

    fn pdf_page(&mut self, req: &flit_core::preview::PreviewRequest, page: u32, tile: Option<flit_core::preview::pdf::Tile>) -> Option<Bitmap> {
        crate::pdf::page(req, page, tile)
    }

    fn quick_view(&mut self, path: &FsPath) -> bool {
        crate::preview::quick_view(path)
    }

    fn browse(&mut self, exts: &[&str], folder: bool, start: Option<&FsPath>) -> Option<FsPath> {
        let spec: Vec<u16> = exts.iter().map(|e| format!("*.{e}")).collect::<Vec<_>>().join(";").encode_utf16().chain(Some(0)).collect();
        unsafe {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            let pick = if folder { FOS_PICKFOLDERS } else { FOS_FILEMUSTEXIST };
            dialog.SetOptions(dialog.GetOptions().ok()? | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | pick).ok()?;
            if !exts.is_empty() {
                dialog.SetFileTypes(&[windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC { pszName: PCWSTR(spec.as_ptr()), pszSpec: PCWSTR(spec.as_ptr()) }]).ok()?;
            }
            if let Some(item) = start.and_then(|dir| SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(wide(dir).as_ptr()), None).ok()) {
                let _ = dialog.SetFolder(&item);
            }
            dialog.Show(owner_window()).ok()?;
            let chosen = dialog.GetResult().ok()?;
            FsPath::from_utf16(&crate::take_pwstr(chosen.GetDisplayName(SIGDN_FILESYSPATH).ok()?)?)
        }
    }
}

const WSL_RUN_SCRIPT: &str = r#"cd -- "$1" || exit; "$2"; echo; exec "${SHELL:-/bin/sh}""#;

#[derive(Debug, PartialEq)]
pub(crate) struct Command {
    pub program: String,
    pub args: String,
    pub dir: Option<String>,
    pub admin: bool,
}

fn quote_path(s: &str) -> String {
    if !s.is_empty() && !s.contains([' ', '\t']) {
        return s.to_owned();
    }
    let trailing = s.len() - s.trim_end_matches('\\').len();
    format!("\"{s}{}\"", "\\".repeat(trailing))
}

fn wsl_args(distro: &str, path: &str) -> String {
    format!("-d {} --cd {}", quote_path(distro), quote_path(path))
}

fn run_in_terminal(program: &FsPath, terminal: Option<&str>) -> Option<Command> {
    let dir = program.parent()?;
    if let (Location::Wsl { distro, path }, Location::Wsl { path: folder, .. }) = (Location::from_local(program.clone()), Location::from_local(dir.clone())) {
        let (path, folder) = (path.display().into_owned(), folder.display().into_owned());
        let args = format!("{} --exec sh -c {} flit {} {}", wsl_args(&distro, &folder), quote_windows(WSL_RUN_SCRIPT), quote_windows(&folder), quote_windows(&path));
        return Some(Command { program: "wsl.exe".into(), args, dir: None, admin: false });
    }
    let (path, folder) = (program.display().into_owned(), dir.display().into_owned());
    let script = program.as_bytes().rsplit(|&b| b == b'.').next().is_some_and(|ext| ext.eq_ignore_ascii_case(b"ps1"));
    let (program, args) = match script {
        true => ("powershell.exe", format!("-NoLogo -NoExit -File \"{path}\"")),
        false => ("cmd.exe", format!("/k call \"{path}\"")),
    };
    Some(terminal_line(&folder, program, &args, terminal))
}

fn terminal_line(folder: &str, program: &str, args: &str, terminal: Option<&str>) -> Command {
    match terminal {
        Some(wt) => Command { program: wt.to_owned(), args: format!("new-tab -d {} {} {}", quote_path(&folder.replace(';', r"\;")), quote_path(&program.replace(';', r"\;")), args.replace(';', r"\;")), dir: None, admin: false },
        None => Command { program: program.into(), args: args.into(), dir: Some(folder.into()), admin: false },
    }
}

fn run_terminal_command(dir: &FsPath, argv: &[String], terminal: Option<&str>) -> Option<Command> {
    if argv.is_empty() {
        return None;
    }
    let script = argv.iter().map(|arg| format!("'{}'", arg.replace('\'', "''"))).collect::<Vec<_>>().join(" ");
    let utf16: Vec<u8> = format!("& {script}").encode_utf16().flat_map(u16::to_le_bytes).collect();
    let command = flit_core::update::base64_encode(&utf16);
    let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()));
    let program = system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    Some(terminal_line(&dir.display(), &program.to_string_lossy(), &format!("-NoLogo -NoProfile -NoExit -EncodedCommand {command}"), terminal))
}

pub(crate) fn commands(launch: &Launch, terminal: Option<&str>) -> Vec<Command> {
    let text = |p: &FsPath| p.display().into_owned();
    match launch {
        Launch::With { program, args } => {
            let args = args.iter().map(|a| quote_path(&text(a))).collect::<Vec<_>>().join(" ");
            vec![Command { program: text(program), args, dir: program.parent().map(|d| text(&d)), admin: false }]
        }
        Launch::Run { program, args, dir } => vec![Command { program: program.clone(), args: args.clone(), dir: dir.as_ref().map(text), admin: false }],
        Launch::Terminal { dirs, admin } => match terminal {
            Some(wt) => {
                let tab = |d: &FsPath| match Location::from_local(d.clone()) {
                    Location::Wsl { distro, path } => format!("new-tab wsl.exe {}", wsl_args(&distro, &text(&path).replace(';', r"\;"))),
                    _ => format!("new-tab -d {}", quote_path(&text(d).replace(';', r"\;"))),
                };
                vec![Command { program: wt.to_owned(), args: dirs.iter().map(tab).collect::<Vec<_>>().join(" ; "), dir: None, admin: *admin }]
            }
            None => dirs
                .iter()
                .map(|d| match Location::from_local(d.clone()) {
                    Location::Wsl { distro, path } => Command { program: "wsl.exe".into(), args: wsl_args(&distro, &text(&path)), dir: None, admin: *admin },
                    _ => Command { program: "cmd.exe".into(), args: format!("/k pushd \"{}\"", text(d)), dir: None, admin: *admin },
                })
                .collect(),
        },
        Launch::RunInTerminal { program } => run_in_terminal(program, terminal).into_iter().collect(),
        Launch::RunInTerminalCommand { dir, argv } => run_terminal_command(dir, argv, terminal).into_iter().collect(),
        Launch::Eject(_)
        | Launch::Unmount(_)
        | Launch::Mount(_)
        | Launch::Unlock { .. }
        | Launch::MapDrive(_)
        | Launch::Disconnect(_)
        | Launch::ConnectServer(_)
        | Launch::ConnectAndSaveServer(_)
        | Launch::ConnectNetwork { .. }
        | Launch::Reveal { .. }
        | Launch::ChooseApp { .. }
        | Launch::SetDefault { .. }
        | Launch::Custom { .. }
        | Launch::Execute(_)
        | Launch::Display(_)
        | Launch::Print(_)
        | Launch::FileManager(_)
        | Launch::Command { .. }
        | Launch::Wallpaper(_) => Vec::new(),
    }
}

fn eject(drive: &FsPath) -> Result<(), PlatformError> {
    com_sta();
    let hwnd = owner_window().unwrap_or_default();
    let menu: IContextMenu = crate::context_menu::Pidls::parse(std::slice::from_ref(drive))?.ui_object(hwnd)?;
    unsafe {
        let popup = CreatePopupMenu().map_err(err)?;
        let queried = menu.QueryContextMenu(popup, 0, 1, 0x7FFF, CMF_NORMAL);
        let info = CMINVOKECOMMANDINFO { cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32, hwnd, lpVerb: windows::core::s!("eject"), nShow: SW_SHOWNORMAL.0, ..Default::default() };
        let result = queried.ok().and_then(|_| menu.InvokeCommand(&info)).map_err(err);
        let _ = DestroyMenu(popup);
        result
    }
}

fn windows_terminal() -> Option<String> {
    if !windows_terminal_is_default() {
        return None;
    }
    let wt = std::path::Path::new(&std::env::var_os("LOCALAPPDATA")?).join(r"Microsoft\WindowsApps\wt.exe");
    std::fs::symlink_metadata(&wt).is_ok().then(|| wt.to_string_lossy().into_owned())
}

pub(crate) fn windows_terminal_is_default() -> bool {
    let choice = crate::integration::read(windows::Win32::System::Registry::HKEY_CURRENT_USER, r"Console\%%Startup", "DelegationTerminal").map(|(_, data)| {
        let units: Vec<u16> = data.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
        String::from_utf16_lossy(&units)
    });
    default_terminal_is_windows_terminal(choice.as_deref())
}

pub(crate) fn default_terminal_is_windows_terminal(choice: Option<&str>) -> bool {
    const WINDOWS_DECIDES: &str = "{00000000-0000-0000-0000-000000000000}";
    const WINDOWS_TERMINAL: [&str; 2] = ["{E12CFF52-A866-4C77-9A90-F570A7AA2C6B}", "{86633F1F-6454-40EC-89CE-DA4EBA977EE2}"];
    match choice.map(str::trim).filter(|c| !c.is_empty()) {
        None => true,
        Some(c) => c.eq_ignore_ascii_case(WINDOWS_DECIDES) || WINDOWS_TERMINAL.iter().any(|t| t.eq_ignore_ascii_case(c)),
    }
}

fn launch_accepted(result: windows::core::Result<()>) -> Result<bool, PlatformError> {
    match result {
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => Ok(false),
        r => r.map(|_| true).map_err(err),
    }
}

fn execute(c: &Command) -> Result<bool, PlatformError> {
    shell_execute(c, SEE_MASK_NOASYNC)
}

fn shell_execute(c: &Command, mask: u32) -> Result<bool, PlatformError> {
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (file, args, dir) = (wide(&c.program), wide(&c.args), c.dir.as_deref().map(wide));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: mask,
        hwnd: owner_window().unwrap_or_default(),
        lpVerb: if c.admin { w!("runas") } else { PCWSTR::null() },
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        lpDirectory: dir.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    launch_accepted(unsafe { ShellExecuteExW(&mut info) })
}

pub(crate) unsafe fn link_target(link: &FsPath) -> Option<FsPath> {
    let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
    sl.cast::<IPersistFile>().ok()?.Load(PCWSTR(wide(link).as_ptr()), STGM_READ).ok()?;
    let mut buf = [0u16; 1024];
    sl.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
    let n = buf.iter().position(|&c| c == 0)?;
    FsPath::from_utf16(&buf[..n])
}

#[cfg(test)]
#[path = "../test/shell.rs"]
pub(crate) mod tests;
