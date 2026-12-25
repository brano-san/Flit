#[path = "../../../tools/measure/bench.rs"]
mod measure;

use crossbeam_channel::{unbounded, Sender};
use flit_core::listing::DirStats;
use flit_core::provider::{FileOp, GenToken};
use flit_core::ui::{Bitmap, IconRequest};
use flit_core::{FsError, FsPath, ListingBuilder, ProviderEvent, ProviderRequest, TabId};
use flit_platform::{FileOps, Fs, Job, LocalProvider, OpOutcome, PlatformError, Provider, Shell, Wake, Watcher};
use std::sync::Arc;
use std::time::Duration;

struct Scan;

impl Fs for Scan {
    fn read_dir(&self, _: &FsPath, _: &mut ListingBuilder<'_>) -> Result<(), FsError> {
        unreachable!()
    }

    fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
        Some(false)
    }

    fn dir_sizes(&self, _: &FsPath, items: &[(u32, Vec<u8>)], keep_going: &(dyn Fn() -> bool + Sync), report: &(dyn Fn(u32, DirStats) + Sync)) {
        let scan = || {
            for _ in 0..100_000 {
                assert!(keep_going());
            }
        };
        if items.len() == 1 {
            scan();
        } else {
            rayon::join(scan, scan);
        }
        for (i, _) in items {
            report(*i, DirStats::default());
        }
    }
}

impl Watcher for Scan {
    fn new(_: Sender<ProviderEvent>, _: Wake) -> Result<Self, PlatformError> {
        Ok(Self)
    }
    fn watch(&mut self, _: TabId, _: u64, _: Option<&FsPath>) {}
}

impl Shell for Scan {
    fn new() -> Result<Self, PlatformError> {
        Ok(Self)
    }
    fn icon(&mut self, _: &IconRequest) -> Option<Bitmap> {
        unreachable!()
    }
    fn type_name(&mut self, _: &[u8]) -> Option<String> {
        unreachable!()
    }
    fn open(&mut self, _: &FsPath) -> Result<(), PlatformError> {
        unreachable!()
    }
}

impl FileOps for Scan {
    fn file_op(&mut self, _: &FileOp, _: &Job) -> OpOutcome {
        unreachable!()
    }
    fn clipboard_files(&mut self) -> Result<(Vec<FsPath>, Option<u64>), PlatformError> {
        unreachable!()
    }
    fn clear_clipboard(&mut self, _cut: u64) {}
}

fn main() {
    let mut c = criterion::Criterion::default().configure_from_args();
    let dir = FsPath::parse("/sizes").ok_or("root").unwrap_or_else(measure::fail);
    let (tx, rx) = unbounded();
    let provider = LocalProvider::new::<_, Scan, Scan>(Scan, 1, tx, Arc::new(|| {})).unwrap_or_else(measure::fail);
    let cancel = GenToken::default();
    cancel.set(1);
    for workers in [1, 2] {
        let items: Vec<_> = (0..workers).map(|i| (i, i.to_string().into_bytes())).collect();
        measure::bench(&mut c, &format!("sizes_progress_{workers}x100k"), || {
            provider.submit(ProviderRequest::DirSizes { tab: 1, gen: 1, dir: dir.clone(), items: items.clone(), cancel: cancel.clone(), allowed: [true; 3] });
            for i in 0..workers {
                assert!(matches!(rx.recv_timeout(Duration::from_secs(5)), Ok(ProviderEvent::DirSize { idx, .. }) if idx == i));
            }
        });
    }
    c.final_summary();
}
