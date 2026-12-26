use super::*;
use std::cell::Cell;

fn read(html: &str) -> Doc {
    build(html.as_bytes(), false, || true).unwrap()
}

fn paragraphs(doc: &Doc) -> Vec<(Block, String)> {
    doc.paras.iter().enumerate().map(|(i, p)| (p.block, doc.para_text(i).collect())).collect()
}

#[test]
fn borrowed_tags_and_owned_case_folding_share_the_same_stack() {
    let markup = "<article><P>one <Strong data-a=1 data-b=2>two</strong> three</p><p><a id=x HREF='page'>next</A></P></ARTICLE>";
    let doc = read(markup);
    assert_eq!(paragraphs(&doc), [(Block::Body, "one two three".into()), (Block::Body, "next".into())]);
    assert!(doc.runs.iter().any(|r| r.bold && doc.run_text(r) == "two"));
    assert_eq!(doc.links[0].1, "page");
    assert!(matches!(decoded(markup.as_bytes()).0, Cow::Borrowed(_)));
    assert_eq!(decoded(b"\xef\xbb\xbfhello").0, "hello");
}

#[test]
fn malformed_markup_entities_and_cdata() {
    let doc = read("<!DOCTYPE html><!-- ignore --><H1>First<P>Second <b>bold<p>3 < 4 &amp; 5 &#x1F680;&#169;<br>more<hr><![CDATA[<literal>&copy;]]>");
    assert_eq!(paragraphs(&doc), [(Block::Heading(1), "First".into()), (Block::Body, "Second bold".into()), (Block::Body, "3 < 4 & 5 🚀©\nmore".into()), (Block::Rule, String::new()), (Block::Body, "<literal>&copy;".into()),]);
    assert!(doc.runs.iter().any(|r| r.bold && doc.run_text(r) == "bold"));
    assert!(!doc.runs.last().unwrap().bold);
    assert!(doc.wrap && !doc.mono);
    assert_eq!(read("&nbsp;&lt;&gt;&quot;&apos;&copy;&mdash;&ndash;&hellip;&laquo;&raquo;&unknown;&#0;").text, "\u{a0}<>\"'©—–…«»&unknown;�");
}

#[test]
fn distinct_open_tags_need_no_index_until_a_deep_close() {
    let mut reader = Reader::default();
    let input = (0..8000).map(|i| format!("<x{i}>")).collect::<String>();
    for token in Tokens(&input) {
        if let Token::Open(tag) = token {
            reader.open(tag);
        }
    }
    assert_eq!(reader.stack.len(), 8000);
    assert!(reader.deep_tags.is_empty());
    reader.end("x7998");
    assert_eq!(reader.stack.len(), 7998);
    reader.end("x70");
    assert_eq!(reader.stack.len(), 70);
    reader.end("x1");
    assert_eq!(reader.stack.len(), 1);
    assert!(reader.deep_tags.is_empty());
}

#[test]
fn deeply_nested_tags_close_at_the_nearest_match_or_list_boundary() {
    let markup = "<b>one<b>two</b>three</b>four</unmatched><ol><li>a<ul><li>b<li>c</ul><li>d</ol><b>five</b>";
    let expected = read(markup);
    for depth in [LINEAR_DEPTH - 2, LINEAR_DEPTH, LINEAR_DEPTH + 100] {
        let wrapped = format!("{}{}{}", "<i>".repeat(depth), markup, "</i>".repeat(depth));
        let doc = read(&wrapped);
        assert_eq!(paragraphs(&doc), paragraphs(&expected));
        let bold = |d: &Doc| d.runs.iter().filter(|r| r.bold).map(|r| d.run_text(r)).collect::<String>();
        assert_eq!(bold(&doc), bold(&expected));
    }
}

