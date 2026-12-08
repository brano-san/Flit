use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const SIDE: u32 = 600;
const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_OUTPUT: u64 = (SIDE as u64) * (SIDE as u64) * 3 + 4096;
const NAME: &str = if cfg!(windows) { "ddjvu.exe" } else { "ddjvu" };

pub(super) fn render(path: &Path) -> Option<Vec<u8>> {
    if path.as_os_str().to_string_lossy().starts_with('-') || !path.is_file() {
        return None;
    }
    let exe = locate()?;
    let mut command = Command::new(exe);
    command.arg("-format=ppm").arg("-page=1").arg(format!("-size={SIDE}x{SIDE}")).arg(path).arg("-");
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().ok()?;
    let out = collect(&mut child);
    let _ = child.kill();
    let _ = child.wait();
    out.filter(|b| b.starts_with(b"P6"))
}

fn collect(child: &mut Child) -> Option<Vec<u8>> {
    let stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        stdout.take(MAX_OUTPUT + 1).read_to_end(&mut buf).ok().map(|_| buf)
    });
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(None) if started.elapsed() < TIMEOUT && !reader.is_finished() => std::thread::sleep(Duration::from_millis(15)),
            Ok(None) if reader.is_finished() => break,
            _ => {
                let _ = child.kill();
                let _ = reader.join();
                return None;
            }
        }
    }
    let buf = reader.join().ok()??;
    (buf.len() as u64 <= MAX_OUTPUT).then_some(buf)
}

fn locate() -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).filter(|d| d.is_absolute()).collect()).unwrap_or_default();
    if cfg!(windows) {
        for (var, fallback) in [("ProgramFiles(x86)", "C:\\Program Files (x86)"), ("ProgramFiles", "C:\\Program Files")] {
            let base = std::env::var_os(var).unwrap_or_else(|| OsString::from(fallback));
            dirs.push(PathBuf::from(base).join("DjVuLibre"));
        }
    }
    dirs.into_iter().map(|d| d.join(NAME)).find(|p| p.is_file())
}
