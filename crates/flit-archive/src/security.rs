use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

pub(crate) const RESTORED: u32 = 0o777;
pub(crate) const OPENED: u32 = 0o666;

#[cfg_attr(not(unix), allow(unused_variables))]
pub(crate) fn create(path: &Path, mode: u32) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    options.open(path)
}

#[cfg(unix)]
pub(crate) fn hard_links(file: &File) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(file.metadata()?.nlink())
}

#[cfg(windows)]
pub(crate) fn hard_links(file: &File) -> io::Result<u64> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }.map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xFFFF))?;
    Ok(info.nNumberOfLinks as u64)
}

#[cfg(unix)]
pub(crate) fn own_file(path: &Path, created: &std::fs::Metadata) -> io::Result<bool> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let meta = match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        meta => meta?,
    };
    let own = meta.is_file() && meta.nlink() <= 1;
    let mode = meta.mode() & 0o7777;
    let kept = mode & created.mode() & 0o777;
    if own && mode != kept {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(kept))?;
    }
    Ok(own)
}

#[cfg(windows)]
pub(crate) fn own_file(path: &Path, _: &std::fs::Metadata) -> io::Result<bool> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        meta => Ok(meta?.is_file() && hard_links(&File::open(path)?)? <= 1),
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn preserve(from: &File, path: &Path) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;
    let to = OpenOptions::new().write(true).open(path)?;
    let meta = from.metadata()?;
    let target = to.metadata()?;
    if (meta.uid(), meta.gid()) != (target.uid(), target.gid()) && unsafe { libc::fchown(to.as_raw_fd(), meta.uid(), meta.gid()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let name = c"system.posix_acl_access";
    let mut acl = vec![0u8; 65536];
    let size = unsafe { libc::fgetxattr(from.as_raw_fd(), name.as_ptr(), acl.as_mut_ptr().cast(), acl.len()) };
    if size >= 0 {
        if unsafe { libc::fsetxattr(to.as_raw_fd(), name.as_ptr(), acl.as_ptr().cast(), size as usize, 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
    } else {
        let error = io::Error::last_os_error();
        if !matches!(error.raw_os_error(), Some(libc::ENODATA | libc::ENOTSUP)) {
            return Err(error);
        }
        if unsafe { libc::fremovexattr(to.as_raw_fd(), name.as_ptr()) } != 0 {
            let error = io::Error::last_os_error();
            if !matches!(error.raw_os_error(), Some(libc::ENODATA | libc::ENOTSUP)) {
                return Err(error);
            }
        }
    }
    to.set_permissions(meta.permissions())
}

#[cfg(windows)]
pub(crate) fn preserve(from: &File, path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{LocalFree, ERROR_SUCCESS, HANDLE, HLOCAL};
    use windows::Win32::Security::Authorization::{GetSecurityInfo, SetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows::Win32::Security::{GetSecurityDescriptorControl, ACL, DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SE_DACL_PROTECTED, UNPROTECTED_DACL_SECURITY_INFORMATION};
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    let read = unsafe { GetSecurityInfo(HANDLE(from.as_raw_handle()), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, None, None, Some(&mut dacl), None, Some(&mut descriptor)) };
    if read != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(read.0 as i32));
    }
    let mut control = 0u16;
    let mut revision = 0u32;
    let applied = unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) }.map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xFFFF)).and_then(|()| {
        let inheritance = if control & SE_DACL_PROTECTED.0 != 0 { PROTECTED_DACL_SECURITY_INFORMATION } else { UNPROTECTED_DACL_SECURITY_INFORMATION };
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let written = unsafe { SetNamedSecurityInfoW(PCWSTR(wide.as_ptr()), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION | inheritance, None, None, Some(dacl), None) };
        if written == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(written.0 as i32))
        }
    });
    unsafe {
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
    }
    applied
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn preserve(from: &File, path: &Path) -> io::Result<()> {
    std::fs::set_permissions(path, from.metadata()?.permissions())
}

#[cfg(windows)]
pub(crate) fn finish(from: &File, path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::MetadataExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{SetFileAttributesW, FILE_FLAGS_AND_ATTRIBUTES};
    const KEPT: u32 = 0x2 | 0x4 | 0x20 | 0x2000;
    let wanted = from.metadata()?.file_attributes() & KEPT;
    let current = std::fs::metadata(path)?.file_attributes();
    let next = (current & !KEPT) | wanted;
    if next == current {
        return Ok(());
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe { SetFileAttributesW(PCWSTR(wide.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(next)) }.map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xFFFF))
}

#[cfg(not(windows))]
pub(crate) fn finish(_: &File, _: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(windows)]
pub(crate) fn publish(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::MoveFileExW;
    let wide = |path: &Path| path.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    unsafe { MoveFileExW(PCWSTR(wide(from).as_ptr()), PCWSTR(wide(to).as_ptr()), Default::default()) }.map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xFFFF))
}

#[cfg(target_os = "linux")]
pub(crate) fn publish(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let source = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let target = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    if unsafe { libc::renameat2(libc::AT_FDCWD, source.as_ptr(), libc::AT_FDCWD, target.as_ptr(), libc::RENAME_NOREPLACE) } == 0 {
        return Ok(());
    }
    match io::Error::last_os_error() {
        e if matches!(e.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP)) => publish_without_noreplace(from, to),
        e => Err(e),
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn publish_without_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    match std::fs::hard_link(from, to) {
        Ok(()) => {
            return std::fs::remove_file(from).inspect_err(|_| {
                let _ = std::fs::remove_file(to);
            })
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(e),
        Err(_) => {}
    }
    match to.symlink_metadata() {
        Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => std::fs::rename(from, to),
        Err(e) => Err(e),
    }
}

#[derive(PartialEq, Eq, Clone, Copy)]
pub(crate) struct Version(u64, u64, u64, std::time::SystemTime);

pub(crate) fn version(file: &File) -> io::Result<Version> {
    let meta = file.metadata()?;
    #[cfg(unix)]
    let (device, id) = {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    };
    #[cfg(windows)]
    let (device, id) = {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }.map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xFFFF))?;
        (info.dwVolumeSerialNumber as u64, (info.nFileIndexHigh as u64) << 32 | info.nFileIndexLow as u64)
    };
    Ok(Version(device, id, meta.len(), meta.modified()?))
}

pub(crate) fn current(path: &Path) -> io::Result<Version> {
    if !path.symlink_metadata()?.is_file() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    version(&File::open(path)?)
}

pub(crate) fn check(path: &Path, expected: Version) -> io::Result<()> {
    if current(path)? != expected {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    Ok(())
}
