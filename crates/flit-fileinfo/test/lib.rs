use super::*;

#[test]
fn ranged_reads_keep_exact_length_and_handle_short_or_missing_data() {
    let bytes = vec![42; 100_000];
    let mut src = std::io::Cursor::new(&bytes);
    assert_eq!(read_at(&mut src, 2, 0), Some(Vec::new()));
    assert_eq!(read_at(&mut src, 10, 99_990).unwrap(), bytes[10..]);
    assert!(read_at(&mut src, 10, 99_991).is_none());
    assert!(read_at(&mut src, 100_000, usize::MAX).is_none());
}

#[test]
fn values_are_tidied_and_capped() {
    assert_eq!(tidy("  Terry\n\t Pratchett  "), "Terry Pratchett");
    let long = "word ".repeat(400);
    let t = tidy(&long);
    assert!(t.chars().count() <= MAX_VALUE_CHARS + 1 && t.ends_with('…'));
}

#[test]
fn known_extensions_have_a_kind() {
    assert_eq!(kind(b"FB2"), Some(Kind::Book));
    assert_eq!(kind(b"dll"), Some(Kind::Program));
    assert_eq!(kind(b"txt"), None);
}

#[test]
fn rows_repeat_only_with_new_values() {
    let mut f = Found::default();
    f.field(Section::Book, Field::Authors, "A");
    f.field(Section::Book, Field::Authors, "A");
    f.field(Section::Book, Field::Authors, "B");
    f.field(Section::Book, Field::Title, "  ");
    assert_eq!(f.groups[0].rows.len(), 2);
}

#[test]
fn covers_shrink_to_the_requested_side() {
    let big = Bitmap { width: 400, height: 200, rgba: vec![200; 400 * 200 * 4] };
    let small = picture::fit(big, 100);
    assert_eq!((small.width, small.height), (100, 50));
    assert!(small.rgba.iter().all(|&v| v == 200));
}

#[test]
fn ppm_covers_decode() {
    let mut ppm = b"P6\n# c\n2 1\n255\n".to_vec();
    ppm.extend_from_slice(&[255, 0, 0, 0, 0, 255]);
    let b = picture::decode(&ppm, 10).unwrap();
    assert_eq!((b.width, b.height), (2, 1));
    assert_eq!(&b.rgba[..4], &[255, 0, 0, 255]);
}
