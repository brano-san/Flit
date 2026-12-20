#[cfg(windows)]
#[allow(dead_code)]
#[path = "../src/mft_record.rs"]
mod record;

#[cfg(windows)]
fn main() {
    use std::hint::black_box;

    let mut c = criterion::Criterion::default().configure_from_args();
    let mut bytes = vec![0; 4 << 20];
    for rec in bytes.as_chunks_mut::<1024>().0 {
        rec[..4].copy_from_slice(b"FILE");
        rec[4] = 48;
        rec[6] = 3;
        rec[20] = 56;
        rec[22] = 1;
        rec[24] = 128;
        rec[56] = 128;
        rec[60] = 64;
        rec[64] = 1;
        rec[104] = 42;
    }
    let mut pending = Vec::new();
    c.bench_function("mft_chunk_4m", |b| {
        b.iter(|| {
            let mut count = 0;
            record::feed_records(black_box(&mut bytes), 1024, &mut pending, |rec| {
                if record::fixup(rec) {
                    count += u32::from(black_box(record::parse_record(rec)).is_some());
                }
                true
            });
            assert_eq!(count, 4096);
        })
    });
    c.final_summary();
}

#[cfg(not(windows))]
fn main() {}
