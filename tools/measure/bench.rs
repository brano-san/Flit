#[path = "allocations.rs"]
pub(super) mod allocations;

use criterion::Criterion;
use std::hint::black_box;

pub fn fail<T>(error: impl std::fmt::Debug) -> T {
    eprintln!("benchmark failed: {error:?}");
    std::process::exit(1)
}

pub fn bench<T>(c: &mut Criterion, name: &str, mut operation: impl FnMut() -> T) {
    let mut count = std::env::var_os("FLIT_BENCH_ALLOC").is_some();
    c.bench_function(name, |b| {
        if count {
            drop(black_box(operation()));
            let (calls, bytes) = allocations::count(&mut operation);
            eprintln!("allocations {name} {calls} {bytes}");
            count = false;
        }
        b.iter(&mut operation);
    });
}
