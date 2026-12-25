use super::*;

const DAY_TICKS: i64 = DAY * TICKS_PER_SEC;

fn noon_utc(y: i64, m: u32, d: u32) -> i64 {
    (days_from_civil(y, m, d) * DAY + DAY / 2 + UNIX_EPOCH_SECS) * TICKS_PER_SEC
}

fn clock() -> Clock {
    Clock { now: noon_utc(2024, 3, 5), utc_offset_min: 0 }
}

fn one(text: &str) -> Term {
    let q = parse(text, clock()).unwrap();
    assert_eq!(q.terms.len(), 1, "{text}");
    q.terms.into_iter().next().unwrap()
}

#[test]
fn w3_search_or_and_groups_respect_precedence_and_negation() {
    let q = parse("file: <alpha|beta> !draft", clock()).unwrap();
    for (name, dir, matched) in [("alpha.txt", false, true), ("beta.txt", false, true), ("beta-draft.txt", false, false), ("alpha", true, false), ("gamma.txt", false, false)] {
        let e = Plain { name: name.as_bytes(), lower_name: name.as_bytes(), path: b"", lower_path: b"", size: 1, modified: 1, dir };
        assert_eq!(q.matches(&e, &|_| false), matched, "{name}");
    }
}

#[test]
fn w3_review_search_uses_unpaired_operators_as_name_text() {
    for (text, matched, rejected) in [
        ("foo >", "foo >", "foo"),
        ("foo|", "foo|", "foo"),
        ("|foo", "|foo", "foo"),
        ("left||right", "left||right", "left"),
        ("<foo", "<foo", "foo"),
        ("x<>y", "x<>y", "xy"),
        ("OR foo", "or foo", "foo"),
        ("foo OR", "foo or", "foo"),
        ("AND foo", "and foo", "foo"),
        ("foo AND", "foo and", "foo"),
    ] {
        let q = parse(text, clock()).unwrap();
        let matches = |name: &str| q.matches(&Plain { name: name.as_bytes(), lower_name: name.as_bytes(), path: b"", lower_path: b"", size: 0, modified: 0, dir: false }, &|_| false);
        assert!(matches(matched) && !matches(rejected), "{text}");
    }
    assert_eq!(parse_with_position("é regex:(", clock()).unwrap_err().position, 3);
}

