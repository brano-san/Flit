use super::*;

#[test]
fn inspector_rasters_preserve_long_screenshots_and_bound_texture_area() {
    for (width, height) in [(1439, 7435), (1828, 90), (7435, 1439), (2, 1)] {
        assert_eq!(raster_dimensions(width, height, RASTER_PX), (width, height));
        assert!(!raster_may_be_reduced(width, height, RASTER_PX));
    }
    for (width, height) in [(10000, 1000), (4500, 4400), (7400, 5100), (u32::MAX, 1), (u32::MAX, u32::MAX)] {
        let (w, h) = raster_dimensions(width, height, RASTER_PX);
        assert!(w.min(h) >= 1 && w.max(h) <= RASTER_PX && u64::from(w) * u64::from(h) <= RASTER_PIXELS);
        assert!(raster_may_be_reduced(w, h, RASTER_PX));
    }
    assert_eq!(raster_dimensions(8192, 8192, RASTER_PX), (4096, 4096));
    assert_eq!(raster_dimensions(8192, 8192, COPY_PX), (8192, 8192));
    assert_eq!(raster_dimensions(802, 601, 100), (100, 75));
}

fn texts(d: &Doc) -> Vec<String> {
    d.paras.iter().map(|p| d.runs[p.runs.start as usize..p.runs.end as usize].iter().map(|r| d.run_text(r)).collect()).collect()
}

#[test]
fn kinds_follow_the_extension() {
    assert_eq!(kind(b"JPG"), Kind::Image);
    assert_eq!(kind(b"mp3"), Kind::Audio);
    assert_eq!(kind(b"mkv"), Kind::Video);
    assert_eq!(kind(b"log"), Kind::Text);
    assert_eq!(kind(b"md"), Kind::Markdown);
    assert_eq!(kind(b"rtf"), Kind::Rtf);
    assert_eq!(kind(b"rs"), Kind::Code(syntax::by_ext("rs").unwrap()));
    assert_eq!(kind(b"docx"), Kind::Other);
    assert_eq!(kind(b""), Kind::Other);
}

#[test]
fn file_names_refine_the_kind_only_where_the_extension_says_nothing_more() {
    let code = |ext| Kind::Code(syntax::by_ext(ext).unwrap());
    assert_eq!(kind_of(b"Makefile"), code("mk"));
    assert_eq!(kind_of(b"CMakeLists.txt"), code("cmake"));
    assert_eq!(kind_of(b"Dockerfile"), code("dockerfile"));
    assert_eq!(kind_of(b"notes.txt"), Kind::Text);
    assert_eq!(kind_of(b"main.rs"), code("rs"));
    assert_eq!(kind_of(b"photo.jpg"), Kind::Image);
    assert_eq!(kind_of(b"tool"), Kind::Other);
}

#[test]
fn a_shebang_turns_plain_text_into_highlighted_code() {
    let script = build(Kind::Text, b"#!/usr/bin/env bash\nif true; then echo \"x\"; fi\n");
    assert!(!script.wrap, "a script is shown like code, without wrapping");
    assert!(script.runs.iter().any(|r| r.tone == Tone::Keyword && script.run_text(r) == "if"));
    let note = build(Kind::Text, b"if true then\n#!/bin/sh\n");
    assert!(note.runs.iter().all(|r| r.tone == Tone::Plain), "a shebang counts only on the first line");
    let markdown = build(Kind::Markdown, b"#!/bin/sh\n");
    assert!(markdown.runs.iter().all(|r| r.tone != Tone::Keyword), "only plain text is refined");
}

#[test]
fn decodes_boms_and_cut_utf8() {
    assert_eq!(decode(b"\xEF\xBB\xBFhi"), ("hi".into(), "UTF-8 BOM"));
    assert_eq!(decode(&[0xFF, 0xFE, b'h', 0, 0x3F, 0x04]), ("hп".into(), "UTF-16 LE"));
    assert_eq!(decode(&[0xFE, 0xFF, 0, b'h']), ("h".into(), "UTF-16 BE"));
    let s = "привет".as_bytes();
    assert_eq!(decode(&s[..s.len() - 1]), ("приве".into(), "UTF-8"));
    assert_eq!(decode("я\u{E9}\u{E9}".as_bytes()).1, "UTF-8");
    assert_eq!(decode(b"\xD1\x8F\xD1\x8F a\xFFb"), ("яя a\u{FFFD}b".into(), ""));
    let cut = [&vec![b'a'; TEXT_BYTES - 1][..], b"\xD0"].concat();
    assert_eq!(decode(&cut), ("a".repeat(TEXT_BYTES - 1).into(), "UTF-8"), "the read limit can cut the first letter of a text");
}

