use super::*;

fn rt(u: &[u16]) {
    let mut w = Vec::new();
    push_utf16(&mut w, u);
    let mut back = Vec::new();
    to_utf16(&w, &mut back);
    assert_eq!(back, u, "roundtrip of {u:x?}");
}

#[test]
fn utf16_roundtrip() {
    rt(&[]);
    rt(&"hello.txt".encode_utf16().collect::<Vec<_>>());
    rt(&"Привет мир 日本 🎉".encode_utf16().collect::<Vec<_>>());
    rt(&[0xD800]);
    rt(&[0xDC00, b'a' as u16]);
    rt(&[0xD83D, 0xD83D, 0xDE00]);
    rt(&[b'x' as u16, 0xDFFF]);
}

#[test]
fn valid_utf16_is_utf8() {
    let s = "Привет 🎉.txt";
    let mut w = Vec::new();
    push_utf16(&mut w, &s.encode_utf16().collect::<Vec<_>>());
    assert_eq!(w, s.as_bytes());
    assert!(matches!(display(&w), Cow::Borrowed(_)));
}

#[test]
fn display_lossy() {
    let mut w = b"a".to_vec();
    push_utf16(&mut w, &[0xD800]);
    w.push(b'b');
    assert_eq!(display(&w), "a\u{FFFD}b");
    assert_eq!(display(b"x\xFFy"), "x\u{FFFD}y");
}

#[test]
fn extension_keys_preserve_unicode_lowercasing_and_borrow_common_ascii() {
    let mut scratch = FoldedExt::default();
    for ext in ["", "jpg", "PDF", "Ab12", "X0123456789012345678901234567890", "İΣ", "ДОК", "�A"] {
        let folded = lowercase_ext(ext, &mut scratch);
        assert_eq!(folded, ext.to_lowercase());
        if ext.is_ascii() && ext.len() <= 24 {
            assert!(matches!(folded, std::borrow::Cow::Borrowed(_)));
        }
    }
}

#[test]
fn extension() {
    assert_eq!(ext_len(b"a.txt"), 3);
    assert_eq!(ext_len(b"archive.tar.gz"), 2);
    assert_eq!(ext_len(b".gitignore"), 9);
    assert_eq!(ext_len(b"noext"), 0);
    assert_eq!(ext_len(b"trailing."), 0);
}

#[test]
fn type_ahead_prefix() {
    assert!(starts_with_ci("Документы".as_bytes(), "док"));
    assert!(starts_with_ci(b"README.md", "read"));
    assert!(!starts_with_ci(b"RE", "read"));
}

#[test]
fn link_names_follow_the_language_and_keep_raw_bytes() {
    crate::i18n::set_lang(crate::i18n::Lang::En);
    assert_eq!(link_name(b"report.txt"), b"Link to report.txt");
    assert_eq!(link_name(b"odd\xFF"), b"Link to odd\xFF");
    crate::i18n::set_lang(crate::i18n::Lang::ZhCn);
    assert_eq!(link_name(b"a"), "指向 a 的链接".as_bytes());
    assert_eq!(link_name_in(b"a", crate::i18n::Lang::Ru), "Ссылка на a".as_bytes());
    assert_eq!(link_name_in(b"a", crate::i18n::Lang::En), b"Link to a");
    assert_eq!(copy_suffix_in(crate::i18n::Lang::En), " - Copy");
    assert_eq!(copy_suffix_in(crate::i18n::Lang::De), " - Kopie");
    assert!(crate::i18n::Lang::ALL.iter().all(|&l| copy_suffix_in(l).starts_with(" - ")));
    crate::i18n::set_lang(crate::i18n::Lang::En);
}