#[test]
fn tokens_quotes_and_modifiers() {
    let q = parse("Foo \"bar baz\" !qux path:src \"ext:rs\" path:\"Program Files\" C:\\Win", clock()).unwrap();
    let shapes: Vec<String> = q
        .terms
        .iter()
        .map(|t| match &t.filter {
            Filter::Match(scope, Pattern::Text(s)) => format!("{}{scope:?}:{}", if t.negate { "!" } else { "" }, String::from_utf8_lossy(s)),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(shapes, ["Name:foo", "Name:bar baz", "!Name:qux", "Path:src", "Name:ext:rs", "Path:program files", "Path:c:\\win"]);
    assert!(parse("   ", clock()).unwrap().terms.is_empty());
    assert!(parse("a\u{0}b", clock()).unwrap().terms.len() == 1);
}

#[test]
fn ext_size_and_regex_filters() {
    assert!(matches!(one("ext:rs;.TXT;").filter, Filter::Ext(e) if e == [b"rs".to_vec(), b"txt".to_vec(), Vec::new()]));
    assert!(matches!(one("size:>1mb").filter, Filter::Size(lo, u64::MAX) if lo == (1 << 20) + 1));
    assert!(matches!(one("size:>=1.5k").filter, Filter::Size(1536, u64::MAX)));
    assert!(matches!(one("size:<10").filter, Filter::Size(0, 10)));
    assert!(matches!(one("size:<=10").filter, Filter::Size(0, 11)));
    assert!(matches!(one("size:1kb..2kb").filter, Filter::Size(1024, 2049)));
    assert!(matches!(one("size:100").filter, Filter::Size(100, 101)));
    assert!(matches!(one("size:2gb..").filter, Filter::Size(lo, u64::MAX) if lo == 2 << 30));
    assert!(parse("size:lots", clock()).is_err());
    assert!(parse("size:1xb", clock()).is_err());
    let Filter::Match(Scope::Name, Pattern::Regex(re)) = one("regex:^IMG_\\d+$").filter else { panic!() };
    assert!(re.is_match(b"img_123") && !re.is_match(b"img_12a"));
    let Filter::Match(Scope::Path, Pattern::Regex(_)) = one("path:regex:src").filter else { panic!() };
    assert!(parse("regex:(", clock()).is_err());
}

#[test]
fn dates_are_local_day_intervals() {
    let day = |y, m, d| (days_from_civil(y, m, d) * DAY + UNIX_EPOCH_SECS) * TICKS_PER_SEC;
    assert!(matches!(one("dm:today").filter, Filter::Modified(lo, hi) if lo == day(2024, 3, 5) && hi == day(2024, 3, 6)));
    assert!(matches!(one("dm:yesterday").filter, Filter::Modified(lo, hi) if lo == day(2024, 3, 4) && hi == day(2024, 3, 5)));
    assert!(matches!(one("dm:2024-02").filter, Filter::Modified(lo, hi) if lo == day(2024, 2, 1) && hi == day(2024, 3, 1)));
    assert!(matches!(one("dm:2023").filter, Filter::Modified(lo, hi) if lo == day(2023, 1, 1) && hi == day(2024, 1, 1)));
    assert!(matches!(one("dm:2023-12").filter, Filter::Modified(_, hi) if hi == day(2024, 1, 1)));
    assert!(matches!(one("dm:>2024/01/31").filter, Filter::Modified(lo, i64::MAX) if lo == day(2024, 2, 1)));
    assert!(matches!(one("dm:2024-01-01..2024-01-31").filter, Filter::Modified(lo, hi) if lo == day(2024, 1, 1) && hi == day(2024, 2, 1)));
    let east = Clock { utc_offset_min: 180, ..clock() };
    let Filter::Modified(lo, _) = parse("dm:today", east).unwrap().terms[0].filter else { panic!() };
    assert_eq!(lo, day(2024, 3, 5) - 3 * 3600 * TICKS_PER_SEC);
    let late = Clock { now: noon_utc(2024, 3, 5) + DAY_TICKS / 2 - TICKS_PER_SEC, utc_offset_min: 60 };
    let Filter::Modified(lo, _) = parse("dm:today", late).unwrap().terms[0].filter else { panic!() };
    assert_eq!(lo, day(2024, 3, 6) - 3600 * TICKS_PER_SEC, "local day already rolled over");
    for bad in ["dm:2024-13", "dm:soon", "dm:24-01-01", "dm:2024-02-40"] {
        assert!(parse(bad, clock()).is_err(), "{bad}");
    }
}

#[test]
fn glob_matches_whole_names() {
    let g = |p: &str, s: &str| glob(p.as_bytes(), s.as_bytes());
    assert!(g("*.txt", "notes.txt") && !g("*.txt", "notes.txt.bak"));
    assert!(g("a?c", "abc") && g("a?c", "aжc") && !g("a?c", "ac"));
    assert!(g("*", "") && g("*", "anything") && !g("", "x") && g("", ""));
    assert!(g("*re*rt*", "my report final") && !g("*re*rt", "report final"));
    assert!(g("f*1*.txt", "file100.txt") && g("**a", "bba"));
    assert!(g("img_*", "img_0001.jpg") && !g("img_*", "x_img_0001") && g("img_*", "img_") && !g("*.jpg", "jpg"));
    let Filter::Match(Scope::Name, Pattern::Glob(_)) = one("*.TXT").filter else { panic!() };
    let Filter::Match(_, Pattern::Text(_)) = one("\"*.txt\"").filter else { panic!() };
}

#[test]
fn tag_terms_with_and_and_not() {
    let q = parse("tag:Work AND NOT tag:\"Long name\" !tag:done report NOT NOT x \"AND\"", clock()).unwrap();
    let shapes: Vec<(bool, String)> = q
        .terms
        .iter()
        .map(|t| match &t.filter {
            Filter::Tag(n) => (t.negate, format!("tag={n}")),
            Filter::Match(_, Pattern::Text(s)) => (t.negate, String::from_utf8_lossy(s).into_owned()),
            other => (t.negate, format!("{other:?}")),
        })
        .collect();
    let want = [(false, "tag=Work"), (true, "tag=Long name"), (true, "tag=done"), (false, "report"), (false, "x"), (false, "and")];
    assert_eq!(shapes, want.map(|(n, s)| (n, s.to_owned())));
    assert!(q.has_tags() && !parse("tags", clock()).unwrap().has_tags());
    assert!(matches!(one("TAG:").filter, Filter::Tag(n) if n.is_empty()));
    let Filter::Match(_, Pattern::Text(t)) = one("\"tag:x\"").filter else { panic!() };
    assert_eq!(t, b"tag:x");
}

#[test]
fn plain_records_match_like_the_index() {
    let q = parse("rep*.pdf !draft ext:pdf size:<1mb path:docs tag:Work !tag:Old", clock()).unwrap();
    let e = |name: &'static str, path: &'static str, size: u64| Plain { name: name.as_bytes(), lower_name: name.as_bytes(), path: path.as_bytes(), lower_path: path.as_bytes(), size, modified: 0, dir: false };
    let work = |t: &str| t == "Work";
    assert!(q.matches(&e("report.pdf", r"c:\docs\report.pdf", 10), &work));
    assert!(!q.matches(&e("report-draft.pdf", r"c:\docs\report-draft.pdf", 10), &work));
    assert!(!q.matches(&e("report.pdf", r"c:\docs\report.pdf", 2 << 20), &work));
    assert!(!q.matches(&e("report.pdf", r"c:\other\report.pdf", 10), &work));
    assert!(!q.matches(&e("report.pdf", r"c:\docs\report.pdf", 10), &|t: &str| t == "Old" || t == "Work"));
    let dir = Plain { dir: true, ..e("x.pdf", r"c:\x.pdf", 0) };
    assert!(!parse("ext:pdf", clock()).unwrap().matches(&dir, &work));
    assert!(parse("regex:^X\\.", clock()).unwrap().matches(&e("x.pdf", "x.pdf", 0), &work));
}

#[test]
fn driver_is_the_longest_positive_name_literal() {
    let q = parse("ab !longer_negated path:longest_in_path f*abcd?x ext:rs", clock()).unwrap();
    assert_eq!(q.driver().map(|(k, l)| (k, l.to_vec())), Some((3, b"abcd".to_vec())));
    assert!(parse("ext:rs size:>1", clock()).unwrap().driver().is_none());
    assert!(parse("path:x", clock()).unwrap().needs_path());
}

#[test]
fn dollar_and_foreign_properties_go_to_windows_search() {
    for own_metadata in [false, true] {
        assert_eq!(shell_query("$ kind:music  ", true, own_metadata), Some("kind:music".into()));
        assert_eq!(shell_query("$ rating:5", true, own_metadata), Some("rating:5".into()));
        for foreign in ["report author:Ann", "System.Size:>1MB", "!kind:music", "rating:5 author:Ann"] {
            assert_eq!(shell_query(foreign, true, own_metadata), Some(foreign.into()));
        }
        for own in ["portable-tag:travel rating:>=4", "comment:trip !Portable-Tag:work", "<portable-tag:a | rating:5>"] {
            assert_eq!(shell_query(own, true, own_metadata), None, "{own}");
        }
    }
    for metadata in ["rating:5", "Comment:trip ext:jpg"] {
        assert_eq!(shell_query(metadata, true, false), Some(metadata.into()));
        assert_eq!(shell_query(metadata, true, true), None, "{metadata}");
    }
    for own in ["ext:txt size:>1mb", "path:docs dm:today", "tag:red", r"C:\Users", "c:foo", "\"kind:music\"", "kind:", "plain words", "!kind:folder", "kind:image modified:today", "created:2024 hidden:false"] {
        assert_eq!(shell_query(own, true, false), None, "{own}");
    }
}

#[test]
fn hostile_queries_are_refused_before_they_cost_much() {
    let many = (0..=MAX_TERMS).map(|k| format!("t{k}")).collect::<Vec<_>>().join(" ");
    assert!(parse(&many, clock()).is_err());
    let ok = (0..MAX_TERMS).map(|k| format!("t{k}")).collect::<Vec<_>>().join(" ");
    assert_eq!(parse(&ok, clock()).unwrap().terms.len(), MAX_TERMS);
    let regexes = (0..=MAX_REGEXES).map(|k| format!("regex:a{k}")).collect::<Vec<_>>().join(" ");
    assert!(parse(&regexes, clock()).is_err());
    assert!(parse_with_conditions("regex:a", &vec!["regex:b".into(); MAX_REGEXES], clock()).is_err());
    assert!(parse_with_conditions("regex:a", &vec!["regex:b".into(); MAX_REGEXES - 1], clock()).is_ok());
    let started = std::time::Instant::now();
    let flood = vec!["regex:(a|b){1,200}"; 5000].join(" ");
    assert!(parse(&flood, clock()).is_err());
    assert!(started.elapsed() < std::time::Duration::from_secs(2), "{:?}", started.elapsed());
    assert!(parse(&format!("ext:{}", vec!["a"; MAX_EXTS + 1].join(";")), clock()).is_err());
    assert!(parse(&format!("ext:{}", vec!["a"; MAX_EXTS].join(";")), clock()).is_ok());
    assert!(parse(&"*a".repeat(MAX_PATTERN), clock()).is_err());
    assert!(parse(&"a".repeat(MAX_PATTERN), clock()).is_ok());
}

#[test]
fn unix_treats_foreign_properties_as_name_text_and_sends_dollar_queries_to_content_search() {
    for text in ["TODO:fix", "report author:Ann", "ext:txt", "System.Size:>1MB", "price$", "a $b"] {
        assert_eq!(shell_query(text, false, false), None, "{text}");
    }
    assert_eq!(shell_query("  $ annual report ", false, false), Some("annual report".into()));
    assert_eq!(shell_query("$\"exact phrase\"", false, false), Some("\"exact phrase\"".into()));
    assert_eq!(shell_query("$", false, false), Some(String::new()));
    assert_eq!(shell_query("TODO:fix", true, false), Some("TODO:fix".into()));
    assert_eq!(shell_query("ext:rs", true, false), None);
    let q = parse("TODO:fix ext:rs", clock()).unwrap();
    assert_eq!(q.terms.len(), 2);
    assert!(matches!(&q.terms[0].filter, Filter::Match(Scope::Name, Pattern::Text(t)) if t == b"todo:fix"));
    assert!(matches!(&q.terms[1].filter, Filter::Ext(_)));
}

#[test]
fn portable_metadata_terms_match_rating_comment_and_tag() {
    let query = parse(r#"rating:>=4 comment:"summer day" portable-tag:travel"#, Clock::system(0)).unwrap();
    assert!(query.has_metadata());
    let file = Plain { name: b"photo.jpg", lower_name: b"photo.jpg", path: b"", lower_path: b"", size: 10, modified: 0, dir: false };
    let meta = flit_core::portable_meta::Metadata { rating: 9, comment: "A Summer day".into(), tags: vec!["Travel".into()] };
    assert!(query.matches_with(&file, Facts::default(), &|_| false, &|filter| filter.matches_metadata(&meta)));
    assert!(!query.matches(&file, &|_| false));
    assert!(parse("rating:6", Clock::system(0)).is_err());
}

#[test]
fn portable_metadata_inside_an_or_group_reads_the_metadata() {
    let query = parse("<rating:5|portable-tag:travel> ext:jpg", Clock::system(0)).unwrap();
    assert!(query.has_metadata());
    let file = Plain { name: b"photo.jpg", lower_name: b"photo.jpg", path: b"", lower_path: b"", size: 10, modified: 0, dir: false };
    let meta = flit_core::portable_meta::Metadata { rating: 2, comment: String::new(), tags: vec!["Travel".into()] };
    assert!(query.matches_with(&file, Facts::default(), &|_| false, &|filter| filter.matches_metadata(&meta)));
    assert!(!query.matches(&file, &|_| false));
}

#[test]
fn the_words_of_the_folder_filter_mean_the_same_in_search() {
    let shape = |text: &str| parse(text, clock()).unwrap().terms.iter().map(|t| format!("{} {:?}", t.negate, t.filter)).collect::<Vec<_>>();
    for (filter, search) in
        [("modified:today", "dm:today"), ("created:2024", "dc:2024"), ("accessed:<2024", "da:<2024"), ("hidden:true", "attrib:hidden"), ("hidden:false", "!attrib:hidden"), ("!hidden:false", "attrib:hidden"), ("kind:folder", "folder:"), ("kind:FILE", "file:")]
    {
        assert_eq!(shape(filter), shape(search), "{filter}");
    }
    for (long, short) in [("modified:", "dm:"), ("created:", "dc:"), ("accessed:", "da:")] {
        let range = |key: &str| format!("{key}<2024 {key}>2020");
        assert_eq!(shape(&range(long)), shape(&range(short)), "{long}");
        assert_eq!(shape(&range(long)).len(), 2);
        let group = |key: &str| format!("<{key}>2024|kind:image>");
        assert_eq!(shape(&group(long)), shape(&group(short)), "{long}");
    }
    assert!(matches!(&one("<rating:>=4|ext:jpg>").filter, Filter::Any(_)));
    assert_eq!(shape("file:<alpha|beta>").len(), 2);
    let picture = parse("kind:image", clock()).unwrap();
    for (name, dir, matched) in [("Photo.JPG", false, true), ("notes.txt", false, false), ("album.jpg", true, false)] {
        let lower = name.to_lowercase();
        let e = Plain { name: name.as_bytes(), lower_name: lower.as_bytes(), path: b"", lower_path: b"", size: 1, modified: 1, dir };
        assert_eq!(picture.matches(&e, &|_| false), matched, "{name}");
    }
    for wrong in ["kind:nothing", "hidden:maybe", "modified:someday"] {
        assert!(parse(wrong, clock()).is_err(), "{wrong}");
    }
}

#[test]
fn folders_in_a_path_term_match_the_way_the_platform_writes_them() {
    let sep = if cfg!(windows) { "\\" } else { "/" };
    let root = if cfg!(windows) { "c:" } else { "" };
    let path = |parts: &[&str]| [&[root], parts].concat().join(sep);
    let matches = |text: &str, path: &str| {
        let name = path.rsplit(sep).next().unwrap();
        parse(text, clock()).unwrap().matches(&Plain { name: name.as_bytes(), lower_name: name.as_bytes(), path: path.as_bytes(), lower_path: path.as_bytes(), size: 1, modified: 1, dir: false }, &|_| false)
    };
    let (file, other) = (path(&["x", "docs", "src", "main.rs"]), path(&["x", "mydocs", "lib", "main.rs"]));
    for text in ["docs/src", "path:docs/src", "\"docs/src\"", "path:docs/src/*.rs", "docs/*/main.rs", "path:docs*", "path:*/src/*"] {
        assert!(matches(text, &file), "{text}");
        assert!(!matches(text, &other), "{text}");
    }
    let anchored = format!("path:{}{sep}*", path(&["x"]));
    assert!(matches(&anchored, &file) && !matches(&anchored, &path(&["y", "x", "main.rs"])));
    assert!(matches("path:regex:docs.src.*rs$", &file));
}