#[test]
fn binary_sniffing() {
    assert!(!looks_binary(b"plain text\r\n\tindent"));
    assert!(looks_binary(b"MZ\x90\0\x03\0\0\0"));
    assert!(looks_binary(&[1u8; 100]));
    assert!(!looks_binary(&[0xFF, 0xFE, b'a', 0]));
}

#[test]
fn copied_images_get_straight_alpha_back_from_premultiplied_pixels() {
    let premultiplied = [255, 10, 0, 255, 64, 32, 0, 128, 9, 9, 9, 0];
    assert_eq!(straight_rgba(&premultiplied), [255, 10, 0, 255, 128, 64, 0, 128, 0, 0, 0, 0]);
    assert_eq!(straight_rgba(&[200, 0, 0, 100, 1]), [255, 0, 0, 100], "a too bright channel and a torn pixel stay in range");
    assert!(straight_rgba(&[]).is_empty());
}

#[test]
fn text_and_markdown_limit_unicode_at_the_same_boundary() {
    let exact = "я".repeat(TEXT_CHARS);
    let longer = format!("{exact}🚀");
    for doc in [text_doc(&exact, None), markdown_doc(&exact)] {
        assert_eq!(doc.text, exact);
        assert!(!doc.truncated);
    }
    for doc in [text_doc(&longer, None), markdown_doc(&longer)] {
        assert_eq!(doc.text, exact);
        assert!(doc.truncated);
    }
}

#[test]
fn text_docs_are_capped_and_expand_tabs() {
    let d = text_doc("a\tb\r\nsecond", None);
    assert_eq!(texts(&d), ["a   b", "second"]);
    assert!(d.wrap && d.mono && !d.truncated);
    let long = "x".repeat(TEXT_CHARS + 50);
    let d = text_doc(&long, None);
    assert!(d.truncated);
    assert_eq!(d.text.chars().count(), TEXT_CHARS);
}

#[test]
fn code_docs_keep_highlighting_across_lines() {
    let k = syntax::by_ext("rs").unwrap();
    let d = text_doc("/* a\nb */ fn x() {}", Some(k));
    assert!(!d.wrap);
    let second: Vec<(String, Tone)> = d.runs[d.paras[1].runs.start as usize..d.paras[1].runs.end as usize].iter().map(|r| (d.run_text(r).to_owned(), r.tone)).collect();
    assert_eq!(second[0], ("b */".into(), Tone::Comment));
    assert!(second.contains(&("fn".into(), Tone::Keyword)));
}

#[test]
fn rtf_keeps_text_and_drops_tables() {
    let src = [&br"{\rtf1\ansi\ansicpg1252{\fonttbl{\f0 Arial;}}{\colortbl;\red0\green0\blue0;}{\*\generator Riched20;}\pard Hello \b bold\b0\par Caf\'e9 \"[..], b"u1087?\\", b"u1088?\\tab end{\\pict 0102}\\par}"].concat();
    assert_eq!(rtf_text(&src), "Hello bold\nCafé пр\tend\n");
}

#[test]
fn rtf_handles_surrogates_and_binary() {
    let src = br"{\rtf1\uc1\u-10179?\u-8704? x\bin3 abcY}";
    assert_eq!(rtf_text(src), "\u{1F600} xY");
}