#[test]
fn metadata_hidden_subtrees_and_inert_links() {
    let html = concat!(
        "<HTML lang=fr><head><p>ignored</p><TITLE>A &amp; B</title><script>if (a < b) '<form>'</SCRIPT><style>body{}</style></head>",
        "<body><noscript>no</noscript><template>never</template><iframe src=missing>local</iframe><svg><title>other</title></svg><object>object</object>",
        "<div HIDDEN=false>hidden<div>also</div>ignored</div><input hidden><form><a href='/page?x=1&amp;y=2'>Test <b>β</b></a> ",
        "<img src=missing alt='A &amp; B'></form><table><tr><td>cell</table><script src=missing></script>"
    );
    let doc = read(html);
    assert_eq!(doc.html.as_deref().unwrap(), &Summary { title: "A & B".into(), lang: "fr".into(), links: 1, images: 1, scripts: 2, tables: 1, forms: 1 });
    let image = crate::tr!(S::PreviewHtmlImage, alt = "A & B");
    assert_eq!(doc.text, format!("Test β {image}cell"));
    assert_eq!(doc.links, [(0..7, "/page?x=1&y=2".into())]);
    assert!(doc.runs.iter().any(|r| r.tone == Tone::Link && r.bold));
    let source = build(html.as_bytes(), true, || true).unwrap();
    assert_eq!(source.html, doc.html);
    assert_eq!(source.text, html);
    assert!(source.links.is_empty() && source.mono && source.runs.iter().any(|r| r.tone != Tone::Plain));
}

#[test]
fn malformed_lists_keep_parent_counters_and_quote() {
    let d = read("<blockquote><ol start=5><li>one<ul><li>two<li>three<ol><li>another</ol></ul><li>four<li value=42>five</ol>quote</blockquote>after");
    assert_eq!(
        paragraphs(&d),
        [
            (Block::Item { depth: 0 }, "5. one".into()),
            (Block::Item { depth: 1 }, "• two".into()),
            (Block::Item { depth: 1 }, "• three".into()),
            (Block::Item { depth: 2 }, "1. another".into()),
            (Block::Item { depth: 0 }, "6. four".into()),
            (Block::Item { depth: 0 }, "42. five".into()),
            (Block::Quote, "quote".into()),
            (Block::Body, "after".into()),
        ]
    );
    assert!(d.paras[..7].iter().all(|p| p.quote_depth == 1));
}

#[test]
fn definitions_details_pre_and_inline_code() {
    let d = read("<dl><dt>term<dd>description</dl><details><summary>more</summary><del>gone</del> <code>x</code></details><pre>a\tb\n  c</pre>");
    assert_eq!(paragraphs(&d), [(Block::Body, "term".into()), (Block::Item { depth: 1 }, "description".into()), (Block::Body, "more".into()), (Block::Body, "gone x".into()), (Block::Code, "a   b\n  c".into())]);
    assert!(d.runs[0].bold);
    assert!(d.runs.iter().any(|r| r.strike && d.run_text(r) == "gone"));
    assert!(d.runs.iter().any(|r| r.mono && d.run_text(r) == "x"));
    assert!(d.runs.last().unwrap().mono);
}

#[test]
fn tables_tolerate_omitted_cell_and_row_end_tags() {
    let doc = read("<table><thead><tr><th colspan=2>Combined<th>Last<tbody><tr><td>a<td>b<td>c<tr><td>d</table>next");
    assert_eq!(doc.paras[0].block, Block::Table(0));
    assert_eq!(doc.text, "Combined\tLast\na\tb\tc\ndnext");
    let table = &doc.tables[0];
    assert_eq!(table.align.len(), 3);
    assert_eq!(table.rows[0], [0..1, 1..1, 1..2]);
    assert_eq!(table.rows[1], [2..3, 3..4, 4..5]);
    assert_eq!(table.rows[2].len(), 1);
    assert_eq!(table.rows[2][0], 5..6);
    assert!(doc.runs[0].bold && doc.runs[1].bold && !doc.runs[2].bold);
    assert_eq!(doc.para_text(1).collect::<String>(), "next");
}

