#[path = "../../../tools/measure/allocations.rs"]
mod allocations;
#[path = "../src/overlays.rs"]
mod overlays;

use flit_core::ui::{Bitmap, IconRequest, OverlayBatch, OverlayItem};
use flit_core::FsPath;
use flit_platform::{PlatformError, Shell};
use overlays::{Job, Overlays};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Empty;

impl Shell for Empty {
    const ICON_OVERLAYS: bool = true;

    fn new() -> Result<Self, PlatformError> {
        Ok(Self)
    }
    fn icon(&mut self, _: &IconRequest) -> Option<Bitmap> {
        None
    }
    fn type_name(&mut self, _: &[u8]) -> Option<String> {
        None
    }
    fn open(&mut self, _: &FsPath) -> Result<(), PlatformError> {
        unreachable!()
    }
}

fn main() {
    let (tx, rx) = crossbeam_channel::bounded(1);
    let client = Overlays::start::<Empty>(Arc::new(move |_, reply| drop(tx.send(reply))));
    let shown = Arc::new(Mutex::new((0..64).collect()));
    let job = |id| {
        let items = (0..64).map(|key| OverlayItem { key, path: FsPath::recycle_bin() }).collect();
        Job { window: 1, batch: OverlayBatch { id, size: 16, items, have: Vec::new(), fetch: Vec::new() }, shown: shown.clone() }
    };
    let run = |batch| {
        client.send(batch);
        assert!(matches!(rx.recv_timeout(Duration::from_secs(5)), Ok(reply) if reply.found.len() == 64 && reply.skipped.is_empty()));
    };
    run(job(0));
    for id in 1..=3 {
        let batch = job(id);
        let (calls, bytes) = allocations::count(|| run(batch));
        println!("64 shell overlay lookups: {calls} allocations, {bytes} bytes");
    }
}
