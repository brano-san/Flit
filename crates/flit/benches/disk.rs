#[path = "../../../tools/measure/allocations.rs"]
mod allocations;
#[path = "../src/preview/input.rs"]
mod input;
#[allow(dead_code, unused_imports)]
#[path = "../src/thumbs.rs"]
mod thumbs;

use criterion::{criterion_group, criterion_main, BatchSize, Criterion};
use flit_core::provider::{FileOp, Resolve};
use flit_core::ui::Bitmap;
use flit_core::FsPath;
use flit_platform::Job;
#[cfg(windows)]
use flit_platform::{FileOps, Shell};
use std::fs;
use std::path::PathBuf;
use thumbs::ThumbCache;

#[cfg(test)]
pub static IO_PROBE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn fail<T>(error: impl std::fmt::Debug) -> T {
    eprintln!("disk benchmark failed: {error:?}");
    std::process::exit(1)
}

struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("flit-disk-{}", std::process::id()));
        fs::create_dir(&path).unwrap_or_else(fail);
        Self(path)
    }

    fn folder(&self, name: &str) -> FsPath {
        let path = self.0.join(name);
        fs::create_dir(&path).unwrap_or_else(fail);
        FsPath::parse(&path.to_string_lossy()).unwrap_or_else(|| fail(path))
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap_or_else(fail);
    }
}

#[cfg(windows)]
fn process_io() -> windows::Win32::System::Threading::IO_COUNTERS {
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessIoCounters};
    let mut io = Default::default();
    unsafe { GetProcessIoCounters(GetCurrentProcess(), &mut io) }.unwrap_or_else(fail);
    io
}

fn measure<T>(name: &str, probe: &mut bool, run: impl FnOnce() -> T) -> T {
    if *probe {
        #[cfg(windows)]
        let before = process_io();
        let (out, calls, bytes, _, _) = allocations::sample(run);
        #[cfg(windows)]
        {
            let after = process_io();
            eprintln!("io {name} {} {} {}", after.ReadOperationCount - before.ReadOperationCount, after.WriteOperationCount - before.WriteOperationCount, after.OtherOperationCount - before.OtherOperationCount);
        }
        eprintln!("allocations {name} {calls} {bytes}");
        *probe = false;
        out
    } else {
        run()
    }
}

fn transfers(c: &mut Criterion) {
    #[cfg(windows)]
    let mut shell = flit_platform_windows::ShellCom::new().unwrap_or_else(fail);
    for (count, size) in [(128, 4096), (2, 8 << 20)] {
        let bytes = vec![42u8; size];
        for action in [
            "copy",
            "move",
            "rename",
            #[cfg(target_os = "linux")]
            "trash",
        ] {
            let name = format!("disk_{action}_{count}");
            let setup = || {
                let root = Directory::new();
                let src = root.folder("input");
                let dest = root.folder("output");
                let items = (0..count)
                    .map(|i| {
                        let file = src.join(format!("report-{i}.txt").as_bytes());
                        fs::write(flit_platform::std_path(&file), &bytes).unwrap_or_else(fail);
                        file
                    })
                    .collect::<Vec<_>>();
                let op = match action {
                    "copy" => FileOp::Copy { items, dest },
                    "move" => FileOp::Move { items, dest },
                    "rename" => FileOp::MoveTo(items.into_iter().enumerate().map(|(i, file)| (file, src.join(format!("done-{i}.txt").as_bytes()))).collect()),
                    #[cfg(target_os = "linux")]
                    "trash" => FileOp::Trash(items),
                    _ => unreachable!(),
                };
                (root, op)
            };
            let mut probe = std::env::var_os("FLIT_BENCH_ALLOC").is_some();
            c.bench_function(&name, |b| {
                b.iter_batched(
                    setup,
                    |(root, op)| {
                        let job = Job::detached(Resolve::Replace);
                        #[cfg(target_os = "linux")]
                        let trash = flit_platform_linux::Trash::new(root.0.join("trash"), unsafe { libc::getuid() });
                        let out = measure(&name, &mut probe, || {
                            #[cfg(windows)]
                            let out = shell.file_op(&op, &job);
                            #[cfg(target_os = "linux")]
                            let out = flit_platform_linux::run_op(&op, &job, Some(&trash));
                            assert!(out.error.is_none(), "{:?}", out.error);
                            assert_eq!(out.items.len(), count);
                            out
                        });
                        (root, op, out)
                    },
                    BatchSize::PerIteration,
                );
            });
        }
    }
}

fn thumbnails(c: &mut Criterion) {
    for (side, count) in [(4, 4096), (64, 512), (256, 128)] {
        let dir = Directory::new();
        let image = Bitmap { width: side, height: side, rgba: vec![23; (side * side * 4) as usize] };
        let mut cache = ThumbCache::new(dir.0.clone(), 128);
        for key in 0..count {
            cache.put(key, &image);
        }
        cache.release();
        assert_eq!(cache.get(count - 1).map(|b| b.rgba), Some(image.rgba));
        let scan = || ThumbCache::new(dir.0.clone(), 128).used();
        if std::env::var_os("FLIT_BENCH_ALLOC").is_some() {
            let (calls, bytes) = allocations::count(scan);
            eprintln!("allocations thumb_scan_{side} {calls} {bytes}");
        }
        c.bench_function(&format!("thumb_scan_{side}"), |b| b.iter(scan));
        c.bench_function(&format!("thumb_get_{side}"), |b| b.iter(|| cache.get(count - 1)));
    }
}

fn preview(c: &mut Criterion) {
    let dir = Directory::new();
    let png = dir.0.join("large.png");
    fs::write(&png, b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x10\0\0\0\x08\0\x08\x06").unwrap_or_else(fail);
    fs::File::options().write(true).open(&png).and_then(|file| file.set_len(32 << 20)).unwrap_or_else(fail);
    let path = FsPath::parse(&png.to_string_lossy()).unwrap_or_else(|| fail(png));
    c.bench_function("preview_png_32m", |b| {
        b.iter(|| {
            let magic = input::signature(&path, true);
            assert_eq!(input::dimensions(&path, &magic), Some((4096, 2048, 32)));
        })
    });
    c.bench_function("preview_head_32m", |b| b.iter(|| input::head(&path, flit_core::preview::TEXT_BYTES)));
}

criterion_group!(disk, transfers, thumbnails, preview);
criterion_main!(disk);
