#[cfg(windows)]
#[path = "../../../tools/measure/bench.rs"]
mod measure;

#[cfg(windows)]
fn main() {
    use flit_core::text::Gfx;
    use flit_core::ui::{App, Effect, Persisted};
    use flit_core::{DirSnapshot, FsPath, Location, ProviderEvent, ProviderRequest};
    use flit_platform::Watcher;
    use flit_platform_windows::{DWriteText, DirWatcher};
    use std::fs;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let mut c = criterion::Criterion::default().configure_from_args();
    let dir = std::env::temp_dir().join(format!("flit-watch-bench-{}", std::process::id()));
    fs::create_dir(&dir).unwrap_or_else(measure::fail);
    let root = FsPath::parse(&dir.to_string_lossy()).ok_or("temporary path").unwrap_or_else(measure::fail);
    let path = Location::from_local(root.clone());
    let mut app = App::new(Persisted { path, ..Default::default() }, Vec::new(), 0, false, 1.0, (1400, 900), Instant::now());
    app.animations = false;
    let mut gfx = Gfx::new(DWriteText::new().unwrap_or_else(measure::fail), 1024);
    let (tab, gen) = app
        .drain_effects()
        .find_map(|effect| {
            let Effect::Provider { req: ProviderRequest::List { tab, gen, path, view, case, out, .. }, .. } = effect else { return None };
            out.publish(Arc::new(DirSnapshot { gen, path, listing: Default::default(), keys: flit_core::sort::SortKeys::new(case), order: Vec::new(), view, done: true, error: None, elapsed: Default::default() }));
            Some((tab, gen))
        })
        .ok_or("list request")
        .unwrap_or_else(measure::fail);
    app.frame(&mut gfx, Instant::now());
    app.drain_effects().for_each(drop);
    let (tx, events) = crossbeam_channel::unbounded();
    let (wake, wakes) = crossbeam_channel::unbounded();
    let mut watcher = DirWatcher::new(
        tx,
        Arc::new(move || {
            let _ = wake.send(());
        }),
    )
    .unwrap_or_else(measure::fail);
    watcher.watch(tab, gen, Some(&root));
    let visible = dir.join("visible");
    let staged = dir.join(".flit-stage-data.flit-partial");
    let mut turn = |present: bool, stage: bool| {
        let change = |path| if present { fs::create_dir(path) } else { fs::remove_dir(path) };
        if stage {
            change(&staged).unwrap_or_else(measure::fail);
        }
        change(&visible).unwrap_or_else(measure::fail);
        let (mut calls, mut frames) = (0, 0);
        loop {
            wakes.recv_timeout(Duration::from_secs(5)).unwrap_or_else(measure::fail);
            calls += 1;
            let event = events.recv().unwrap_or_else(measure::fail);
            let ProviderEvent::Changes { changes, .. } = &event else {
                measure::fail::<()>("unexpected rescan");
                break;
            };
            let delivered = changes.iter().any(|change| change.name == b"visible");
            let now = Instant::now();
            app.on_provider_event(event, now);
            app.poll();
            if app.needs_redraw() {
                app.frame(&mut gfx, now);
                app.drain_effects().for_each(drop);
                frames += 1;
            }
            if delivered {
                break;
            }
        }
        assert_eq!(app.tab().rows(), usize::from(present));
        (calls, frames)
    };
    let (mut calls, mut frames) = (0, 0);
    for i in 0..200 {
        let (w, f) = turn(i % 2 == 0, true);
        calls += w;
        frames += f;
    }
    eprintln!("400 directory changes, 200 visible: wakes={calls} frames={frames}");
    measure::bench(&mut c, "watch_add_remove_frame", || (turn(true, false), turn(false, false)));
    c.final_summary();
    drop(watcher);
    fs::remove_dir(dir).unwrap_or_else(measure::fail);
}

#[cfg(not(windows))]
fn main() {}
