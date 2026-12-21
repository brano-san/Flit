use super::*;
use crate::book::zipped::tests::{cover_size, mangled, tiny_png, value, zip_of};

const INFO: &[u8] = br#"<?xml version="1.0"?>
<ComicInfo xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <Title>The Long Night</Title>
  <Series>Night Watch</Series>
  <Number>3</Number>
  <Count>12</Count>
  <Volume>2</Volume>
  <Summary>Vimes &lt;b&gt;returns&lt;/b&gt;.</Summary>
  <Year>2004</Year><Month>7</Month><Day>9</Day>
  <Writer>Ann Writer, Bob Writer</Writer>
  <Penciller>Carl Pen</Penciller>
  <Inker>Carl Pen, Dina Ink</Inker>
  <CoverArtist>Eve Cover</CoverArtist>
  <Publisher>Doubleday</Publisher>
  <Genre>Fantasy</Genre>
  <LanguageISO>en</LanguageISO>
  <PageCount>24</PageCount>
  <Characters>Vimes, Carrot</Characters>
</ComicInfo>"#;

struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("flit-fileinfo-comic-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }

    fn read(&self, name: &str, bytes: &[u8]) -> Option<Found> {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        let ext = path.extension().unwrap().to_string_lossy().into_owned();
        read(&mut File::open(&path).unwrap(), &path, &ext)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn raw_rar(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let block = |body: &[u8]| {
        let crc = crc32(body);
        [&((crc & 0xFFFF) as u16).to_le_bytes()[..], body].concat()
    };
    let mut out = b"Rar!\x1a\x07\x00".to_vec();
    out.extend(block(&[0x73, 0, 0, 13, 0, 0, 0, 0, 0, 0, 0]));
    for &(name, data) in entries {
        let mut h = vec![0x74];
        h.extend_from_slice(&0x8000u16.to_le_bytes());
        h.extend_from_slice(&((32 + name.len()) as u16).to_le_bytes());
        h.extend_from_slice(&(data.len() as u32).to_le_bytes());
        h.extend_from_slice(&(data.len() as u32).to_le_bytes());
        h.push(2);
        h.extend_from_slice(&crc32(data).to_le_bytes());
        h.extend_from_slice(&0x5821_0000u32.to_le_bytes());
        h.extend_from_slice(&[20, 0x30]);
        h.extend_from_slice(&(name.len() as u16).to_le_bytes());
        h.extend_from_slice(&0x20u32.to_le_bytes());
        h.extend_from_slice(name.as_bytes());
        out.extend(block(&h));
        out.extend_from_slice(data);
    }
    out.extend(block(&[0x7B, 0x00, 0x40, 7, 0]));
    out
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = flate2::Crc::new();
    c.update(data);
    c.sum()
}

fn raw_tar(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for &(name, data) in entries {
        let mut h = [0u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        h[100..107].copy_from_slice(b"0000644");
        h[108..115].copy_from_slice(b"0000000");
        h[116..123].copy_from_slice(b"0000000");
        h[124..135].copy_from_slice(format!("{:011o}", data.len()).as_bytes());
        h[136..147].copy_from_slice(b"00000000000");
        h[148..156].copy_from_slice(b"        ");
        h[156] = b'0';
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
        h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        out.extend_from_slice(&h);
        out.extend_from_slice(data);
        out.resize(out.len().div_ceil(512) * 512, 0);
    }
    out.resize(out.len() + 1024, 0);
    out
}

#[test]
fn cbz_reads_comic_info_and_takes_the_first_page_in_natural_order() {
    let s = Scratch::new("cbz");
    let (p1, p2, p10, mac) = (tiny_png(3, 4), tiny_png(5, 5), tiny_png(6, 6), tiny_png(9, 9));
    let bytes = zip_of(&[("__MACOSX/._page1.png", &mac), (".hidden.png", &mac), ("pages/page10.png", &p10), ("pages/page2.png", &p2), ("pages/page1.png", &p1), ("ComicInfo.xml", INFO), ("notes.txt", b"x")]);
    let f = s.read("issue.cbz", &bytes).unwrap();
    assert_eq!(value(&f, Field::Title).as_deref(), Some("The Long Night"));
    assert_eq!(value(&f, Field::Series).as_deref(), Some("Night Watch #3"));
    assert_eq!(value(&f, Field::Number).as_deref(), Some("3 / 12"));
    assert_eq!(value(&f, Field::Volume).as_deref(), Some("2"));
    assert_eq!(value(&f, Field::Description).as_deref(), Some("Vimes returns."));
    assert_eq!(value(&f, Field::Published).as_deref(), Some("2004-07-09"));
    assert_eq!(value(&f, Field::Authors).as_deref(), Some("Ann Writer, Bob Writer"));
    assert_eq!(value(&f, Field::Illustrators).as_deref(), Some("Carl Pen, Dina Ink, Eve Cover"));
    assert_eq!(value(&f, Field::Publisher).as_deref(), Some("Doubleday"));
    assert_eq!(value(&f, Field::Genre).as_deref(), Some("Fantasy"));
    assert_eq!(value(&f, Field::Language).as_deref(), Some("en"));
    assert_eq!(value(&f, Field::Pages).as_deref(), Some("24"));
    assert_eq!(value(&f, Field::Characters).as_deref(), Some("Vimes, Carrot"));
    assert_eq!(value(&f, Field::Images).as_deref(), Some("3"));
    assert_eq!(value(&f, Field::Format).as_deref(), Some("CBZ"));
    assert_eq!(cover_size(&f), Some((3, 4)));
}

#[test]
fn an_early_cover_page_wins_and_late_ones_do_not() {
    let s = Scratch::new("named");
    let (a, cover) = (tiny_png(2, 2), tiny_png(7, 3));
    let f = s.read("a.cbz", &zip_of(&[("001.png", &a), ("002.png", &a), ("000_Cover.png", &cover)])).unwrap();
    assert_eq!(cover_size(&f), Some((7, 3)));
    let pages: Vec<(String, Vec<u8>)> = (0..9).map(|i| (format!("{i:03}.png"), a.clone())).chain([("zz_cover.png".to_owned(), cover.clone())]).collect();
    let refs: Vec<(&str, &[u8])> = pages.iter().map(|(n, d)| (n.as_str(), d.as_slice())).collect();
    let f = s.read("b.cbz", &zip_of(&refs)).unwrap();
    assert_eq!(cover_size(&f), Some((2, 2)));
}

#[test]
fn rar_and_tar_comics_use_the_archive_reader_and_mislabels_are_sniffed() {
    let s = Scratch::new("rar");
    let (p1, p2) = (tiny_png(4, 3), tiny_png(8, 8));
    let rar = raw_rar(&[("Book\\p2.png", &p2), ("Book\\p1.png", &p1), ("ComicInfo.xml", INFO)]);
    let f = s.read("x.cbr", &rar).unwrap();
    assert_eq!(value(&f, Field::Format).as_deref(), Some("CBR"));
    assert_eq!(value(&f, Field::Title).as_deref(), Some("The Long Night"));
    assert_eq!(value(&f, Field::Images).as_deref(), Some("2"));
    assert_eq!(cover_size(&f), Some((4, 3)));
    let tar = raw_tar(&[("b/p2.png", &p2), ("b/p1.png", &p1)]);
    let f = s.read("x.cbt", &tar).unwrap();
    assert_eq!(value(&f, Field::Format).as_deref(), Some("CBT"));
    assert_eq!(cover_size(&f), Some((4, 3)));
    let f = s.read("mislabeled.cbr", &zip_of(&[("p1.png", &p1)])).unwrap();
    assert_eq!(value(&f, Field::Format).as_deref(), Some("CBZ"));
    assert_eq!(cover_size(&f), Some((4, 3)));
}

#[test]
fn comics_without_images_or_info_and_damaged_ones() {
    let s = Scratch::new("bad");
    let f = s.read("empty.cbz", &zip_of(&[("readme.txt", b"hi")])).unwrap();
    assert!(f.cover.is_none());
    assert_eq!(value(&f, Field::Format).as_deref(), Some("CBZ"));
    assert!(s.read("text.cbz", b"just text").is_none());
    let p1 = tiny_png(4, 3);
    let valid = zip_of(&[("p1.png", &p1), ("ComicInfo.xml", INFO)]);
    mangled(&valid, |bytes| {
        let _ = s.read("m.cbz", &bytes);
    });
    let rar = raw_rar(&[("p1.png", &p1), ("ComicInfo.xml", INFO)]);
    let mut k = 0;
    mangled(&rar, |bytes| {
        k += 1;
        if k % 4 == 0 {
            let _ = s.read("m.cbr", &bytes);
        }
    });
}

#[test]
fn cached_page_order_matches_stable_natural_order_including_exact_ties() {
    let names = ["Page 2", "Page 02", "page 2", "Páge 2", "Page 10", "Страница", "ΟΣ", "ß", "東京", "Page 2"];
    let entries: Vec<_> = (0..4096)
        .map(|index| {
            let path = format!("Том {}/{} {}.PNG", index % 3, names[index % names.len()], index * 13 % 97);
            Entry { index, name: path.clone(), path }
        })
        .collect();
    let mut expected: Vec<_> = entries.iter().collect();
    expected.sort_by(|a, b| flit_core::sort::natural_cmp(a.path.as_bytes(), b.path.as_bytes(), CaseMode::Insensitive));
    let mut actual: Vec<_> = entries.iter().collect();
    sort_images(&mut actual);
    assert!(actual.iter().zip(expected).all(|(a, b)| a.index == b.index));
}