#[test]
fn charset_precedence_and_source_decoding() {
    for meta in ["<META charset=windows-1251>", "<meta http-equiv=Content-Type content='text/html; CHARSET = cp1251'>"] {
        let bytes = [meta.as_bytes(), b"<P>\xcf\xf0\xe8\xe2\xe5\xf2"].concat();
        let doc = build(&bytes, false, || true).unwrap();
        assert_eq!(doc.text, "Привет");
        assert_eq!(doc.encoding, "windows-1251");
        assert!(build(&bytes, true, || true).unwrap().text.ends_with("Привет"));
    }
    let html = "<meta charset=cp1251><p>日本語";
    let bytes: Vec<_> = "\u{feff}".encode_utf16().chain(html.encode_utf16()).flat_map(u16::to_le_bytes).collect();
    let doc = build(&bytes, false, || true).unwrap();
    assert_eq!(doc.text, "日本語");
    assert_eq!(doc.encoding, "UTF-16 LE");
    assert_eq!(read(&format!("\u{feff}{html}")).text, "日本語");
    assert_eq!(read("<!-- <meta charset=cp1251> -->é").text, "é");
}

#[test]
fn cancellation_and_limits() {
    let checks = Cell::new(0);
    assert!(build(b"<p>one<p>two<p>three", false, || {
        checks.set(checks.get() + 1);
        checks.get() < 4
    })
    .is_none());
    let doc = read(&format!("<script>{}</script><p>{}", "a".repeat(TEXT_CHARS), "β".repeat(TEXT_CHARS + 5)));
    assert_eq!(doc.text, "β".repeat(TEXT_CHARS));
    assert!(doc.truncated);
    let doc = read(&format!("{}after", " ".repeat(TEXT_BYTES)));
    assert!(doc.truncated && doc.text.is_empty());
    let summary = read(&format!("<html lang={}><title>{}</title>", "r".repeat(200), "β".repeat(2000))).html.unwrap();
    assert_eq!(summary.lang.len(), 64);
    assert_eq!(summary.title.chars().count(), 512);
    assert!(summary.title.ends_with('…'));
}

#[test]
fn blocks_inside_a_table_cell_stay_on_their_own_lines() {
    let cells = |cell: &str| {
        let doc = read(&format!("<table><tr><td>{cell}</td><td>next</td></tr></table>"));
        let text = |runs: &std::ops::Range<u32>| runs.clone().map(|r| doc.run_text(&doc.runs[r as usize])).collect::<String>();
        let row = &doc.tables[0].rows[0];
        assert_eq!(text(&row[1]), "next", "{cell}");
        (text(&row[0]), doc.links.first().map(|(at, _)| doc.text[at.start as usize..at.end as usize].to_owned()))
    };
    for (cell, expected) in [
        ("<p>Hello</p><p>World</p>", "Hello\nWorld"),
        ("<div>Order 1</div>\n<div>Total 100</div>", "Order 1\nTotal 100"),
        ("lead<ul><li>a</li><li>b</li></ul>tail", "lead\n• a\n• b\ntail"),
        ("<div>a<br></div><div>b</div>", "a\nb"),
        ("<p></p> <div><p>one</p></div> ", "one"),
        ("<p>text</p><pre>code</pre>", "text\ncode"),
        ("<h2>title</h2>and <b>bold</b> text", "title\nand bold text"),
    ] {
        assert_eq!(cells(cell).0, expected, "{cell}");
    }
    assert_eq!(cells("<p>first</p><p><a href=x>link</a></p>"), ("first\nlink".into(), Some("link".into())));
}

#[test]
fn a_utf16_meta_label_in_readable_markup_means_utf8() {
    for meta in ["<meta http-equiv=Content-Type content='text/html; charset=UTF-16'>", "<meta charset=unicode>", "<meta charset=utf-16be>"] {
        let html = format!("{meta}<p>Привет");
        let doc = read(&html);
        assert_eq!((doc.text.as_str(), doc.encoding), ("Привет", "UTF-8"), "{meta}");
        assert_eq!(build(html.as_bytes(), true, || true).unwrap().text, html);
    }
}

#[test]
fn a_page_without_a_charset_is_read_in_its_own_encoding() {
    let bytes = encoding_rs::WINDOWS_1251.encode("<p>Привет, это страница без указания кодировки.").0;
    let doc = build(&bytes, false, || true).unwrap();
    assert_eq!((doc.text.as_str(), doc.encoding), ("Привет, это страница без указания кодировки.", "windows-1251"));
}
