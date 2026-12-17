use flit_core::preview::document::{Extract, HEADER};
use flit_core::FsPath;
use std::ffi::OsStr;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

pub(crate) const COMMAND: &str = "--preview-document-worker";
const MEMORY_LIMIT: usize = 512 << 20;
const TIMEOUT: Duration = Duration::from_secs(6);
const OUTPUT_LIMIT: u64 = 1 << 20;

pub(super) fn read(path: &FsPath, current: impl Fn() -> bool) -> Option<Extract> {
    let path = super::std_path(path);
    let (status, bytes) = super::child::run(COMMAND, &[path.as_os_str()], OUTPUT_LIMIT, TIMEOUT, Some(MEMORY_LIMIT), current)?;
    if !status.success() {
        return None;
    }
    let (extract, rest) = postcard::take_from_bytes::<Extract>(bytes.strip_prefix(HEADER)?).ok()?;
    rest.is_empty().then_some(extract)
}

pub(crate) fn serve(path: Option<&OsStr>) -> i32 {
    #[cfg(windows)]
    {
        use std::io::Read;
        let mut ready = [0];
        if std::io::stdin().lock().read_exact(&mut ready).is_err() || ready != [1] {
            return 1;
        }
    }
    let Some(extract) = path.and_then(|p| flit_fileinfo::document(Path::new(p))) else { return 1 };
    let Ok(bytes) = postcard::to_stdvec(&extract) else { return 1 };
    let mut out = std::io::stdout().lock();
    i32::from(out.write_all(HEADER).and_then(|()| out.write_all(&bytes)).and_then(|()| out.flush()).is_err())
}
