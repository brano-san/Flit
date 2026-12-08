use super::*;
use crate::Label;
use std::cell::RefCell;
use std::rc::Rc;

fn save_png(bitmap: &Bitmap, path: &str) {
    let file = std::fs::File::create(path).unwrap();
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), bitmap.width, bitmap.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&bitmap.rgba).unwrap();
}

#[test]
#[ignore]
fn sample() {
    let Ok(path) = std::env::var("FLIT_FILEINFO_SAMPLE") else { return };
    let started = std::time::Instant::now();
    let px = std::env::var("FLIT_FILEINFO_PX").ok().and_then(|v| v.parse().ok()).unwrap_or(256);
    let info = crate::read(Path::new(&path), px);
    println!("{:?} in {:?}", info.as_ref().map(|i| &i.groups), started.elapsed());
    if let (Some(cover), Ok(out)) = (info.as_ref().and_then(|i| i.cover.as_ref()), std::env::var("FLIT_FILEINFO_PNG")) {
        println!("cover {}x{}", cover.width, cover.height);
        save_png(cover, &out);
    }
    if let (Ok(_), Ok(out)) = (std::env::var("FLIT_FILEINFO_TOOL"), std::env::var("FLIT_FILEINFO_PNG")) {
        let started = std::time::Instant::now();
        let ppm = tool::render(Path::new(&path));
        println!("tool {:?} bytes in {:?}", ppm.as_ref().map(Vec::len), started.elapsed());
        if let Some(b) = ppm.and_then(|p| crate::picture::decode(&p, 600)) {
            save_png(&b, &format!("{out}.tool.png"));
        }
    }
}

struct Encoder {
    a: u32,
    w: u32,
    bits: Vec<u8>,
}

impl Encoder {
    fn new() -> Encoder {
        Encoder { a: 0, w: 0, bits: Vec::new() }
    }

    fn add(&mut self, v: u32) {
        self.w += v;
        if self.w >= 0x10000 {
            self.w -= 0x10000;
            for b in self.bits.iter_mut().rev() {
                if *b == 1 {
                    *b = 0;
                } else {
                    *b = 1;
                    break;
                }
            }
        }
    }

    fn renorm(&mut self) {
        while self.a >= 0x8000 {
            self.a = (self.a << 1) - 0x10000;
            self.bits.push(((self.w >> 15) & 1) as u8);
            self.w = (self.w << 1) & 0xffff;
        }
    }

    fn bit(&mut self, ctx: &mut u8, value: bool) {
        let (p, m, up, dn) = zp::STATES[usize::from(*ctx)];
        let mps = *ctx & 1 == 1;
        let z = self.a + p;
        if value == mps {
            if z >= 0x8000 {
                let z = z.min(0x6000 + ((z + self.a) >> 2));
                if self.a >= m {
                    *ctx = up;
                }
                self.add(z - self.a);
                self.a = z;
                self.renorm();
            } else {
                self.add(z - self.a);
                self.a = z;
            }
        } else {
            let z = z.min(0x6000 + ((z + self.a) >> 2));
            self.a += 0x10000 - z;
            *ctx = dn;
            self.renorm();
        }
    }

    fn raw(&mut self, z: u32, value: bool) {
        if value {
            self.a += 0x10000 - z;
        } else {
            self.add(z - self.a);
            self.a = z;
        }
        self.renorm();
    }

    fn raw_bzz(&mut self, value: bool) {
        self.raw(0x8000 + (self.a >> 1), value);
    }

    fn raw_iw(&mut self, value: bool) {
        self.raw(0x8000 + ((self.a * 3) >> 3), value);
    }

    fn finish(mut self) -> Vec<u8> {
        for i in (0..16).rev() {
            self.bits.push(((self.w >> i) & 1) as u8);
        }
        self.bits.chunks(8).map(|c| c.iter().enumerate().fold(0u8, |acc, (i, &b)| acc | (b << (7 - i)))).collect()
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }

    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

fn bwt(block: &[u8]) -> (Vec<u8>, usize) {
    let n = block.len() + 1;
    let sym = |i: usize| -> u16 {
        if i == block.len() {
            0
        } else {
            u16::from(block[i]) + 1
        }
    };
    let mut rows: Vec<usize> = (0..n).collect();
    rows.sort_by(|&x, &y| (0..n).map(|k| sym((x + k) % n)).cmp((0..n).map(|k| sym((y + k) % n))));
    let mut out = Vec::with_capacity(n);
    let mut marker = 0;
    for (i, &r) in rows.iter().enumerate() {
        let j = (r + n - 1) % n;
        if j == block.len() {
            marker = i;
            out.push(0);
        } else {
            out.push(block[j]);
        }
    }
    (out, marker)
}

fn bzz(data: &[u8], block: usize) -> Vec<u8> {
    let mut e = Encoder::new();
    let mut ctx = [0u8; 262];
    for chunk in data.chunks(block.max(1)) {
        let size = chunk.len() + 1;
        for i in (0..24).rev() {
            e.raw_bzz((size >> i) & 1 == 1);
        }
        e.raw_bzz(false);
        let (l, marker) = bwt(chunk);
        let mut mtf: Vec<u8> = (0..=255).collect();
        let mut freq = [0u64; 4];
        let mut add: u64 = 4;
        let mut previous = 3usize;
        for (i, &b) in l.iter().enumerate() {
            let no = if i == marker { 256 } else { mtf.iter().position(|&m| m == b).unwrap() };
            let first = previous.min(2);
            previous = no;
            e.bit(&mut ctx[first], no == 0);
            if no != 0 {
                e.bit(&mut ctx[first + 3], no == 1);
                if no > 1 {
                    for (bits, base, at) in [(1u32, 2usize, 6usize), (2, 4, 8), (3, 8, 12), (4, 16, 20), (5, 32, 36), (6, 64, 68), (7, 128, 132)] {
                        let inside = no >= base && no < 2 * base;
                        e.bit(&mut ctx[at], inside);
                        if inside {
                            let v = no - base;
                            let mut n = 1usize;
                            for k in (0..bits).rev() {
                                let bit = (v >> k) & 1 == 1;
                                e.bit(&mut ctx[at + n], bit);
                                n = (n << 1) | usize::from(bit);
                            }
                            break;
                        }
                    }
                }
            }
            if no == 256 {
                continue;
            }
            add += add;
            if add > 0x1000_0000 {
                add >>= 24;
                freq.iter_mut().for_each(|f| *f >>= 24);
            }
            let fc = add + freq.get(no).copied().unwrap_or(0);
            let mut k = no;
            while k > 3 {
                mtf[k] = mtf[k - 1];
                k -= 1;
            }
            while k > 0 && fc >= freq[k - 1] {
                mtf[k] = mtf[k - 1];
                freq[k] = freq[k - 1];
                k -= 1;
            }
            mtf[k] = b;
            freq[k] = fc;
        }
    }
    for _ in 0..24 {
        e.raw_bzz(false);
    }
    e.finish()
}

struct Script {
    log: Rc<RefCell<Vec<Encoder>>>,
    rng: Rc<RefCell<Rng>>,
}

impl zp::Coder for Script {
    fn bit(&mut self, ctx: &mut u8) -> bool {
        let value = self.rng.borrow_mut().chance(30);
        if let Some(e) = self.log.borrow_mut().last_mut() {
            e.bit(ctx, value);
        }
        value
    }

