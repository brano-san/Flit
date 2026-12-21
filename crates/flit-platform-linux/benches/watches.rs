#[cfg(target_os = "linux")]
fn main() -> std::io::Result<()> {
    let dir = std::env::temp_dir().join(format!("flit-watches-{}", std::process::id()));
    std::fs::create_dir(&dir)?;
    let mut c = criterion::Criterion::default().configure_from_args();
    let burst = flit_platform_linux::event_burst(&dir);
    c.bench_function("wave7_dirty_1024", |b| b.iter(&burst));
    let mut sync = flit_platform_linux::full_budget(&dir);
    c.bench_function("wave7_budget_4096", |b| b.iter(&mut sync));
    c.final_summary();
    std::fs::remove_dir(dir)
}

#[cfg(not(target_os = "linux"))]
fn main() {}
