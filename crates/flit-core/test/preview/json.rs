use super::*;

fn reference_rows(data: &Data, query: &str) -> Vec<u32> {
    let matches = |s: &str| s.contains(query) || s.to_lowercase().contains(query);
    let mut matched = vec![false; data.nodes.len()];
    for (i, node) in data.nodes.iter().enumerate().rev() {
        let id = i as u32;
        if matched[i] || id != 0 && matches(&data.key(id)) || !matches!(data.raw(id).as_bytes()[0], b'[' | b'{') && matches(&data.value(id)) {
            matched[i] = true;
            matched[node.parent as usize] = true;
        }
    }
    matched.iter().enumerate().filter_map(|(i, &keep)| keep.then_some(i as u32)).collect()
}

#[test]
fn filtering_preserves_unicode_context_escapes_indices_and_ancestors() {
    for text in [
        r#"[{"Документ":"данные","key":"AΣ'B","nested":[true,null,{"İ":"ΑΘΉΝΑΣ"}]},{"д\u043Eм":"\u0414ом","K":"K","K":"É"},0,1.2e+3,"É","ß","𐐀","ΟΣ","AΣ́","Σ","x","last"]"#,
        r#"{"a":[],"a":{"b":[{},{"C":"\ud83d\ude00"}]},"ABC":"abc","x\ty":"a\nB"}"#,
        r#""ДОКУМЕНТ""#,
        "false",
        "[]",
    ] {
        let data = parse(text.as_bytes(), b"json", || true).unwrap().data;
        for query in ["", "$", "документ", "ДОКУМЕНТ", "дом", "σ", "ς", "ος", "σ'", "ας", "i\u{307}", "i", "k", "e\u{301}", "é", "ss", "𐐨", "😀", "x\ty", "\nb", "0", "1", "10", "true", "null", "+3", "abc", "ABC", "aBc", "missing"] {
            let filter = Filter { data: data.clone(), gen: 0, cancel: GenToken::default(), query: query.into() };
            assert_eq!(filter.run().unwrap(), reference_rows(&data, query), "{text} {query:?}");
        }
    }
}

#[test]
fn long_mixed_fields_bypass_the_scalar_lowercase_buffer() {
    let mut scratch = String::with_capacity(16);
    let before = scratch.capacity();
    for suffix in ["Д", "İ", "Σ", "Σ'B"] {
        let text = format!("{}{suffix}", "X".repeat(4096));
        let lower = text.to_lowercase();
        for query in ["xд", "xi\u{307}", "xς", "xσ'b", "missing"] {
            assert_eq!(crate::preview::lowercase_contains(&text, query, &mut scratch), lower.contains(query));
        }
        assert_eq!(scratch.capacity(), before);
    }
}

#[test]
fn large_ascii_fields_do_not_double_the_buffer_for_one_extra_byte() {
    let mut scratch = String::new();
    let text = "X".repeat(3 * 1024 * 1024 + 1);
    for field in [&text[1..], &text] {
        assert!(!crate::preview::lowercase_contains(field, "missing", &mut scratch));
        assert!(scratch.capacity() <= text.len() + 64 * 1024, "{}", scratch.capacity());
    }
}

#[test]
fn cancelled_filter_does_not_publish_partial_rows() {
    let text = format!("[{}true]", "null,".repeat(4096));
    let data = parse(text.as_bytes(), b"json", || true).unwrap().data;
    let filter = Filter { data, gen: 1, cancel: GenToken::default(), query: "null".into() };
    assert_eq!(filter.run(), None);
    filter.cancel.set(1);
    assert_eq!(filter.run().unwrap().len(), 4097);
    filter.cancel.set(2);
    assert_eq!(filter.run(), None);
}