#[test]
fn capped_summaries_keep_the_top_counts_and_release_the_tail() {
    let mut folder = FolderSummary::default();
    let mut facets = crate::query_attrs::FacetCounts::default();
    let mut counts = Vec::new();
    for i in (0..4096).rev() {
        let name = format!("file.ext{i:04}");
        for _ in 0..=usize::from(i == 4095) {
            folder.add(name.as_bytes(), false, false, 1, 0);
            facets.add(name.as_bytes(), Default::default(), 0);
        }
        counts.push((name.into_bytes(), 1 + u64::from(i == 4095)));
    }
    let types = folder.finish(true).types;
    let extensions = facets.finish().extensions;
    let folders = crate::query_attrs::finish_folder_counts(counts);
    assert_eq!((types.capacity(), extensions.capacity(), folders.capacity()), (5, 128, 256));
    assert_eq!(types, extensions[..5]);
    assert_eq!(types[0], ("ext4095".into(), 2));
    assert_eq!(extensions[127], ("ext0126".into(), 1));
    assert_eq!(folders[0], (b"file.ext4095".to_vec(), 2));
    assert_eq!(folders[255], (b"file.ext0254".to_vec(), 1));
}

#[test]
fn folder_summary_folds_ascii_only_and_preserves_noisy_names() {
    let mut s = FolderSummary::default();
    for name in ["a.ЯZ".as_bytes(), "b.яZ".as_bytes(), b"x.\xffZ", b"y.\xffz"] {
        s.add(name, false, false, 1, 0);
    }
    assert_eq!(s.finish(true).types, [("�z".into(), 2), ("Яz".into(), 1), ("яz".into(), 1)]);
    let mut long = FolderSummary::default();
    for suffix in [b"\xffZ".as_slice(), b"\xffz"] {
        let mut name = "a.ЯABCDEFGHIJKLMNOPQRSTUVWXY".as_bytes().to_vec();
        name.extend_from_slice(suffix);
        long.add(&name, false, false, 1, 0);
    }
    assert_eq!(long.finish(true).types, [("Яabcdefghijklmnopqrstuvwxy�z".into(), 2)]);
}

#[test]
fn folder_summary_counts_types() {
    let mut s = FolderSummary::default();
    for (n, dir, size) in [("a.TXT", false, 10), ("b.txt", false, 5), ("c.png", false, 1), ("d", true, 0), ("e", false, 2)] {
        s.add(n.as_bytes(), dir, false, size, 7);
    }
    let s = s.finish(true);
    assert_eq!((s.dirs, s.files, s.bytes, s.newest), (1, 4, 18, 7));
    assert_eq!(s.types[0], ("txt".into(), 2));
    assert_eq!(s.types.len(), 3);
}

#[test]
fn a_video_frame_waits_alone_and_a_newer_one_replaces_it() {
    let frames = Frames::default();
    let shared = frames.clone();
    let px = |w: u32| Bitmap { width: w, height: 1, rgba: vec![0; w as usize * 4] };
    assert!(frames.put(3, px(1)), "the first frame asks for a wake-up");
    assert!(!shared.put(3, px(2)), "a second frame before the first is shown asks for none");
    assert_eq!(frames.take().map(|(g, b)| (g, b.width)), Some((3, 2)));
    assert!(frames.take().is_none());
    assert!(frames.put(4, px(5)), "after the screen took a frame the next one wakes it again");
    assert_eq!(frames, shared);
    assert_ne!(frames, Frames::default());
}
#[test]
fn pdf_page_sizes_follow_the_poppler_crop_and_rotation_output() {
    let output = b"Pages:           2\nPage    1 size:  160 x 240 pts\nPage    1 rot:   0\nPage    2 size:  320 x 500 pts\nPage    2 rot:   90\nPage    1 MediaBox:      0.00     0.00   200.00   300.00\n";
    assert_eq!(pdf::sizes(output), Some(vec![Some(pdf::Size { width: 160.0, height: 240.0 }), Some(pdf::Size { width: 500.0, height: 320.0 })]));
    assert_eq!(pdf::sizes(b"Pages: 1\nPage size: 210 x 297 pts\nPage rot: 0\n"), Some(vec![Some(pdf::Size { width: 210.0, height: 297.0 })]));
}

#[test]
fn pdf_rejects_unreasonable_page_metadata() {
    for output in ["Pages: 9999999999\n", "Pages: 1\nPage 0 size: 160 x 240 pts\n"] {
        assert!(pdf::sizes(output.as_bytes()).is_none());
    }
}

