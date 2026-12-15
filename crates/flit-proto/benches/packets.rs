#[path = "../../../tools/measure/bench.rs"]
mod measure;

use criterion::{criterion_group, criterion_main, Criterion};
use flit_core::{Listing, Meta};
use flit_proto::listing::EntryBatch;
use flit_proto::provider::Event;
use flit_proto::transport::{decode, encode, read_frame, write_frame, write_frame_buffered};
use measure::bench;
use std::hint::black_box;

fn packets(c: &mut Criterion) {
    for n in [1, 1024, 4096] {
        let mut batch = EntryBatch::default();
        for i in 0..n {
            batch.push(format!("Документ {i:04}.txt").as_bytes(), Meta { size: i * 8191, modified: 133_700_000_000_000_000, ..Meta::default() });
        }
        let event = Event::Entries { id: 17, batch };
        let mut packet = Vec::new();
        encode(&event, &mut packet).unwrap_or_else(measure::fail);
        assert_eq!(decode::<Event>(&packet[4..]).unwrap_or_else(measure::fail), event);
        let mut output = Vec::new();
        bench(c, &format!("entries_write_{n}"), || {
            write_frame(&mut std::io::sink(), black_box(&event)).unwrap_or_else(measure::fail);
        });
        bench(c, &format!("entries_reused_write_{n}"), || {
            write_frame_buffered(&mut std::io::sink(), black_box(&event), &mut output).unwrap_or_else(measure::fail);
        });
        bench(c, &format!("entries_encode_{n}"), || {
            output.clear();
            encode(black_box(&event), &mut output).unwrap_or_else(measure::fail);
            black_box(&output);
        });
        bench(c, &format!("entries_decode_{n}"), || decode::<Event>(black_box(&packet[4..])).unwrap_or_else(measure::fail));
        let mut buffer = Vec::new();
        bench(c, &format!("entries_receive_{n}"), || {
            let frame = read_frame::<_, Event>(&mut black_box(packet.as_slice()), &mut buffer).unwrap_or_else(measure::fail);
            let mut listing = Listing::default();
            if let Event::Entries { batch, .. } = frame {
                batch.append_to(&mut listing, false).unwrap_or_else(measure::fail);
            }
            assert_eq!(listing.len() as u64, n);
            listing
        });
    }
}

criterion_group!(protocol, packets);
criterion_main!(protocol);