    fn raw_iw(&mut self) -> bool {
        let value = self.rng.borrow_mut().chance(50);
        if let Some(e) = self.log.borrow_mut().last_mut() {
            e.raw_iw(value);
        }
        value
    }

    fn overrun(&self) -> usize {
        0
    }
}

fn iw44(width: u16, height: u16, gray: bool, slices: &[u8], seed: u64) -> (Vec<Vec<u8>>, Bitmap) {
    let mut headers: Vec<Vec<u8>> = Vec::new();
    for (n, &s) in slices.iter().enumerate() {
        let mut h = vec![n as u8, s];
        if n == 0 {
            h.extend_from_slice(&[if gray { 0x81 } else { 0x01 }, 2]);
            h.extend_from_slice(&width.to_be_bytes());
            h.extend_from_slice(&height.to_be_bytes());
            h.push(0);
        }
        headers.push(h);
    }
    let log = Rc::new(RefCell::new(Vec::new()));
    let rng = Rc::new(RefCell::new(Rng(seed)));
    let refs: Vec<&[u8]> = headers.iter().map(Vec::as_slice).collect();
    let bitmap = iw44::decode_with(&refs, 0, |_| {
        log.borrow_mut().push(Encoder::new());
        Script { log: log.clone(), rng: rng.clone() }
    })
    .unwrap();
    let streams: Vec<Encoder> = log.borrow_mut().drain(..).collect();
    let chunks = headers.into_iter().zip(streams).map(|(mut h, e)| {
        h.extend(e.finish());
        h
    });
    (chunks.collect(), bitmap)
}

fn chunk(id: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = id.to_vec();
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn form(kind: &[u8; 4], chunks: &[Vec<u8>]) -> Vec<u8> {
    let mut body = kind.to_vec();
    chunks.iter().for_each(|c| body.extend_from_slice(c));
    chunk(b"FORM", &body)
}

fn file(form: Vec<u8>) -> Vec<u8> {
    let mut out = b"AT&T".to_vec();
    out.extend(form);
    out
}

fn info_chunk(width: u16, height: u16, dpi: u16, flags: u8) -> Vec<u8> {
    let mut d = width.to_be_bytes().to_vec();
    d.extend_from_slice(&height.to_be_bytes());
    d.extend_from_slice(&[26, 0]);
    d.extend_from_slice(&dpi.to_le_bytes());
    d.extend_from_slice(&[22, flags]);
    chunk(b"INFO", &d)
}

fn directory(bundled: bool, parts: &[(&str, u8)], offsets: &[u32]) -> Vec<u8> {
    let mut rest = Vec::new();
    for _ in parts {
        rest.extend_from_slice(&[0, 0, 0]);
    }
    rest.extend(parts.iter().map(|p| p.1));
    for (id, _) in parts {
        rest.extend_from_slice(id.as_bytes());
        rest.push(0);
    }
    let mut d = vec![u8::from(bundled) << 7 | 1];
    d.extend_from_slice(&(parts.len() as u16).to_be_bytes());
    if bundled {
        offsets.iter().for_each(|o| d.extend_from_slice(&o.to_be_bytes()));
    }
    d.extend(bzz(&rest, 4096));
    d
}

fn bundle(parts: &[(&str, u8, Vec<u8>)]) -> Vec<u8> {
    let ids: Vec<(&str, u8)> = parts.iter().map(|p| (p.0, p.1)).collect();
    let size = chunk(b"DIRM", &directory(true, &ids, &vec![0; parts.len()])).len();
    let mut offset = (4 + 12 + size) as u32;
    let mut offsets = Vec::new();
    for p in parts {
        offsets.push(offset);
        offset += p.2.len() as u32;
    }
    let mut chunks = vec![chunk(b"DIRM", &directory(true, &ids, &offsets))];
    chunks.extend(parts.iter().map(|p| p.2.clone()));
    file(form(b"DJVM", &chunks))
}

struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Temp {
        let dir = std::env::temp_dir().join(format!("flit-fileinfo-djvu-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Temp(dir)
    }

    fn put(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn value(info: &crate::Info, field: Field) -> Option<String> {
    info.groups.iter().flat_map(|g| g.rows.iter()).find(|(l, _)| *l == crate::Label::Field(field)).map(|(_, v)| v.clone())
}

fn same(a: &Bitmap, b: &Bitmap) -> bool {
    a.width == b.width && a.height == b.height && a.rgba == b.rgba
}

fn single(chunks: &[Vec<u8>]) -> Vec<u8> {
    file(form(b"DJVU", chunks))
}

#[test]
fn zp_round_trips() {
    let mut rng = Rng(7);
    let mut ctx = [0u8; 8];
    let mut e = Encoder::new();
    let mut script = Vec::new();
    for i in 0..20_000 {
        let kind = rng.below(10);
        let slot = rng.below(8);
        let value = match slot {
            0 => rng.chance(2),
            1 => rng.chance(97),
            2 => i % 3 == 0,
            _ => rng.chance(40),
        };
        match kind {
            0 => e.raw_bzz(value),
            1 => e.raw_iw(value),
            _ => e.bit(&mut ctx[slot], value),
        }
        script.push((kind, slot, value));
    }
    let bytes = e.finish();
    let mut zp = zp::Zp::new(&bytes);
    let mut ctx = [0u8; 8];
    for (n, &(kind, slot, value)) in script.iter().enumerate() {
        let got = match kind {
            0 => zp.raw_bzz(),
            1 => zp.raw_iw(),
            _ => zp.bit(&mut ctx[slot]),
        };
        assert_eq!(got, value, "decision {n}");
    }
    assert!(bytes.len() < 20_000 / 8 * 2);
}

#[test]
fn bzz_round_trips() {
    let mut rng = Rng(99);
    let text = b"(metadata (title \"A Title\") (author \"Someone\"))".repeat(20);
    let cases: Vec<(Vec<u8>, usize)> = vec![(Vec::new(), 4096), (vec![42], 4096), (vec![b'a'; 300], 4096), (text.clone(), 4096), (rng.bytes(5000), 8192), (rng.bytes(3000), 1000), ((0..=255).collect(), 64)];
    for (data, block) in cases {
        let packed = bzz(&data, block);
        assert_eq!(bzz::decode(&packed, 1 << 20).as_deref(), Some(data.as_slice()), "len {} block {block}", data.len());
    }
    let packed = bzz(&text, 4096);
    assert_eq!(bzz::decode(&packed, text.len() - 1), None);
    assert!(packed.len() < text.len() / 4);
}

#[test]
fn bzz_rejects_damage() {
    let mut rng = Rng(5);
    let data = rng.bytes(2000);
    let packed = bzz(&data, 4096);
    for cut in [0, 1, 2, 3, 5, packed.len() / 2, packed.len() - 1] {
        let got = bzz::decode(&packed[..cut], 1 << 20);
        assert!(got.as_ref().is_none_or(|g| g.len() < data.len()) || got.as_deref() == Some(data.as_slice()));
    }
    for _ in 0..300 {
        let mut bad = packed.clone();
        let at = rng.below(bad.len());
        bad[at] ^= 1 << rng.below(8);
        if let Some(out) = bzz::decode(&bad, 1 << 20) {
            assert!(out.len() <= 1 << 20);
        }
        let n = rng.below(64);
        let _ = bzz::decode(&rng.bytes(n), 1 << 16);
    }
}

#[test]
fn iw44_streams_decode_like_the_script() {
    for (w, h, gray, slices, seed) in [(70u16, 50u16, false, vec![8u8, 6], 11u64), (40, 30, true, vec![12], 12), (33, 97, false, vec![4, 4, 4], 13), (1, 1, true, vec![3], 14)] {
        let (chunks, expected) = iw44(w, h, gray, &slices, seed);
        let refs: Vec<&[u8]> = chunks.iter().map(Vec::as_slice).collect();
        let got = iw44::decode(&refs, 0).unwrap();
        assert_eq!((got.width, got.height), (u32::from(w), u32::from(h)));
        assert!(same(&got, &expected), "{w}x{h}");
        if !gray {
            assert!(got.rgba.chunks(4).any(|p| p[0] != p[1] || p[1] != p[2]));
        }
    }
}

#[test]
fn iw44_reduces_large_images() {
    let (chunks, full) = iw44(300, 200, false, &[6], 21);
    let refs: Vec<&[u8]> = chunks.iter().map(Vec::as_slice).collect();
    let half = iw44::decode(&refs, 100).unwrap();
    assert_eq!((half.width, half.height), (150, 100));
    assert_eq!((full.width, full.height), (300, 200));
    let quarter = iw44::decode(&refs, 50).unwrap();
    assert_eq!((quarter.width, quarter.height), (75, 50));
}

#[test]
fn iw44_rejects_bad_headers() {
    let (chunks, _) = iw44(64, 64, false, &[4], 31);
    let mut zero = chunks[0].clone();
    zero[4..8].fill(0);
    assert!(iw44::decode(&[&zero], 0).is_none());
    let mut serial = chunks[0].clone();
    serial[0] = 1;
    assert!(iw44::decode(&[&serial], 0).is_none());
    assert!(iw44::decode(&[&chunks[0][..5]], 0).is_none());
    assert!(iw44::decode(&[], 0).is_none());
    let mut huge = chunks[0].clone();
    huge[4..8].copy_from_slice(&[0xff, 0xff, 0xff, 0xff]);
    assert!(iw44::decode(&[&huge], 0).is_none());
}

#[test]
fn single_page_metadata() {
    let anno = b"(background #ffffff) (metadata (title \"The Test Book\") (author \"Ada Lovelace and Charles Babbage\") (year \"1843\") (month \"Sep\") (isbn \"978-0-00-000000-0\") (publisher \"Taylor\") (note \"line \\\"one\\\"\\n two\"))";
    let dir = Temp::new("single");
    let path = dir.put("book.djvu", &single(&[info_chunk(2550, 3300, 300, 1), chunk(b"ANTa", anno)]));
    let info = crate::read(&path, 256).unwrap();
    assert_eq!(value(&info, Field::Title).as_deref(), Some("The Test Book"));
    assert_eq!(value(&info, Field::Authors).as_deref(), Some("Ada Lovelace, Charles Babbage"));
    assert_eq!(value(&info, Field::Published).as_deref(), Some("1843-09"));
    assert_eq!(value(&info, Field::Isbn).as_deref(), Some("978-0-00-000000-0"));
    assert_eq!(value(&info, Field::Publisher).as_deref(), Some("Taylor"));
    assert_eq!(value(&info, Field::Comments).as_deref(), Some("line \"one\" two"));
    assert_eq!(value(&info, Field::Format).as_deref(), Some("DjVu"));
    assert_eq!(value(&info, Field::Pages).as_deref(), Some("1"));
    assert_eq!(value(&info, Field::PageSize).as_deref(), Some("2550 × 3300 px (21.6 × 27.9 cm)"));
    assert_eq!(value(&info, Field::Resolution).as_deref(), Some("300 dpi"));
    assert!(info.cover.is_none());
}

#[test]
fn compressed_annotations_and_xmp() {
    let xmp = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:CreatorTool="Scanner &amp; Co"><dc:title><rdf:Alt><rdf:li xml:lang="x-default">Xmp &#x54;itle</rdf:li></rdf:Alt></dc:title><dc:creator><rdf:Seq><rdf:li>First Author</rdf:li><rdf:li>Second Author</rdf:li></rdf:Seq></dc:creator><dc:identifier>urn:isbn:9780000000001</dc:identifier><dc:date>2019-04-05T10:00:00Z</dc:date><dc:language>en</dc:language></rdf:Description></rdf:RDF></x:xmpmeta>"#;
    let text = format!("(xmp \"{}\")", xmp.replace('\\', "\\\\").replace('"', "\\\""));
    let dir = Temp::new("xmp");
    let path = dir.put("x.djv", &single(&[info_chunk(100, 200, 0, 1), chunk(b"ANTz", &bzz(text.as_bytes(), 4096))]));
    let info = crate::read(&path, 256).unwrap();
    assert_eq!(value(&info, Field::Title).as_deref(), Some("Xmp Title"));
    assert_eq!(value(&info, Field::Authors).as_deref(), Some("First Author, Second Author"));
    assert_eq!(value(&info, Field::Isbn).as_deref(), Some("9780000000001"));
    assert_eq!(value(&info, Field::Published).as_deref(), Some("2019-04-05"));
    assert_eq!(value(&info, Field::Language).as_deref(), Some("en"));
    assert_eq!(value(&info, Field::Producer).as_deref(), Some("Scanner & Co"));
    assert_eq!(value(&info, Field::PageSize).as_deref(), Some("100 × 200 px"));
    assert_eq!(value(&info, Field::Resolution), None);
}

#[test]
fn annotation_values_are_normalised() {
    assert_eq!(anno::date("D:20240131120000+01'00'"), "2024-01-31");
    assert_eq!(anno::date("2001-05-06T07:08:09"), "2001-05-06");
    assert_eq!(anno::date("1999"), "1999");
    assert_eq!(anno::month("march"), Some(3));
    assert_eq!(anno::month("13"), None);
    let mut meta = anno::Meta::default();
    anno::parse(b"(metadata (Series \"Discworld\") (number \"7\") (keywords \"fantasy; humour\") (language \"en\")) (metadata (title \"Pyramids\"))", &mut meta);
    let mut found = Found::default();
    rows(&mut found, &meta);
    let pairs: Vec<(Label, String)> = found.groups.into_iter().flat_map(|g| g.rows).collect();
    assert!(pairs.contains(&(Label::Field(Field::Series), "Discworld #7".to_string())));
    assert!(pairs.contains(&(Label::Field(Field::Genre), "fantasy, humour".to_string())));
    assert!(pairs.contains(&(Label::Field(Field::Title), "Pyramids".to_string())));
    assert!(!pairs.iter().any(|(l, _)| *l == Label::Field(Field::Number)));
}

#[test]
fn deep_and_broken_expressions_are_survived() {
    let mut meta = anno::Meta::default();
    anno::parse(&b"(".repeat(100_000), &mut meta);
    anno::parse(b"(metadata (title \"unterminated", &mut meta);
    anno::parse(b"(metadata (title \"ok\")", &mut meta);
    anno::parse(b"))))(metadata (author))", &mut meta);
    anno::parse(b"(xmp \"<a><b><c>\")", &mut meta);
    assert!(meta.authors.is_empty());
}

#[test]
fn page_background_becomes_the_cover() {
    let (chunks, expected) = iw44(70, 50, false, &[8, 6], 41);
    let mut page = vec![info_chunk(70, 50, 100, 1)];
    page.extend(chunks.iter().map(|c| chunk(b"BG44", c)));
    let dir = Temp::new("cover");
    let info = crate::read(&dir.put("c.djvu", &single(&page)), 256).unwrap();
    let cover = info.cover.unwrap();
    assert!(same(&cover, &expected));
    page[0] = info_chunk(70, 50, 100, 6);
    let info = crate::read(&dir.put("r.djvu", &single(&page)), 256).unwrap();
    let cover = info.cover.clone().unwrap();
    assert_eq!((cover.width, cover.height), (50, 70));
    assert_eq!(value(&info, Field::PageSize).as_deref(), Some("50 × 70 px (1.3 × 1.8 cm)"));
    let x = 3usize;
    let y = 10usize;
    let rotated = &cover.rgba[(y * 50 + x) * 4..][..4];
    let original = &expected.rgba[(x * 70 + (69 - y)) * 4..][..4];
    assert_eq!(rotated, original);
    let small = crate::read(&dir.put("c.djvu", &single(&page)), 20).unwrap().cover.unwrap();
    assert_eq!(small.width.max(small.height), 20);
}

#[test]
fn bundled_documents_follow_includes_and_thumbnails() {
    let (thumb, expected) = iw44(40, 30, true, &[10], 51);
    let shared = form(b"DJVI", &[chunk(b"ANTz", &bzz(b"(metadata (title \"Bundled Title\") (author \"Mary Shelley\"))", 4096))]);
    let thumbs = form(b"THUM", &[chunk(b"TH44", &thumb[0])]);
    let p1 = form(b"DJVU", &[info_chunk(800, 600, 150, 1), chunk(b"INCL", b"shared.iff")]);
    let p2 = form(b"DJVU", &[info_chunk(800, 600, 150, 1)]);
    let anno = form(b"DJVI", &[chunk(b"ANTa", b"(metadata (publisher \"Bundle House\") (title \"Ignored\"))")]);
    let parts = vec![("shared.iff", 0u8, shared), ("thumbs.thum", 2, thumbs), ("p1.djvu", 1, p1), ("p2.djvu", 1, p2), ("anno.iff", 3, anno)];
    let bytes = bundle(&parts);
    let dir = Temp::new("bundle");
    let info = crate::read(&dir.put("b.djvu", &bytes), 256).unwrap();
    assert_eq!(value(&info, Field::Format).as_deref(), Some("DjVu (bundled)"));
    assert_eq!(value(&info, Field::Pages).as_deref(), Some("2"));
    assert_eq!(value(&info, Field::Title).as_deref(), Some("Bundled Title"));
    assert_eq!(value(&info, Field::Authors).as_deref(), Some("Mary Shelley"));
    assert_eq!(value(&info, Field::Publisher).as_deref(), Some("Bundle House"));
    assert_eq!(value(&info, Field::PageSize).as_deref(), Some("800 × 600 px (13.5 × 10.2 cm)"));
    assert!(same(&info.cover.unwrap(), &expected));
    let mut walked = bytes.clone();
    walked[16..20].copy_from_slice(b"XXXX");
    let info = crate::read(&dir.put("w.djvu", &walked), 256).unwrap();
    assert_eq!(value(&info, Field::Format).as_deref(), Some("DjVu (bundled)"));
    assert_eq!(value(&info, Field::Pages).as_deref(), Some("2"));
    assert!(info.cover.is_some());
}

#[test]
fn indirect_documents_load_their_pages_safely() {
    let dir = Temp::new("indirect");
    dir.put("p1.djvu", &single(&[info_chunk(1000, 1500, 600, 1), chunk(b"ANTa", b"(metadata (title \"Indirect\"))")]));
    let index = file(form(b"DJVM", &[chunk(b"DIRM", &directory(false, &[("p1.djvu", 1), ("..\\p2.djvu", 1), ("nul", 1)], &[]))]));
    let info = crate::read(&dir.put("index.djvu", &index), 256).unwrap();
    assert_eq!(value(&info, Field::Format).as_deref(), Some("DjVu (indirect)"));
    assert_eq!(value(&info, Field::Pages).as_deref(), Some("3"));
    assert_eq!(value(&info, Field::Title).as_deref(), Some("Indirect"));
    assert_eq!(value(&info, Field::Resolution).as_deref(), Some("600 dpi"));
    assert!(info.cover.is_none());
    assert!(safe_name("p1.djvu").is_some());
    for bad in ["", "../x.djvu", "a/b", "c:x", ".hidden", "COM1.djvu", "aux", "lpt9.txt", "x\u{1}"] {
        assert!(safe_name(bad).is_none(), "{bad:?}");
    }
}

#[test]
fn foreign_and_empty_files_are_refused() {
    let dir = Temp::new("foreign");
    for bytes in [Vec::new(), b"AT&T".to_vec(), b"AT&TFORM\0\0\0\x04XXXX".to_vec(), b"%PDF-1.7 hello".to_vec(), file(form(b"DJVU", &[]))] {
        let got = crate::read(&dir.put("f.djvu", &bytes), 256);
        assert!(got.as_ref().is_none_or(|i| i.cover.is_none()));
    }
    let empty = crate::read(&dir.put("e.djvu", &file(form(b"DJVU", &[]))), 256).unwrap();
    assert_eq!(value(&empty, Field::Format).as_deref(), Some("DjVu"));
    assert_eq!(value(&empty, Field::PageSize), None);
}

fn fixtures() -> Vec<Vec<u8>> {
    let (bg, _) = iw44(48, 40, false, &[5, 3], 61);
    let (thumb, _) = iw44(16, 12, true, &[6], 62);
    let mut page = vec![info_chunk(48, 40, 300, 1), chunk(b"ANTa", b"(metadata (title \"T\") (author \"A\"))")];
    page.extend(bg.iter().map(|c| chunk(b"BG44", c)));
    let shared = form(b"DJVI", &[chunk(b"ANTz", &bzz(b"(metadata (publisher \"P\"))", 4096))]);
    let parts = vec![("s.iff", 0u8, shared), ("t.thum", 2, form(b"THUM", &[chunk(b"TH44", &thumb[0])])), ("p.djvu", 1, form(b"DJVU", &[info_chunk(16, 12, 300, 5), chunk(b"INCL", b"s.iff"), chunk(b"BG44", &bg[0])]))];
    let (dict, data, _) = dictionary_page();
    let mut fgbz = vec![0x80, 0, 1, 0, 0, 255, 0, 0, 2];
    fgbz.extend(bzz(&[0, 0, 0, 0], 4096));
    let mut bitonal = vec![info_chunk(60, 40, 300, 1), chunk(b"Djbz", &dict), chunk(b"Sjbz", &data), chunk(b"FGbz", &fgbz)];
    bitonal.extend(bg.iter().map(|c| chunk(b"BG44", c)));
    vec![single(&page), bundle(&parts), single(&bitonal)]
}

#[test]
fn truncated_and_flipped_files_never_panic() {
    let dir = Temp::new("fuzz");
    let mut rng = Rng(77);
    for (n, bytes) in fixtures().into_iter().enumerate() {
        let path = dir.0.join(format!("{n}.djvu"));
        let step = (bytes.len() / 60).max(1);
        for cut in (0..40).chain((40..bytes.len()).step_by(step)) {
            std::fs::write(&path, &bytes[..cut.min(bytes.len())]).unwrap();
            let _ = crate::read(&path, 128);
        }
        for round in 0..250 {
            let mut bad = bytes.clone();
            for _ in 0..1 + round % 4 {
                let at = rng.below(bad.len());
                bad[at] = if round % 3 == 0 { rng.next() as u8 } else { bad[at] ^ (1 << rng.below(8)) };
            }
            if round % 5 == 0 {
                let at = rng.below(bad.len());
                let end = (at + 4).min(bad.len());
                bad[at..end].fill(0xff);
            }
            std::fs::write(&path, &bad).unwrap();
            if let Some(info) = crate::read(&path, 128) {
                if let Some(c) = info.cover {
                    assert_eq!(c.rgba.len(), c.width as usize * c.height as usize * 4);
                    assert!(c.width <= 128 && c.height <= 128);
                }
            }
        }
    }
}

#[test]
fn damaged_streams_never_panic() {
    let mut rng = Rng(88);
    let (chunks, _) = iw44(64, 48, false, &[6, 4], 91);
    for round in 0..300 {
        let mut bad = chunks.clone();
        let which = rng.below(bad.len());
        let target = &mut bad[which];
        let at = rng.below(target.len());
        target[at] ^= 1 << rng.below(8);
        if round % 4 == 0 {
            let keep = rng.below(target.len() + 1);
            target.truncate(keep);
        }
        let refs: Vec<&[u8]> = bad.iter().map(Vec::as_slice).collect();
        if let Some(b) = iw44::decode(&refs, rng.below(80) as u32) {
            assert_eq!(b.rgba.len(), b.width as usize * b.height as usize * 4);
        }
        let mut text = b"(metadata (title \"x\") (xmp \"<a b='1'>t</a>\"))".to_vec();
        let at = rng.below(text.len());
        text[at] = rng.next() as u8;
        anno::parse(&text, &mut anno::Meta::default());
        let mut dirm = directory(true, &[("a", 1), ("b", 3)], &[100, 200]);
        let at = rng.below(dirm.len());
        dirm[at] ^= 1 << rng.below(8);
        let _ = super::directory(&dirm);
        let n = rng.below(64);
        let _ = iff::chunks(&rng.bytes(n));
    }
}

const JB2_LIMIT: i64 = 262_142;

fn glyph(width: usize, height: usize, rows: &[&str]) -> jb2::Symbol {
    let mut bits = vec![0u8; width * height];
    for (top, line) in rows.iter().enumerate() {
        for (x, c) in line.bytes().enumerate() {
            if c == b'#' {
                bits[(height - 1 - top) * width + x] = 1;
            }
        }
    }
    jb2::Symbol { width, height, bits }
}

fn pixel(s: &jb2::Symbol, x: i64, y: i64) -> u32 {
    if x < 0 || y < 0 || x >= s.width as i64 || y >= s.height as i64 {
        0
    } else {
        u32::from(s.bits[y as usize * s.width + x as usize])
    }
}

fn cropped(s: &jb2::Symbol) -> jb2::Symbol {
    let points: Vec<(usize, usize)> = (0..s.height).flat_map(|y| (0..s.width).map(move |x| (x, y))).filter(|&(x, y)| s.bits[y * s.width + x] != 0).collect();
    if points.is_empty() {
        return jb2::Symbol::default();
    }
    let (x0, x1) = (points.iter().map(|p| p.0).min().unwrap(), points.iter().map(|p| p.0).max().unwrap());
    let (y0, y1) = (points.iter().map(|p| p.1).min().unwrap(), points.iter().map(|p| p.1).max().unwrap());
    let (w, h) = (x1 - x0 + 1, y1 - y0 + 1);
    let bits = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| s.bits[(y + y0) * s.width + x + x0]).collect();
    jb2::Symbol { width: w, height: h, bits }
}

struct Jb2Writer {
    e: Encoder,
    ctx: Vec<u8>,
    kids: Vec<[usize; 2]>,
    direct: [u8; 1024],
    refine: [u8; 2048],
    offset: u8,
    first_left: i64,
    first_bottom: i64,
    last_right: i64,
    baseline: [i64; 3],
    slot: usize,
}

impl Jb2Writer {
    fn new() -> Jb2Writer {
        Jb2Writer { e: Encoder::new(), ctx: vec![0; 16], kids: vec![[0, 0]; 16], direct: [0; 1024], refine: [0; 2048], offset: 0, first_left: -1, first_bottom: 0, last_right: 0, baseline: [0; 3], slot: 2 }
    }

    fn child(&mut self, node: usize, right: bool) -> usize {
        let side = usize::from(right);
        if self.kids[node][side] == 0 {
            self.kids[node][side] = self.ctx.len();
            self.ctx.push(0);
            self.kids.push([0, 0]);
        }
        self.kids[node][side]
    }

    fn num(&mut self, root: usize, low: i64, high: i64, value: i64) {
        assert!((low..=high).contains(&value));
        let (mut low, mut high, mut v) = (low, high, value);
        let (mut negative, mut cutoff, mut phase, mut range, mut node) = (false, 0i64, 1, i64::MAX, root);
        while range != 1 {
            let want = if phase == 1 { value >= 0 } else { v >= cutoff };
            let decision = if low >= cutoff {
                true
            } else if high >= cutoff {
                self.e.bit(&mut self.ctx[node], want);
                want
            } else {
                false
            };
            assert_eq!(decision, want);
            node = self.child(node, decision);
            match phase {
                1 => {
                    negative = !decision;
                    if negative {
                        (low, high, v) = (-high - 1, -low - 1, -value - 1);
                    }
                    phase = 2;
                    cutoff = 1;
                }
                2 => {
                    if decision {
                        cutoff = cutoff * 2 + 1;
                    } else {
                        phase = 3;
                        range = (cutoff + 1) / 2;
                        cutoff = if range == 1 { 0 } else { cutoff - range / 2 };
                    }
                }
                _ => {
                    range /= 2;
                    if range != 1 {
                        cutoff += if decision { range / 2 } else { -(range / 2) };
                    } else if !decision {
                        cutoff -= 1;
                    }
                }
            }
        }
        assert_eq!(if negative { -cutoff - 1 } else { cutoff }, value);
    }

    fn record(&mut self, kind: i64) {
        self.num(0, 0, 11, kind);
    }

    fn start(&mut self, width: i64, height: i64, inherit: Option<i64>) {
        if let Some(n) = inherit {
            self.record(9);
            self.num(4, 0, JB2_LIMIT, n);
        }
        self.record(0);
        self.num(1, 0, JB2_LIMIT, width);
        self.num(1, 0, JB2_LIMIT, height);
        self.e.bit(&mut 0, false);
        self.first_bottom = height - 1;
    }

    fn direct(&mut self, s: &jb2::Symbol) {
        self.num(2, 0, JB2_LIMIT, s.width as i64);
        self.num(3, 0, JB2_LIMIT, s.height as i64);
        for y in (0..s.height as i64).rev() {
            for x in 0..s.width as i64 {
                let p = |dx: i64, dy: i64| pixel(s, x + dx, y + dy);
                let r2 = p(-1, 2) << 2 | p(0, 2) << 1 | p(1, 2);
                let r1 = p(-2, 1) << 4 | p(-1, 1) << 3 | p(0, 1) << 2 | p(1, 1) << 1 | p(2, 1);
                let r0 = p(-2, 0) << 1 | p(-1, 0);
                let idx = (r2 << 7 | r1 << 2 | r0) as usize;
                self.e.bit(&mut self.direct[idx], p(0, 0) == 1);
            }
        }
    }

    fn refined(&mut self, base: &jb2::Symbol, s: &jb2::Symbol) {
        self.num(6, -JB2_LIMIT - 1, JB2_LIMIT, s.width as i64 - base.width as i64);
        self.num(7, -JB2_LIMIT - 1, JB2_LIMIT, s.height as i64 - base.height as i64);
        let sy = ((base.height as i64 - 1) >> 1) - ((s.height as i64 - 1) >> 1);
        let sx = ((base.width as i64 - 1) >> 1) - ((s.width as i64 - 1) >> 1);
        for y in (0..s.height as i64).rev() {
            for x in 0..s.width as i64 {
                let c = |dx: i64, dy: i64| pixel(s, x + dx, y + dy);
                let m = |dx: i64, dy: i64| pixel(base, x + sx + dx, y + sy + dy);
                let idx = (c(-1, 1) << 10 | c(0, 1) << 9 | c(1, 1) << 8 | c(-1, 0) << 7 | m(0, 1) << 6 | m(-1, 0) << 5 | m(0, 0) << 4 | m(1, 0) << 3 | m(-1, -1) << 2 | m(0, -1) << 1 | m(1, -1)) as usize;
                self.e.bit(&mut self.refine[idx], c(0, 0) == 1);
            }
        }
    }

    fn place(&mut self, s: &jb2::Symbol, x: i64, y: i64, new_line: bool) {
        self.e.bit(&mut self.offset, new_line);
        if new_line {
            self.num(8, -JB2_LIMIT - 1, JB2_LIMIT, x - self.first_left);
            self.num(9, -JB2_LIMIT - 1, JB2_LIMIT, y + s.height as i64 - 1 - self.first_bottom);
            self.first_left = x;
            self.first_bottom = y;
            self.baseline = [y; 3];
        } else {
            let [a, b, c] = self.baseline;
            let median = a.max(b).min(a.min(b).max(c));
            self.num(10, -JB2_LIMIT - 1, JB2_LIMIT, x - self.last_right);
            self.num(11, -JB2_LIMIT - 1, JB2_LIMIT, y - median);
        }
        self.slot = (self.slot + 1) % 3;
        self.baseline[self.slot] = y;
        self.last_right = x + s.width as i64 - 1;
    }

    fn reset(&mut self) {
        self.record(9);
        self.ctx = vec![0; 16];
        self.kids = vec![[0, 0]; 16];
    }

    fn finish(mut self) -> Vec<u8> {
        self.record(11);
        self.e.finish()
    }
}

struct Sheet {
    width: usize,
    height: usize,
    px: Vec<u8>,
    blits: Vec<(i64, i64)>,
}

impl Sheet {
    fn new(width: usize, height: usize) -> Sheet {
        Sheet { width, height, px: vec![0; width * height], blits: Vec::new() }
    }

    fn draw(&mut self, s: &jb2::Symbol, x: i64, y: i64) {
        for r in 0..s.height as i64 {
            for c in 0..s.width as i64 {
                let (px, py) = (x + c, y + r);
                if pixel(s, c, r) == 1 && px >= 0 && py >= 0 && (px as usize) < self.width && (py as usize) < self.height {
                    self.px[py as usize * self.width + px as usize] = 1;
                }
            }
        }
        self.blits.push((x, y));
    }
}

impl jb2::Canvas for Sheet {
    fn start(&mut self, width: usize, height: usize) -> bool {
        *self = Sheet::new(width, height);
        true
    }

    fn blit(&mut self, symbol: &jb2::Symbol, x: i64, y: i64) {
        self.draw(symbol, x, y);
    }
}

fn letters() -> [jb2::Symbol; 4] {
    [glyph(6, 7, &[".##...", "#..#..", "#..#..", "####..", "#..#..", "#..#..", "#..#.."]), glyph(4, 5, &["####", "#...", "###.", "#...", "####"]), glyph(3, 3, &["#.#", ".#.", "#.#"]), glyph(5, 6, &["", ".###.", "#...#", "#...#", ".###.", ""])]
}

fn jb2_page() -> (Vec<u8>, Sheet) {
    let [a, b, c, d] = letters();
    let mut refined = cropped(&a);
    refined.bits[1] = 1;
    let mut w = Jb2Writer::new();
    let mut sheet = Sheet::new(60, 40);
    w.start(60, 40, None);
    w.record(1);
    w.direct(&a);
    w.place(&a, 3, 28, true);
    sheet.draw(&a, 3, 28);
    let a0 = cropped(&a);
    w.record(7);
    w.num(5, 0, 0, 0);
    w.place(&a0, 12, 28, false);
    sheet.draw(&a0, 12, 28);
    w.record(4);
    w.num(5, 0, 0, 0);
    w.refined(&a0, &refined);
    w.place(&refined, 20, 27, false);
    sheet.draw(&refined, 20, 27);
    w.record(8);
    w.direct(&b);
    w.num(12, 1, 60, 41);
    w.num(13, 1, 40, 5 + b.height as i64);
    sheet.draw(&b, 40, 5);
    w.record(10);
    w.num(14, 0, JB2_LIMIT, 2);
    w.num(15, 0, 255, i64::from(b'h'));
    w.num(15, 0, 255, i64::from(b'i'));
    w.reset();
    w.record(3);
    w.direct(&c);
    w.place(&c, 2, 10, true);
    sheet.draw(&c, 2, 10);
    w.record(2);
    w.direct(&d);
    w.record(7);
    w.num(5, 0, 2, 2);
    let d0 = cropped(&d);
    w.place(&d0, 30, 9, false);
    sheet.draw(&d0, 30, 9);
    w.record(6);
    w.num(5, 0, 2, 1);
    let r0 = cropped(&refined);
    w.refined(&r0, &b);
    w.place(&b, 56, 0, false);
    sheet.draw(&b, 56, 0);
    (w.finish(), sheet)
}

#[test]
fn jb2_records_rebuild_the_page() {
    let (data, expected) = jb2_page();
    let mut sheet = Sheet::new(0, 0);
    let library = jb2::decode(&data, &mut || None, &mut sheet).unwrap();
    assert_eq!((sheet.width, sheet.height), (60, 40));
    assert_eq!(sheet.blits, expected.blits);
    assert!(sheet.px == expected.px);
    assert_eq!(library.len(), 3);
    assert_eq!((library[0].width, library[0].height), (4, 7));
    assert_eq!((library[2].width, library[2].height), (5, 4));
    let mut short = Sheet::new(0, 0);
    assert!(jb2::decode(&data[..data.len() / 2], &mut || None, &mut short).is_none());
}

fn dictionary_page() -> (Vec<u8>, Vec<u8>, Sheet) {
    let [a, _, c, d] = letters();
    let mut w = Jb2Writer::new();
    w.start(0, 0, None);
    for s in [&a, &d] {
        w.record(2);
        w.direct(s);
    }
    let dict = w.finish();
    let mut w = Jb2Writer::new();
    let mut sheet = Sheet::new(60, 40);
    w.start(60, 40, Some(2));
    let d0 = cropped(&d);
    w.record(7);
    w.num(5, 0, 1, 1);
    w.place(&d0, 5, 20, true);
    sheet.draw(&d0, 5, 20);
    w.record(1);
    w.direct(&c);
    w.place(&c, 15, 21, false);
    sheet.draw(&c, 15, 21);
    w.record(7);
    w.num(5, 0, 2, 2);
    w.place(&c, 25, 19, false);
    sheet.draw(&c, 25, 19);
    (dict, w.finish(), sheet)
}

#[test]
fn shared_dictionaries_and_palettes_colour_the_cover() {
    let (dict, data, expected) = dictionary_page();
    let mut sheet = Sheet::new(0, 0);
    assert!(jb2::decode(&data, &mut || None, &mut sheet).is_none());
    let library = jb2::decode(&dict, &mut || None, &mut ()).unwrap();
    assert_eq!(library.len(), 2);
    jb2::decode(&data, &mut || Some(library.clone()), &mut sheet).unwrap();
    assert!(sheet.px == expected.px);
    let dir = Temp::new("jb2");
    let page = single(&[info_chunk(60, 40, 300, 1), chunk(b"Djbz", &dict), chunk(b"Sjbz", &data)]);
    let cover = crate::read(&dir.put("j.djvu", &page), 256).unwrap().cover.unwrap();
    assert_eq!((cover.width, cover.height), (60, 40));
    for top in 0..40 {
        for x in 0..60 {
            let black = expected.px[(39 - top) * 60 + x] == 1;
            let at = (top * 60 + x) * 4;
            assert_eq!(&cover.rgba[at..at + 4], if black { &[0, 0, 0, 255] } else { &[255, 255, 255, 255] }, "{x},{top}");
        }
    }
    let mut fgbz = vec![0x80, 0, 2, 0, 0, 255, 255, 0, 0, 0, 0, 3];
    fgbz.extend(bzz(&[0, 0, 0, 1, 0, 0], 4096));
    let page = single(&[info_chunk(60, 40, 300, 1), chunk(b"Djbz", &dict), chunk(b"Sjbz", &data), chunk(b"FGbz", &fgbz)]);
    let cover = crate::read(&dir.put("p.djvu", &page), 256).unwrap().cover.unwrap();
    let colour = |x: usize, y: usize| {
        let at = ((39 - y) * 60 + x) * 4;
        cover.rgba[at..at + 3].to_vec()
    };
    let d0 = cropped(&letters()[3]);
    let (dx, dy) = (0..d0.width * d0.height).map(|i| (i % d0.width, i / d0.width)).find(|&(x, y)| d0.bits[y * d0.width + x] == 1).unwrap();
    assert_eq!(colour(5 + dx, 20 + dy), vec![255, 0, 0]);
    assert_eq!(colour(15, 21), vec![0, 0, 255]);
    assert_eq!(colour(25, 19), vec![255, 0, 0]);
    let mut big = vec![info_chunk(60, 40, 300, 1), chunk(b"Sjbz", &data)];
    let none = crate::read(&dir.put("n.djvu", &single(&big)), 256).unwrap();
    assert!(none.cover.is_none());
    big.insert(1, chunk(b"Djbz", &dict));
    assert!(crate::read(&dir.put("n.djvu", &single(&big)), 256).unwrap().cover.is_some());
}

#[test]
fn damaged_jb2_never_panics() {
    let (data, _) = jb2_page();
    let (dict, page, _) = dictionary_page();
    let library = jb2::decode(&dict, &mut || None, &mut ()).unwrap();
    let mut rng = Rng(123);
    for round in 0..600 {
        let mut bad = if round % 2 == 0 { data.clone() } else { page.clone() };
        for _ in 0..1 + round % 3 {
            let at = rng.below(bad.len());
            bad[at] ^= 1 << rng.below(8);
        }
        if round % 7 == 0 {
            let keep = rng.below(bad.len());
            bad.truncate(keep);
        }
        let mut sheet = Sheet::new(0, 0);
        let _ = jb2::decode(&bad, &mut || Some(library.clone()), &mut sheet);
        let _ = jb2::decode(&rng.bytes(32), &mut || None, &mut ());
    }
}

#[test]
fn renderer_fallback_declines_quietly() {
    let dir = Temp::new("tool");
    assert!(tool::render(&dir.0.join("missing.djvu")).is_none());
    assert!(tool::render(Path::new("-page=2")).is_none());
    let junk = dir.put("junk.djvu", b"AT&TFORM\0\0\0\x04DJVU");
    let started = std::time::Instant::now();
    assert!(tool::render(&junk).is_none_or(|p| p.starts_with(b"P6")));
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}
