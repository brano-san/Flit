use super::*;
use std::time::Instant;

struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn temp(tag: &str) -> Temp {
    let d = std::env::temp_dir().join(format!("flit-thumbs-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    Temp(d)
}

fn bytes(c: &ThumbCache) -> u64 {
    c.segs.iter().map(|s| s.len).sum()
}

fn bitmap(side: u32, seed: u8) -> Bitmap {
    Bitmap { width: side, height: side / 2, rgba: (0..side * side / 2 * 4).map(|k| (k as u8).wrapping_add(seed)).collect() }
}

#[test]
fn scanning_alternating_thumbnail_sizes_preserves_every_offset() {
    let d = temp("mixed-scan");
    let mut cache = ThumbCache::new(d.0.clone(), 32);
    let sides = [4, 256, 64, 4, 8, 128, 128, 4];
    for (key, side) in sides.into_iter().enumerate() {
        cache.put(key as u64, &bitmap(side, key as u8));
    }
    cache.release();
    for (key, side) in sides.into_iter().enumerate() {
        assert_eq!(cache.get(key as u64).unwrap().rgba, bitmap(side, key as u8).rgba);
    }
}

#[test]
fn noncanonical_segment_names_do_not_count_the_same_file_twice() {
    let d = temp("aliases");
    let mut c = ThumbCache::new(d.0.clone(), 1);
    c.put(1, &bitmap(512, 7));
    let size = c.used();
    c.release();
    for name in ["1.thumbs", "+0000001.thumbs", "000000001.thumbs"] {
        fs::write(d.0.join(name), b"unrelated").unwrap();
    }
    assert_eq!(c.used(), size);
    assert!(c.get(1).is_some());
}

#[test]
fn a_stale_writer_preserves_records_appended_by_another_cache() {
    let d = temp("stale-writer");
    let mut first = ThumbCache::new(d.0.clone(), 8);
    let mut second = ThumbCache::new(d.0.clone(), 8);
    let image = bitmap(64, 1);
    first.put(1, &image);
    assert_eq!(second.used(), first.used());
    first.put(2, &image);
    second.put(3, &image);
    second.release();
    first.release();
    assert!(first.get(1).is_some());
    assert!(first.get(2).is_some());
    assert!(first.get(3).is_some());
}

#[test]
fn two_empty_caches_can_start_writing_without_replacing_each_other() {
    let d = temp("parallel-writers");
    let mut first = ThumbCache::new(d.0.clone(), 8);
    let mut second = ThumbCache::new(d.0.clone(), 8);
    assert_eq!(second.used(), 0);
    for key in 1..=4 {
        let cache = if key % 2 == 1 { &mut first } else { &mut second };
        cache.put(key, &bitmap(64, key as u8));
    }
    first.release();
    second.release();
    for key in 1..=4 {
        assert_eq!(first.get(key).unwrap().rgba, bitmap(64, key as u8).rgba);
    }
}

#[test]
#[ignore]
fn thumbnail_index_memory() {
    let _guard = crate::IO_PROBE.lock().unwrap();
    let d = temp("index-memory");
    fs::create_dir_all(&d.0).unwrap();
    let mut records = Vec::new();
    for key in 0..100_000 {
        records.extend_from_slice(&header(key, 1, 1));
        records.extend_from_slice(&(key as u32).to_le_bytes());
    }
    fs::write(seg_path(&d.0, 1), &records).unwrap();
    let mut c = ThumbCache::new(d.0.clone(), 32);
    let (used, _, _, live, peak) = crate::allocations::sample(|| c.used());
    assert_eq!(used, records.len() as u64);
    assert_eq!(c.index.len(), 100_000);
    assert_eq!(c.get(99_999).unwrap().rgba, 99_999u32.to_le_bytes());
    println!("thumb index record={} live={live} peak={peak}", size_of::<Rec>());
    c.clear().unwrap();
    let (_, _, _, live, _) = crate::allocations::sample(|| drop(c));
    println!("drop cleared cache live={live}");
}

#[test]
fn failed_rotation_never_appends_new_records_to_the_old_segment() {
    let d = temp("rotation");
    let mut c = ThumbCache::new(d.0.clone(), 8);
    let big = bitmap(512, 7);
    c.put(1, &big);
    c.put(2, &big);
    let next = seg_path(&d.0, 2);
    fs::create_dir(&next).unwrap();
    c.put(3, &big);
    fs::remove_dir(next).unwrap();
    c.put(4, &big);
    assert_eq!(c.get(4).unwrap().rgba, big.rgba);
    c.release();
    assert_eq!(c.get(4).unwrap().rgba, big.rgba);
}

#[test]
fn an_exhausted_segment_number_does_not_wrap_or_overwrite_records() {
    let d = temp("exhausted");
    fs::create_dir_all(&d.0).unwrap();
    let mut file = File::create(seg_path(&d.0, u32::MAX)).unwrap();
    file.write_all(&header(1, MAX_SIDE, MAX_SIDE)).unwrap();
    file.set_len(MIN_SEGMENT + HEAD).unwrap();
    drop(file);
    let mut c = ThumbCache::new(d.0.clone(), 8);
    c.put(2, &bitmap(64, 1));
    assert!(!seg_path(&d.0, 0).exists());
    assert_eq!(c.get(1).unwrap().width, MAX_SIDE);
}

#[test]
fn invalid_dimensions_are_discarded_before_computing_pixel_bytes() {
    let d = temp("dimensions");
    fs::create_dir_all(&d.0).unwrap();
    fs::write(seg_path(&d.0, 1), header(1, u32::MAX, u32::MAX)).unwrap();
    let mut c = ThumbCache::new(d.0.clone(), 8);
    assert!(c.get(1).is_none());
    assert_eq!(c.used(), HEAD);
    let good = bitmap(64, 1);
    c.put(2, &good);
    c.release();
    assert_eq!(c.get(2).unwrap().rgba, good.rgba);
}

#[test]
fn old_small_segments_do_not_keep_an_open_file_per_segment() {
    let d = temp("readers");
    fs::create_dir_all(&d.0).unwrap();
    let mut c = ThumbCache::new(d.0.clone(), 100);
    for n in 1..=32 {
        fs::write(seg_path(&d.0, n), [header(n.into(), 1, 1).as_slice(), &[n as u8; 4]].concat()).unwrap();
    }
    for n in (1..=32).chain(1..=32) {
        assert_eq!(c.get(n).unwrap().rgba, [n as u8; 4]);
    }
    assert!(c.readers.len() <= SEGMENTS as usize, "{} open files", c.readers.len());
    c.release();
    assert!(c.readers.is_empty());
}

#[test]
fn another_instance_can_replace_a_segment_this_one_is_reading() {
    let d = temp("shared");
    let (one, two) = (bitmap(64, 1), bitmap(64, 2));
    let mut reading = ThumbCache::new(d.0.clone(), 100);
    reading.put(1, &one);
    assert_eq!(reading.get(1).unwrap().rgba, one.rgba);
    let mut indexed = ThumbCache::new(d.0.clone(), 100);
    assert_eq!(indexed.used(), reading.used());
    let mut other = ThumbCache::new(d.0.clone(), 100);
    other.clear().unwrap();
    assert!(!seg_path(&d.0, 1).exists(), "the segment is deleted while a read handle is open");
    other.put(2, &two);
    assert_eq!(other.get(2).unwrap().rgba, two.rgba, "the segment is recreated under the same name");
    assert!(reading.get(1).is_none_or(|b| b.rgba == one.rgba));
    assert!(indexed.get(1).is_none(), "a record of another key at the same place is a miss");
    assert!(indexed.get(1).is_none());
}

#[test]
fn thumbnails_come_back_after_a_restart_and_a_torn_tail_is_ignored() {
    let d = temp("restart");
    let mut c = ThumbCache::new(d.0.clone(), 100);
    assert!(c.get(1).is_none());
    c.put(1, &bitmap(64, 1));
    c.put(2, &bitmap(256, 2));
    c.put(3, &Bitmap { width: 600, height: 1, rgba: vec![0; 2400] });
    assert_eq!(c.get(2).unwrap().rgba, bitmap(256, 2).rgba);
    drop(c);
    let mut f = OpenOptions::new().append(true).open(seg_path(&d.0, 1)).unwrap();
    f.write_all(&[7; 40]).unwrap();
    drop(f);
    let mut c = ThumbCache::new(d.0.clone(), 100);
    let b = c.get(1).unwrap();
    assert_eq!((b.width, b.height, b.rgba), (64, 32, bitmap(64, 1).rgba));
    assert!(c.get(3).is_none(), "oversized bitmaps are never stored");
    c.put(4, &bitmap(128, 4));
    drop(c);
    let mut c = ThumbCache::new(d.0.clone(), 100);
    assert_eq!(c.get(4).unwrap().rgba, bitmap(128, 4).rgba, "a record written after the torn tail is readable");
    assert!(c.get(2).is_some());
}

#[test]
fn the_oldest_thumbnails_go_first_when_the_cache_outgrows_its_limit_and_clear_removes_every_file() {
    let d = temp("limit");
    let mut c = ThumbCache::new(d.0.clone(), 1);
    let big = bitmap(512, 9);
    for k in 1..=5 {
        c.put(k, &big);
    }
    assert!((1..=4).all(|k| c.get(k).is_none()) && c.get(5).is_some());
    assert!(bytes(&c) <= 1 << 20);
    assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
    c.clear().unwrap();
    assert_eq!(c.index.capacity(), 0);
    assert_eq!(bytes(&c), 0);
    assert!(c.get(5).is_none());
    assert_eq!(fs::read_dir(&d.0).unwrap().count(), 0);
    c.put(6, &bitmap(64, 6));
    assert!(c.get(6).is_some(), "the cache keeps working after a clear");
}

#[test]
#[cfg_attr(debug_assertions, ignore)]
fn bench_thumb_cache() {
    let d = temp("bench");
    let mut c = ThumbCache::new(d.0.clone(), 500);
    for (side, n) in [(128u32, 400u64), (256, 100)] {
        let pics: Vec<Bitmap> = (0..n).map(|k| Bitmap { width: side, height: side, rgba: vec![k as u8; (side * side * 4) as usize] }).collect();
        let t = Instant::now();
        for (k, b) in pics.iter().enumerate() {
            c.put(side as u64 * 1000 + k as u64, b);
        }
        let put = t.elapsed();
        let t = Instant::now();
        let got = (0..n).filter(|k| c.get(side as u64 * 1000 + k).is_some()).count();
        let get = t.elapsed();
        let mb = (side * side * 4) as f64 * n as f64 / 1e6;
        eprintln!("BENCH thumb cache {side}px put {n} ({mb:.1} MB)  {:>8.2} ms  {:>7.0} per s", put.as_secs_f64() * 1e3, n as f64 / put.as_secs_f64());
        eprintln!("BENCH thumb cache {side}px get {got}            {:>8.2} ms  {:>7.0} per s  {:.3} ms each", get.as_secs_f64() * 1e3, got as f64 / get.as_secs_f64(), get.as_secs_f64() * 1e3 / got as f64);
        assert!(put / n as u32 <= std::time::Duration::from_millis(1), "{side}px put {:?} each", put / n as u32);
        assert!(get / got as u32 <= std::time::Duration::from_micros(500), "{side}px get {:?} each", get / got as u32);
    }
    drop(c);
    let t = Instant::now();
    let mut c = ThumbCache::new(d.0.clone(), 500);
    assert!(c.get(128_000).is_some());
    eprintln!("BENCH thumb cache index rebuild of 500 thumbnails {:>8.2} ms", t.elapsed().as_secs_f64() * 1e3);
    assert!(t.elapsed() < std::time::Duration::from_millis(30), "index rebuild took {:?}", t.elapsed());
}

#[cfg(target_os = "linux")]
thread_local! {
    pub(super) static REFUSE_LOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(target_os = "linux")]
#[test]
fn unsupported_locks_do_not_leave_empty_segments_or_disable_reopening() {
    let dir = temp("no-lock");
    let mut cache = ThumbCache::new(dir.0.clone(), 100);
    let pic = bitmap(64, 1);
    REFUSE_LOCK.set(true);
    cache.put(1, &pic);
    REFUSE_LOCK.set(false);
    for key in 2..=16 {
        cache.put(key, &pic);
    }
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
    assert_eq!(cache.used(), 0);
    cache.release();
    cache.put(17, &pic);
    assert!(cache.get(17).is_some());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore]
fn trace_segment_creation() {
    let dir = temp("trace");
    let mut cache = ThumbCache::new(dir.0.clone(), 100);
    let pic = bitmap(64, 1);
    for key in 1..=16 {
        cache.put(key, &pic);
    }
    println!("files={} indexed={}", fs::read_dir(&dir.0).unwrap().count(), cache.index.len());
}

#[test]
fn damaged_tails_count_towards_the_segment_limit() {
    let dir = temp("tails");
    let mut cache = ThumbCache::new(dir.0.clone(), 100);
    let pic = bitmap(64, 1);
    for key in 1..=17 {
        cache.put(key, &pic);
        if key < 17 {
            cache.release();
            let last = fs::read_dir(&dir.0).unwrap().map(|e| e.unwrap().path()).max().unwrap();
            OpenOptions::new().write(true).open(last).unwrap().set_len(8 << 20).unwrap();
        }
    }
    let sizes: Vec<_> = fs::read_dir(&dir.0).unwrap().map(|e| fs::metadata(e.unwrap().path()).unwrap().len()).collect();
    let disk = sizes.iter().sum::<u64>();
    println!("files={} disk={disk} used={}", sizes.len(), cache.used());
    assert!(disk <= 100 << 20);
    assert_eq!(cache.used(), disk);
    assert!(cache.get(17).is_some());
}

#[test]
fn rotation_preserves_another_active_writer() {
    let dir = temp("busy");
    let mut first = ThumbCache::new(dir.0.clone(), 1);
    let mut second = ThumbCache::new(dir.0.clone(), 1);
    let pic = bitmap(64, 1);
    first.put(1, &pic);
    let big = bitmap(512, 2);
    for key in 2..=5 {
        second.put(key, &big);
    }
    first.put(6, &pic);
    println!("writer={} present={}", first.used(), seg_path(&dir.0, 1).exists());
    assert!(seg_path(&dir.0, 1).exists());
    let mut reader = ThumbCache::new(dir.0.clone(), 8);
    assert!(reader.get(6).is_some());
}

#[test]
fn replacing_a_writer_path_never_credits_an_unlinked_record() {
    let dir = temp("unlinked");
    let mut first = ThumbCache::new(dir.0.clone(), 8);
    let mut second = ThumbCache::new(dir.0.clone(), 8);
    let pic = bitmap(64, 1);
    first.put(1, &pic);
    second.clear().unwrap();
    second.put(2, &pic);
    first.put(3, &pic);
    let mut reader = ThumbCache::new(dir.0.clone(), 8);
    assert!(reader.get(2).is_some());
    assert!(reader.get(3).is_some());
}

#[test]
#[ignore]
fn segment_index_allocation_probe() {
    let dir = temp("alloc");
    fs::create_dir_all(&dir.0).unwrap();
    for n in 1..=8 {
        fs::write(seg_path(&dir.0, n), [header(n.into(), 1, 1).as_slice(), &[0; 4]].concat()).unwrap();
    }
    for _ in 0..3 {
        let mut cache = ThumbCache::new(dir.0.clone(), 100);
        let (used, calls, bytes, _, peak) = crate::allocations::sample(|| cache.used());
        println!("calls={calls} bytes={bytes} peak={peak}");
        assert_eq!(used, 160);
        #[cfg(windows)]
        assert!(calls < 100);
    }
}

#[test]
fn clearing_an_unreadable_cache_reports_the_failure() {
    let dir = temp("clear-failure");
    fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("file");
    fs::write(&path, b"keep").unwrap();
    let mut cache = ThumbCache::new(path.clone(), 8);
    assert!(cache.clear().is_err());
    assert_eq!(fs::read(path).unwrap(), b"keep");
}