#[test]
fn review_pdf_accepts_a_large_document_with_only_the_first_size_available() {
    let pages = pdf::sizes(b"Pages: 5000\nPage 1 size: 160 x 240 pts\nPage 2 size: NaN x 240 pts\nPage 3 size: 320 x 500 pts\nPage 3 rot: 90\n").unwrap();
    assert_eq!(pages.len(), 5000);
    assert_eq!(pages[..4], [Some(pdf::Size { width: 160.0, height: 240.0 }), None, Some(pdf::Size { width: 500.0, height: 320.0 }), None]);
    assert_eq!(pages[4999], None);
}

#[test]
fn elf_program_recognizes_executables_and_pie_but_excludes_shared_objects() {
    let mut elf = [0u8; 160];
    elf[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    elf[16] = 2;
    assert!(elf_program(&elf));
    elf[16] = 3;
    elf[32] = 64;
    elf[54] = 56;
    elf[56] = 1;
    assert!(!elf_program(&elf));
    elf[64] = 3;
    assert!(elf_program(&elf));
    elf[64] = 2;
    elf[72] = 128;
    elf[96] = 32;
    elf[128..136].copy_from_slice(&0x6fff_fffbu64.to_le_bytes());
    assert!(!elf_program(&elf));
    elf[136..144].copy_from_slice(&0x0800_0000u64.to_le_bytes());
    assert!(elf_program(&elf));
    elf[32..40].fill(0xff);
    assert!(!elf_program(&elf));
    assert!(!elf_program(b"plain file"));
}

#[test]
fn inspector_formats_cover_common_sidecars_and_keep_unknown_binary_extensions_unclassified() {
    for ext in ["M3U8", "ass", "lrc", "cue", "ndjson", "ics", "vcf", "sha256", "smi", "properties", "env"] {
        assert!(matches!(kind(ext.as_bytes()), Kind::Code(_) | Kind::Text), "{ext}");
    }
    assert_eq!(kind(b"blobunknown"), Kind::Other);
    assert_eq!(kind(b"epub"), Kind::Other);
}

#[test]
fn inspector_formats_render_delimited_records_and_highlight_without_executing_links() {
    let csv = build_file(Kind::Text, b"CSV", b"name,n\n\"red, \"\"hot\"\"\",2");
    assert_eq!(csv.tables[0].rows.len(), 2);
    assert_eq!(csv.text, "name\tn\nred, \"hot\"\t2");
    for bad in ["a,b\nc", "a,b\n\"oops,b", "one", ""] {
        assert_eq!(build_file(Kind::Text, b"csv", bad.as_bytes()), build(Kind::Text, bad.as_bytes()));
    }
    assert_eq!(build_file(Kind::Text, b"log", b"[ERROR] io").runs[0].tone, Tone::Removed);
    assert_eq!(build_file(Kind::Text, b"m3u8", b"#EXTM3U\nsong").paras[1].block, Block::Item { depth: 0 });
    assert_eq!(build_file(Kind::Text, b"vcf", b"FN:Alice").runs[0].tone, Tone::Keyword);
    assert_eq!(build_file(Kind::Text, b"srt", b"1 --> 2").runs[0].tone, Tone::Keyword);
}

#[test]
fn pdf_metadata_is_optional_and_comes_from_the_same_page_report() {
    let doc = pdf::document(b"Title: Places\nAuthor:  M. Lee \nPages: 12\n").unwrap();
    assert_eq!((doc.title.as_str(), doc.author.as_str(), doc.pages.len()), ("Places", "M. Lee", 12));
    let blank = pdf::document(b"Pages: 1\n").unwrap();
    assert!(blank.title.is_empty() && blank.author.is_empty());
    assert!(pdf::document(b"Title: broken\n").is_none());
}

#[test]
fn an_icon_offers_its_largest_png_picture() {
    let png = |tag: u8| [b"\x89PNG\r\n\x1a\n".as_slice(), &[tag; 4]].concat();
    let images = [(16u8, png(1)), (0, png(2)), (48, b"BMP-ish!".to_vec())];
    let mut ico = vec![0, 0, 1, 0, images.len() as u8, 0];
    let mut at = 6 + 16 * images.len();
    for (side, image) in &images {
        ico.extend([*side, *side, 0, 0, 1, 0, 32, 0]);
        ico.extend((image.len() as u32).to_le_bytes());
        ico.extend((at as u32).to_le_bytes());
        at += image.len();
    }
    for (_, image) in &images {
        ico.extend(image);
    }
    assert_eq!(icon_png(&ico), Some(png(2).as_slice()), "256 px beats 16 px and a bitmap entry is skipped");
    assert_eq!(icon_png(&ico[..40]), None, "entries past the end are ignored");
    assert_eq!(icon_png(b"\x89PNG\r\n\x1a\n"), None);
}

#[test]
fn hex_rows_keep_offsets_padding_tones_and_ascii_columns() {
    let bytes = [0, 0x41, 0x20, 0xff, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 0x42];
    let doc = hex_doc(&bytes, 20);
    assert!(doc.truncated);
    assert_eq!(doc.paras.len(), 2);
    assert_eq!(doc.text, format!("00000000  00 41 20 FF 01 02 03 04  05 06 07 08 09 0A 0B 0C  .A .............00000010  42{}B", " ".repeat(48)));
    assert_eq!(doc.run_text(&doc.runs[0]), "00000000  00 ");
    assert_eq!(doc.runs[0].tone, Tone::Dim);
    assert_eq!(doc.runs[2].tone, Tone::String);
    assert!(hex_doc(&[0; HEX_BYTES + 1], HEX_BYTES as u64 + 1).truncated);
}

#[test]
fn rtf_text_uses_the_declared_code_page() {
    assert_eq!(rtf_text(br"{\rtf1\ansi\ansicpg1251\deff0 \'cf\'f0\'e8\'e2\'e5\'f2, {\b \'ec\'e8\'f0}\par}"), "Привет, мир\n");
    assert_eq!(rtf_text(br"{\rtf1\ansi\ansicpg932 \'83e\'83\'58\'83g\par\u12486?\'83e}"), "テスト\nテテ");
    assert_eq!(rtf_text(br"{\rtf1\ansi\ansicpg1251{\info \'cf}\uc2\u1087\'ef\'ef\'ee}"), "по");
    assert_eq!(rtf_text(br"{\rtf1\ansi\ansicpg99999 \'e9\'93}"), "é“");
}

#[test]
fn invalid_utf8_is_not_labelled_utf8() {
    let label = |bytes: &[u8]| build(Kind::Text, bytes).encoding;
    assert_eq!(label(b"\xcf\xf0\xe8\xe2\xe5\xf2, world"), "windows-1251");
    let text = "привет".as_bytes();
    assert_eq!(label(text), "UTF-8");
    assert_eq!(label(&text[..text.len() - 1]), "UTF-8", "a character cut by the read limit is still UTF-8");
}

fn encoded(text: &str, encoding: &'static Encoding) -> Vec<u8> {
    let (bytes, _, lossy) = encoding.encode(text);
    assert!(!lossy, "{text}");
    bytes.into_owned()
}

#[test]
fn legacy_text_is_read_in_its_own_encoding_and_named() {
    let russian = "Привет, мир!\r\nЭто обычный текст субтитров: ничего сложного.\r\n";
    let curly = "It\u{2019}s a \u{201C}quoted\u{201D} line \u{2014} and I don\u{2019}t mind.\r\nWe\u{2019}ll see.\r\n";
    let cases = [
        (russian, encoding_rs::WINDOWS_1251, "windows-1251"),
        (russian, encoding_rs::IBM866, "IBM866"),
        (curly, encoding_rs::WINDOWS_1252, "windows-1252"),
        ("Il est allé à Paris, puis à la plage où il fait très beau.\n", encoding_rs::WINDOWS_1252, "windows-1252"),
        ("これは日本語のテキストです。\nもう一行あります。\n", encoding_rs::SHIFT_JIS, "Shift_JIS"),
    ];
    for (text, encoding, name) in cases {
        let bytes = encoded(text, encoding);
        for ext in [&b"txt"[..], b"srt", b"nfo"] {
            let doc = build_file(Kind::Text, ext, &bytes);
            assert_eq!(texts(&doc).join("\n").trim_end(), text.replace('\r', "").trim_end(), "{name}");
            assert_eq!(doc.encoding, name);
        }
    }
    let long = encoded(&format!("a{}", "これは日本語のテキストです。".repeat(TEXT_BYTES / 28 + 1)), encoding_rs::SHIFT_JIS);
    let (cut, rest) = long.split_at(TEXT_BYTES);
    assert!(encoding_rs::SHIFT_JIS.decode_without_bom_handling(cut).1 && !rest.is_empty(), "the limit falls inside a character");
    assert_eq!(build(Kind::Text, cut).encoding, "Shift_JIS", "a character cut by the read limit does not change the guess");
    let csv = build_file(Kind::Text, b"csv", &encoded("имя;город\nАнна;Москва\n", encoding_rs::WINDOWS_1251));
    assert_eq!((csv.text.as_str(), csv.tables.len(), csv.encoding), ("имя\tгород\nАнна\tМосква", 1, "windows-1251"));
}

#[test]
fn the_last_word_of_a_legacy_file_counts_without_a_newline() {
    for (text, encoding, name) in [
        ("Привет", encoding_rs::WINDOWS_1251, "windows-1251"),
        ("Меню", encoding_rs::WINDOWS_1251, "windows-1251"),
        ("Всё", encoding_rs::WINDOWS_1251, "windows-1251"),
        ("ВСЁ", encoding_rs::WINDOWS_1251, "windows-1251"),
        ("Привет", encoding_rs::IBM866, "IBM866"),
        ("Meet me at the caf\u{E9}", encoding_rs::WINDOWS_1252, "windows-1252"),
    ] {
        let doc = build(Kind::Text, &encoded(text, encoding));
        assert_eq!((doc.encoding, doc.text.as_str()), (name, text));
    }
}

#[test]
fn a_damaged_byte_does_not_turn_utf8_into_a_legacy_encoding() {
    let mut log = "Привет, это журнал в UTF-8\nвторая строка\n".as_bytes().to_vec();
    log.push(0xFF);
    log.extend("ещё строка\n".as_bytes());
    let doc = build(Kind::Text, &log);
    assert_eq!(doc.encoding, "");
    assert_eq!(doc.text.matches('\u{FFFD}').count(), 1);
    assert!(doc.text.starts_with("Привет, это журнал") && doc.text.ends_with("\u{FFFD}ещё строка"), "{}", doc.text);
}

#[test]
fn a_long_csv_stays_a_table_that_ends_at_a_whole_row() {
    let row = |i: usize| (0..10).map(|c| format!("cell{i:03}{c}")).collect::<Vec<_>>();
    let csv: String = (0..150).map(|i| row(i).join(",") + "\r\n").collect();
    for cut in 0..90 {
        let source = csv.replacen("cell0000", &format!("cell0000{}", "x".repeat(cut)), 1);
        let doc = build_file(Kind::Text, b"csv", source.as_bytes());
        assert_eq!(doc.tables.len(), 1, "{cut}");
        assert!(doc.truncated && !doc.text.contains('\r'));
        let rows = &doc.tables[0].rows;
        assert!(rows.len() > 100 && rows.iter().all(|r| r.len() == 10));
        assert_eq!(doc.text.lines().last().unwrap(), row(rows.len() - 1).join("\t"));
    }
    let single = build_file(Kind::Text, b"csv", "a,".repeat(TEXT_CHARS).as_bytes());
    assert!(single.tables.is_empty() && single.truncated);
}

#[test]
fn mostly_ascii_legacy_files_are_guessed_from_their_few_letters() {
    for (text, encoding, name) in [
        ("PERFORMER \"Кино\"\nTITLE \"Группа крови\"\nFILE \"album.flac\" WAVE\n", encoding_rs::WINDOWS_1251, "windows-1251"),
        ("; настройки\n[main]\nlanguage=ru\npath=C:\\Games\n", encoding_rs::WINDOWS_1251, "windows-1251"),
        ("Grüße aus München, schöne Straße.\n", encoding_rs::WINDOWS_1252, "windows-1252"),
        ("The caf\u{E9} is open.\n", encoding_rs::WINDOWS_1252, "windows-1252"),
        ("Zażółć gęślą jaźń, proszę.\n", encoding_rs::WINDOWS_1250, "windows-1250"),
    ] {
        let doc = build(Kind::Text, &encoded(text, encoding));
        assert_eq!((doc.encoding, texts(&doc).join("\n")), (name, text.to_owned()));
    }
}