#[test]
fn large_tree_does_not_keep_thousands_of_spare_node_slots() {
    let text = format!("[{}true]", "null,".repeat(10_000));
    let tree = parse(text.as_bytes(), b"json", || true).unwrap();
    assert_eq!(tree.data.nodes.len(), 10_002);
    assert!(tree.data.nodes.capacity() - tree.data.nodes.len() < 4096);
    assert_eq!(tree.data.path(10_001), "$[10000]");
    assert_eq!(tree.data.value(10_001), "true");
}

#[test]
fn preserves_keys_numbers_strings_and_paths() {
    let tree = parse(br#"{"items":[0,true,null,{"name":"a\tb"}],"x.y":1234567890123456789012,"x.y":false}"#, b"json", || true).unwrap();
    let data = tree.data;
    assert_eq!(data.nodes.len(), 9);
    assert_eq!(data.depth, 3);
    assert_eq!(data.nodes[0].count, 3);
    assert_eq!(data.path(6), "$.items[3].name");
    assert_eq!(data.path(7), r#"$["x.y"]"#);
    assert_eq!(data.value(7), "1234567890123456789012");
    assert_eq!(data.value(6), "a\tb");
    assert_eq!(data.value(5), r#"{"name":"a\tb"}"#);
    assert_eq!(data.key(8), "x.y");
    assert_eq!(data.display(1).0, "[4]");
    let mut scratch = String::new();
    for id in 0..data.nodes.len() as u32 {
        assert_eq!(data.label_in(id, Some(&mut scratch)), data.label(id));
        assert_eq!(data.display_in(id, Some(&mut scratch)), data.display(id));
    }
    assert_eq!(data.label_in(5, Some(&mut scratch)), "[3]");
    assert_eq!(data.display_in(5, Some(&mut scratch)).0, "{1}");
    assert_eq!(tree.visible, [0, 1, 2, 3, 4, 5, 7, 8]);
}

#[test]
fn strict_error_and_line_records_keep_original_positions() {
    assert_eq!(parse(b"{\n  \"x\": ?}", b"json", || true).unwrap_err(), Error::Invalid { line: 2, column: 8 });
    assert_eq!(parse(b"123\n\n  ?\n", b"jsonl", || true).unwrap_err(), Error::Invalid { line: 3, column: 3 });
    let records = parse(b"{\"a\":1}\n\n[false]\r\n", b"NDJSON", || true).unwrap();
    assert_eq!(records.data.path(2), "$[0].a");
    assert_eq!(records.data.raw(0), r#"[{"a":1},[false]]"#);
    assert!(parse(b"[,]", b"jsonc", || true).is_err());
}

#[test]
fn comments_and_trailing_commas_preserve_quoted_text() {
    let input = br#"{ "a": ["https://site", "/*,*/",], // x
         "b": 1, /* xyz */ }"#;
    assert!(parse(input, b"json", || true).is_err());
    for ext in [b"jsonc", b"JSON5"] {
        let data = parse(input, ext, || true).unwrap().data;
        assert_eq!(data.value(2), "https://site");
        assert_eq!(data.value(3), "/*,*/");
        assert!(serde_json::from_str::<serde_json::Value>(data.raw(0)).is_ok());
        assert!(parse(b"[1, /*", ext, || true).is_err());
    }
}

#[test]
fn large_flat_input_is_indexed_and_cancellable() {
    let mut input = format!("[{}0]", "1,".repeat(350_000)).into_bytes();
    input.resize(super::super::PRETTY_FILE_LIMIT as usize, b' ');
    let tree = parse(&input, b"json", || true).unwrap();
    assert_eq!(tree.visible.len(), 350_002);
    assert_eq!(tree.data.path(350_001), "$[350000]");
    let calls = std::cell::Cell::new(0);
    assert_eq!(
        parse(&input, b"json", || {
            calls.set(calls.get() + 1);
            calls.get() < 3
        })
        .unwrap_err(),
        Error::Cancelled
    );
    input.push(b' ');
    assert_eq!(parse(&input, b"json", || true).unwrap_err(), Error::TooLarge);
}
