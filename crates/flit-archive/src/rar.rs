use crate::{corrupt, io_error, password_error};
use flit_core::archive::Secret;
use flit_platform::PlatformError;
use std::os::raw::c_int;
use std::path::Path;
use std::ptr::{self, NonNull};
use unrar_ng_sys as sys;

#[cfg(unix)]
use sys::RARProcessFile as process_file;
#[cfg(windows)]
use sys::RARProcessFileW as process_file;

const HOST_WINDOWS: u32 = 2;
const REPARSE_POINT: u32 = 0x400;
const NO_REDIRECT: u32 = 0;
const HARD_LINK: u32 = 4;
const FILE_COPY: u32 = 5;

struct Session<'a> {
    password: &'a [sys::WCHAR],
    data: &'a mut dyn FnMut(&[u8]) -> bool,
}

extern "C" fn callback(message: sys::UINT, session: sys::LPARAM, first: sys::LPARAM, second: sys::LPARAM) -> c_int {
    const CONTINUE: c_int = 0;
    const STOP: c_int = -1;
    let length = usize::try_from(second).unwrap_or(0);
    match message {
        sys::UCM_CHANGEVOLUMEW if second == sys::RAR_VOL_ASK => STOP,
        sys::UCM_PROCESSDATA if length > 0 => {
            let (session, data) = unsafe { (&mut *(session as *mut Session<'_>), std::slice::from_raw_parts(first as *const u8, length)) };
            if (session.data)(data) {
                CONTINUE
            } else {
                STOP
            }
        }
        sys::UCM_NEEDPASSWORDW if length > 0 => {
            let (session, buffer) = unsafe { (&*(session as *const Session<'_>), std::slice::from_raw_parts_mut(first as *mut sys::WCHAR, length)) };
            buffer.fill(0);
            let kept = session.password.len().min(length - 1);
            buffer[..kept].copy_from_slice(&session.password[..kept]);
            CONTINUE
        }
        _ => CONTINUE,
    }
}

#[cfg(windows)]
fn wide(text: &str) -> Vec<sys::WCHAR> {
    text.encode_utf16().collect()
}

#[cfg(unix)]
fn wide(text: &str) -> Vec<sys::WCHAR> {
    text.chars().map(|c| c as sys::WCHAR).collect()
}

#[cfg(windows)]
fn text(wide: &[sys::WCHAR]) -> String {
    String::from_utf16_lossy(wide)
}

#[cfg(unix)]
fn text(wide: &[sys::WCHAR]) -> String {
    wide.iter().map(|&c| char::from_u32(c as u32).unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
}

#[cfg(windows)]
fn native(path: &Path) -> Result<Vec<u16>, PlatformError> {
    use std::os::windows::ffi::OsStrExt;
    let path: Vec<u16> = path.as_os_str().encode_wide().collect();
    if path.contains(&0) {
        return Err(io_error(std::io::ErrorKind::InvalidInput.into()));
    }
    Ok([path, vec![0]].concat())
}

#[cfg(unix)]
fn native(path: &Path) -> Result<std::ffi::CString, PlatformError> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|e| io_error(e.into()))
}

#[derive(Clone, Copy)]
#[repr(u32)]
pub(crate) enum Mode {
    List = sys::RAR_OM_LIST,
    Process = sys::RAR_OM_EXTRACT,
}

pub(crate) struct Header {
    pub(crate) name: String,
    pub(crate) size: u64,
    pub(crate) dos_time: u32,
    pub(crate) dir: bool,
    pub(crate) split_before: bool,
    pub(crate) link: bool,
    pub(crate) redirected: bool,
}

impl Header {
    fn new(raw: &sys::HeaderDataEx) -> Self {
        let name = raw.filename_w;
        let length = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        Self {
            name: text(&name[..length]),
            size: u64::from(raw.unp_size_high) << 32 | u64::from(raw.unp_size),
            dos_time: raw.file_time,
            dir: raw.flags & sys::RHDF_DIRECTORY != 0,
            split_before: raw.flags & sys::RHDF_SPLITBEFORE != 0,
            link: match raw.redir_type {
                NO_REDIRECT => raw.host_os == HOST_WINDOWS && raw.file_attr & REPARSE_POINT != 0,
                HARD_LINK | FILE_COPY => false,
                _ => true,
            },
            redirected: raw.redir_type != NO_REDIRECT,
        }
    }
}

pub(crate) struct Rar {
    handle: NonNull<sys::Handle>,
    password: Vec<sys::WCHAR>,
    encrypted: bool,
    size: u64,
    pub(crate) solid: bool,
}

impl Drop for Rar {
    fn drop(&mut self) {
        unsafe { sys::RARCloseArchive(self.handle.as_ptr()) };
    }
}

impl Rar {
    pub(crate) fn open(path: &Path, password: Option<&Secret>, mode: Mode) -> Result<Self, PlatformError> {
        let path = native(path)?;
        let password = password.map(|p| wide(&p.0)).unwrap_or_default();
        let mut session = Session { password: &password, data: &mut |_| true };
        let mut request = sys::OpenArchiveDataEx::new(path.as_ptr(), mode as u32);
        request.callback = Some(callback);
        request.user_data = &raw mut session as sys::LPARAM;
        let handle = unsafe { sys::RAROpenArchiveEx(&raw mut request) };
        let archive = NonNull::new(handle.cast_mut()).map(|handle| Self { handle, encrypted: false, size: 0, solid: request.flags & sys::ROADF_SOLID != 0, password: password.clone() });
        match (archive, request.open_result as c_int) {
            (Some(archive), sys::ERAR_SUCCESS) => Ok(archive),
            (_, code) => Err(error(code, false, !password.is_empty())),
        }
    }

    fn call(&mut self, data: &mut dyn FnMut(&[u8]) -> bool, run: impl FnOnce(*const sys::Handle) -> c_int) -> c_int {
        let handle = self.handle.as_ptr();
        let mut session = Session { password: &self.password, data };
        unsafe { sys::RARSetCallback(handle, Some(callback), &raw mut session as sys::LPARAM) };
        run(handle)
    }

    fn error(&self, code: c_int) -> PlatformError {
        error(code, self.encrypted, !self.password.is_empty())
    }

    pub(crate) fn next(&mut self) -> Result<Option<Header>, PlatformError> {
        let mut raw = sys::HeaderDataEx::default();
        self.encrypted = false;
        match self.call(&mut |_| true, |handle| unsafe { sys::RARReadHeaderEx(handle, &raw mut raw) }) {
            sys::ERAR_SUCCESS => {
                self.encrypted = raw.flags & sys::RHDF_ENCRYPTED != 0;
                let header = Header::new(&raw);
                self.size = header.size;
                Ok(Some(header))
            }
            sys::ERAR_END_ARCHIVE => Ok(None),
            code => Err(self.error(code)),
        }
    }

    fn process(&mut self, operation: c_int, target: Option<&Path>, data: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), PlatformError> {
        let target = target.map(native).transpose()?;
        let target = target.as_ref().map_or(ptr::null(), |t| t.as_ptr());
        match self.call(data, |handle| unsafe { process_file(handle, operation, ptr::null(), target) }) {
            sys::ERAR_SUCCESS => Ok(()),
            code => Err(self.error(code)),
        }
    }

    fn deliver(&mut self, operation: c_int, target: Option<&Path>, data: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), PlatformError> {
        let mut left = self.size;
        self.process(operation, target, &mut |chunk| {
            let own = &chunk[..usize::try_from(left).map_or(chunk.len(), |left| left.min(chunk.len()))];
            left -= own.len() as u64;
            data(own)
        })?;
        if left == 0 {
            Ok(())
        } else {
            Err(self.error(sys::ERAR_BAD_DATA))
        }
    }

    pub(crate) fn skip(&mut self, going: &mut dyn FnMut() -> bool) -> Result<(), PlatformError> {
        self.process(if self.solid { sys::RAR_TEST } else { sys::RAR_SKIP }, None, &mut |_| going())
    }

    pub(crate) fn read(&mut self, data: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), PlatformError> {
        self.deliver(sys::RAR_TEST, None, data)
    }

    pub(crate) fn extract(&mut self, target: &Path, data: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), PlatformError> {
        self.deliver(sys::RAR_EXTRACT, Some(target), data)
    }
}

fn error(code: c_int, encrypted: bool, had_password: bool) -> PlatformError {
    let reason = match code {
        sys::ERAR_MISSING_PASSWORD => return password_error(had_password),
        sys::ERAR_BAD_PASSWORD => return password_error(true),
        sys::ERAR_BAD_DATA if encrypted && had_password => return password_error(true),
        sys::ERAR_NO_MEMORY => "not enough memory",
        sys::ERAR_BAD_DATA => "damaged data",
        sys::ERAR_BAD_ARCHIVE => "damaged archive",
        sys::ERAR_UNKNOWN_FORMAT => "unknown format or encryption",
        sys::ERAR_EOPEN => "a volume cannot be opened",
        sys::ERAR_ECREATE => "the file cannot be created",
        sys::ERAR_EREAD => "read error",
        sys::ERAR_EWRITE => "write error",
        sys::ERAR_LARGE_DICT => "the dictionary is too large",
        code => return corrupt(&format!("The RAR archive cannot be read (error {code})")),
    };
    corrupt(&format!("The RAR archive cannot be read: {reason}"))
}

#[cfg(test)]
#[path = "../test/rar_callback.rs"]
mod tests;
