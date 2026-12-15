#[cfg(target_os = "linux")]
#[path = "../../../tools/measure/allocations.rs"]
mod allocations;
#[cfg(target_os = "linux")]
#[path = "../src/window/arrival.rs"]
mod arrival;

#[cfg(target_os = "linux")]
fn main() -> std::io::Result<()> {
    use arrival::Arrival;
    use flit_core::input::Mods;
    use flit_core::ui::drop_effect;
    use flit_core::FsPath;

    let paths: Vec<_> = (0..1000).map(|id| FsPath::parse(&format!("/tmp/drag/item-{id:04}.txt"))).collect::<Option<_>>().ok_or(std::io::ErrorKind::InvalidInput)?;
    for (name, action, ask, count) in [("enter", Arrival::Enter, false, 1), ("motion", Arrival::Over, false, 100), ("change", Arrival::Over, true, 1), ("drop", Arrival::Drop, false, 1), ("late", Arrival::LateDrop, false, 1)] {
        let (calls, bytes) = allocations::count(|| {
            for _ in 0..count {
                let enter = std::hint::black_box(action).enter(&paths, (1.0, 2.0), Mods::default(), drop_effect::COPY, ask, false);
                assert_eq!(enter.is_some(), matches!(action, Arrival::Enter) || ask);
                std::hint::black_box(enter);
            }
        });
        println!("{name} x{count}: {calls} calls, {bytes} bytes");
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {}
