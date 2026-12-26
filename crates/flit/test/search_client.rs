use super::*;
use flit_core::ui::SearchSort;
use flit_core::Meta;
use flit_core::tags::TagCell;

fn window_search(gen: u64) -> Arc<WindowSearch> {
    Arc::new(WindowSearch { generation: AtomicU64::new(gen), ..WindowSearch::default() })
}

#[test]
fn requests_map_to_protocol_messages() {
    let q = SearchRequest::Query { gen: 3, text: "a b".into(), conditions: Vec::new(), sort: SearchSort { key: SearchKey::Folder, descending: true }, scope: SearchScope::All, paths: Default::default() };
    assert_eq!(to_message(&q), Some(Message::Query { gen: 3, text: "a b".into(), conditions: Vec::new(), sort: Sort { key: SortKey::Path, descending: true }, paths: Default::default() }));
    let docs = flit_core::Location::parse(r"C:\Users\Jo Doe").unwrap();
    let q = SearchRequest::Query { gen: 4, text: "x".into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::Indexed(docs), paths: Default::default() };
    assert!(matches!(to_message(&q), Some(Message::Query { text, conditions, paths, .. })
        if text == "x" && conditions.is_empty() && paths.under.as_ref().unwrap().as_bytes() == br"C:\Users\Jo Doe"));
    let root = flit_core::Location::parse(r"D:\").unwrap();
    let q = SearchRequest::Query { gen: 5, text: String::new(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::Indexed(root), paths: Default::default() };
    assert!(matches!(to_message(&q), Some(Message::Query { text, conditions, paths, .. })
        if text.is_empty() && conditions.is_empty() && paths.under.as_ref().unwrap().as_bytes() == br"D:\"));
    assert_eq!(to_message(&SearchRequest::Rows { gen: 3, from: 64, to: 128 }), Some(Message::GetRows { gen: 3, from: 64, to: 128 }));
    assert_eq!(to_message(&SearchRequest::Close), Some(Message::Close));
}

#[test]
fn reported_result_counts_must_fit_keyboard_navigation() {
    let reply = |total| to_event(Message::QueryDone { gen: 1, total, version: 1 }, SearchBackend::Service, &None);
    assert!(matches!(reply(i64::MAX as u64), Some(SearchEvent::Done { .. })));
    assert!(matches!(reply(i64::MAX as u64 + 1), Some(SearchEvent::QueryError { gen: 1, .. })));
    assert!(matches!(reply(u64::MAX), Some(SearchEvent::QueryError { gen: 1, .. })));
}

#[test]
fn replies_are_validated_before_reaching_the_ui() {
    let mut ok = EntryBatch::default();
    ok.push(b"a.txt", Meta { size: 1, ..Default::default() });
    let ev = to_event(Message::Rows { gen: 1, from: 5, entries: ok.clone(), dirs: vec![br"C:\d".to_vec()] }, SearchBackend::Service, &None);
    assert_eq!(ev, Some(SearchEvent::Rows { gen: 1, from: 5, rows: vec![SearchRow { name: b"a.txt".to_vec(), dir: br"C:\d".to_vec(), meta: Meta { size: 1, ..Default::default() } }] }));
    let missing = to_event(Message::Rows { gen: 1, from: 0, entries: ok, dirs: Vec::new() }, SearchBackend::Service, &None);
    assert!(matches!(missing, Some(SearchEvent::QueryError { gen: 1, .. })));
    let mut sneaky = EntryBatch::default();
    sneaky.push(br"..\evil", Meta::default());
    let bad = to_event(Message::Rows { gen: 1, from: 0, entries: sneaky, dirs: vec![br"C:\".to_vec()] }, SearchBackend::Service, &None);
    assert!(matches!(bad, Some(SearchEvent::QueryError { gen: 1, message }) if message.contains("invalid")));
    let mut internal = EntryBatch::default();
    internal.push(b"x", Meta { attrs: flit_core::attr::DELETED, ..Default::default() });
    assert!(matches!(to_event(Message::Rows { gen: 1, from: 0, entries: internal, dirs: vec![b"C:".to_vec()] }, SearchBackend::Service, &None), Some(SearchEvent::QueryError { gen: 1, .. })));
}

#[test]
fn indexed_rows_validate_names_for_the_native_filesystem() {
    let reply = |name: &[u8], dir: &[u8]| {
        let mut entries = EntryBatch::default();
        entries.push(b"normal", Meta::default());
        entries.push(name, Meta::default());
        let message = Message::Rows { gen: 7, from: 64, entries, dirs: vec![dir.to_vec(); 2] };
        let mut wire = Vec::new();
        flit_proto::write_frame(&mut wire, &message).unwrap();
        let msg = flit_proto::read_frame(&mut wire.as_slice(), &mut Vec::new()).unwrap();
        to_event(msg, SearchBackend::Service, &None).unwrap()
    };
    for name in [b"part:1".as_slice(), br"part\1"] {
        assert!(matches!(reply(name, br"C:\data"), SearchEvent::QueryError { gen: 7, .. }));
        let event = reply(name, br"/tmp/sub\");
        if cfg!(windows) {
            assert!(matches!(event, SearchEvent::QueryError { gen: 7, .. }));
        } else {
            let SearchEvent::Rows { gen: 7, from: 64, rows } = event else { panic!() };
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[1].name, name);
            assert_eq!(FsPath::parse_exact(&rows[1].dir).unwrap().join(name).file_name(), name);
        }
    }
    for name in [b"../part".as_slice(), b"..", b"part\0"] {
        assert!(matches!(reply(name, b"/tmp"), SearchEvent::QueryError { gen: 7, .. }));
    }
}

#[test]
fn status_and_errors_translate() {
    let volumes = vec![
        VolumeInfo { id: "C:".into(), label: String::new(), file_system: "NTFS".into(), files: 9, state: VolumeState::Scanning { progress: 0.25 } },
        VolumeInfo { id: "D:".into(), label: String::new(), file_system: "FAT32".into(), files: 0, state: VolumeState::Unsupported },
    ];
    let note = Some("flit-indexd is not reachable".to_string());
    let Some(SearchEvent::Status { backend, volumes, note: n }) = to_event(Message::IndexStatus { volumes }, SearchBackend::Fallback, &note) else { panic!() };
    assert_eq!(backend, SearchBackend::Fallback);
    assert_eq!(n, note);
    assert_eq!(volumes[0], IndexVolume { id: "C:".into(), files: 9, state: IndexState::Scanning(0.25) });
    assert!(matches!(volumes[1].state, IndexState::Error(_)));
    assert_eq!(to_event(Message::QueryDone { gen: 2, total: 7, version: 0 }, SearchBackend::Service, &None), Some(SearchEvent::Done { gen: 2, total: 7, version: 0 }));
    assert_eq!(to_event(Message::GetRows { gen: 1, from: 0, to: 1 }, SearchBackend::Service, &None), None);
}

fn tag_cell(files: &[&str]) -> TagCell {
    let mut store = flit_core::tags::TagStore::default();
    let mut seen = flit_core::hash::FxHashMap::default();
    for (k, p) in files.iter().enumerate() {
        let key = flit_core::tags::FileKey { volume: 1, id: k as u64 };
        store.update(key, flit_core::FsPath::parse(p).unwrap(), |_| 1);
        seen.insert(key, (Meta::default(), true));
    }
    let cell = TagCell::default();
    cell.set(Arc::new(flit_core::tags::Tags::new(files.len() as u64, &store, &seen)));
    cell
}

#[test]
fn disabled_tags_block_direct_and_portable_queries() {
    let (me, rx) = unbounded();
    let (out, events) = unbounded();
    let mut w = Worker::<crate::P>::new(rx, me, out, Arc::new(|| {}), || 0, tag_cell(&[r"C:\a.txt"]));
    w.tags_enabled = false;
    for text in ["tag:important", "portable-tag:travel", "ext:txt OR tag:important"] {
        w.request(7, window_search(1), SearchRequest::Query { gen: 1, text: text.into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::All, paths: Default::default() });
        let result: Vec<_> = events.try_iter().map(|(_, ev)| ev).collect();
        assert_eq!(result, [SearchEvent::QueryError { gen: 1, message: S::ErrorsTagsDisabled.t().into() }]);
        assert!(w.links.is_empty());
    }
}

#[test]
fn tag_queries_are_answered_from_the_tag_store_and_follow_its_changes() {
    let (me, rx) = unbounded();
    let (out, events) = unbounded();
    let cell = tag_cell(&[r"C:\a.txt"]);
    let mut w = Worker::<crate::P>::new(rx, me, out, Arc::new(|| {}), || 0, cell.clone());
    let latest = window_search(1);
    let got = |events: &Receiver<(WindowId, SearchEvent)>| events.try_iter().map(|(_, e)| e).collect::<Vec<_>>();
    w.request(7, latest.clone(), SearchRequest::Query { gen: 1, text: "tag:important".into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::All, paths: Default::default() });
    let row = SearchRow { name: b"a.txt".to_vec(), dir: br"C:\".to_vec(), meta: Meta::default() };
    assert_eq!(got(&events), [SearchEvent::Done { gen: 1, total: 1, version: 1 }, SearchEvent::Rows { gen: 1, from: 0, rows: vec![row.clone()] }]);
    w.request(7, latest.clone(), SearchRequest::Rows { gen: 1, from: 0, to: 64 });
    assert_eq!(got(&events), [SearchEvent::Rows { gen: 1, from: 0, rows: vec![row] }]);
    assert!(w.links.is_empty(), "tag queries never reach the index service");
    cell.set(tag_cell(&[r"C:\a.txt", r"C:\b.txt"]).get());
    w.tick();
    assert_eq!(got(&events)[0], SearchEvent::Done { gen: 1, total: 2, version: 2 });
    latest.generation.store(2, Ordering::Release);
    w.request(7, latest.clone(), SearchRequest::Query { gen: 2, text: "tag:Nope".into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::All, paths: Default::default() });
    assert_eq!(got(&events), [SearchEvent::QueryError { gen: 2, message: "No tag named \"Nope\"".into() }]);
    w.request(7, latest, SearchRequest::Close);
    assert!(w.hits.is_empty() && w.links.is_empty());
}

#[test]
fn tag_queries_in_a_folder_keep_only_its_files() {
    let (me, rx) = unbounded();
    let (out, events) = unbounded();
    let cell = tag_cell(&[r"C:\Docs\a.txt", r"C:\Docs\Sub\b.txt", r"C:\Other\c.txt"]);
    let mut w = Worker::<crate::P>::new(rx, me, out, Arc::new(|| {}), || 0, cell);
    let docs = flit_core::Location::parse(r"C:\Docs").unwrap();
    let by_folder = SearchSort { key: SearchKey::Folder, descending: false };
    w.request(1, window_search(1), SearchRequest::Query { gen: 1, text: "tag:".into(), conditions: Vec::new(), sort: by_folder, scope: SearchScope::Indexed(docs), paths: Default::default() });
    let got: Vec<SearchEvent> = events.try_iter().map(|(_, e)| e).collect();
    assert_eq!(got[0], SearchEvent::Done { gen: 1, total: 2, version: 3 });
    assert_eq!(got[1], SearchEvent::Groups { gen: 1, starts: vec![0, 1] });
    assert!(matches!(&got[2], SearchEvent::Rows { rows, .. } if rows.len() == 2));
}

#[test]
fn indexing_off_answers_without_an_index() {
    let (me, rx) = unbounded();
    let (out, events) = unbounded();
    let mut w = Worker::<crate::P>::new(rx, me, out, Arc::new(|| {}), || 0, TagCell::default());
    let latest = window_search(1);
    w.request(2, latest.clone(), SearchRequest::Indexing(false));
    assert_eq!(events.try_iter().map(|(_, e)| e).collect::<Vec<_>>(), [SearchEvent::Status { backend: SearchBackend::Off, volumes: Vec::new(), note: None }]);
    w.request(2, latest.clone(), SearchRequest::Query { gen: 1, text: "report".into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::All, paths: Default::default() });
    assert_eq!(events.try_iter().map(|(_, e)| e).collect::<Vec<_>>().last(), Some(&SearchEvent::Done { gen: 1, total: 0, version: 0 }));
    assert!(w.links.is_empty() && w.local.is_none(), "no service connection and no in-process indexer");
    w.request(2, latest, SearchRequest::Indexing(false));
    assert!(events.try_iter().next().is_none(), "repeating the same setting does nothing");
}

#[test]
fn walk_scopes_stream_found_events_and_serve_rows() {
    let dir = crate::find::tests::Scratch::new("search", &["one.txt", "sub/two.txt", "sub/skip.md"]);
    let (me, rx) = unbounded();
    let (out, events) = unbounded();
    let mut w = Worker::<crate::P>::new(rx, me, out, Arc::new(|| {}), || 0, TagCell::default());
    let folder = flit_core::Location::from_local(dir.path());
    let latest = window_search(1);
    w.request(3, latest.clone(), SearchRequest::Query { gen: 1, text: "ext:txt".into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::Walk(folder), paths: Default::default() });
    assert!(w.links.is_empty(), "walks never reach the index");
    let Ok(Cmd::Finished(3, 1)) = w.rx.recv_timeout(Duration::from_secs(10)) else { panic!("the walk did not finish") };
    w.publish(3, 1);
    let got: Vec<SearchEvent> = events.try_iter().map(|(_, e)| e).collect();
    assert_eq!(got[0], SearchEvent::Found { gen: 1, total: 2, folders: 2, done: true, source: SearchSource::Walk, warning: None });
    let SearchEvent::Rows { rows, .. } = &got[1] else { panic!("{got:?}") };
    assert_eq!(rows.iter().map(|r| r.name.as_slice()).collect::<Vec<_>>(), [b"one.txt".as_slice(), b"two.txt"]);
    w.request(3, latest.clone(), SearchRequest::Rows { gen: 1, from: 1, to: 64 });
    assert!(matches!(&events.try_iter().map(|(_, e)| e).collect::<Vec<_>>()[..], [SearchEvent::Rows { from: 1, rows, .. }] if rows.len() == 1));
    assert!(!w.hits[&3].running());
}

#[test]
fn unix_folders_scope_queries_with_slashes() {
    let scoped = |folder: &str| {
        let q = SearchRequest::Query { gen: 1, text: "x".into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::Indexed(flit_core::Location::parse(folder).unwrap()), paths: Default::default() };
        match to_message(&q) {
            Some(Message::Query { text, paths, .. }) if text == "x" => paths.under.unwrap(),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(scoped("/home/jo doe").as_bytes(), b"/home/jo doe");
    assert_eq!(scoped("/").as_bytes(), b"/");
    assert_eq!(scoped(r#"/home/has"quotes"#).as_bytes(), br#"/home/has"quotes"#);
}

#[test]
fn w3_review_regex_at_the_end_of_an_or_query_keeps_the_indexed_folder_scope() {
    let dir = flit_core::Location::parse(r"C:\Docs").unwrap();
    let q = SearchRequest::Query { gen: 1, text: "other OR regex:^a.*b$".into(), conditions: vec!["size:>4".into()], sort: SearchSort::default(), scope: SearchScope::Indexed(dir), paths: Default::default() };
    let Some(Message::Query { text, conditions, paths, .. }) = to_message(&q) else { panic!() };
    let mut q = query::parse_with_conditions(&text, &conditions, Clock::system(0)).unwrap();
    q.paths = paths;
    for (name, path, size, matches) in [("axb", r"C:\Docs\axb", 5, true), ("other", r"C:\Docs\Other", 5, true), ("axb", r"C:\Docs2\axb", 5, false), ("other", r"D:\Docs\Other", 5, false), ("axb", r"C:\Docs\axb", 4, false)] {
        let entry = query::Plain { name: name.as_bytes(), lower_name: name.as_bytes(), path: path.as_bytes(), lower_path: &lowercase(path.as_bytes()), size, modified: 0, dir: false };
        assert_eq!(q.matches(&entry, &|_| false), matches, "{path} ({size})");
    }
    assert_eq!(query::parse_with_conditions(" é regex:(", &conditions, Clock::system(0)).unwrap_err().position, 4);
}

#[cfg(target_os = "linux")]
mod service {
    use super::*;
    use flit_platform_linux::sock::{self, UnixConn};
    use flit_platform_linux::WalkIndex;
    use flit_proto::transport::{read_frame, read_hello, write_frame};
    use std::path::{Path, PathBuf};

    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!("flit-svc-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("files")).unwrap();
            std::fs::write(root.join("files/report.txt"), b"x").unwrap();
            Self(root)
        }

        fn socket(&self) -> PathBuf {
            self.0.join(sock::SOCKET)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    enum Mode {
        Answer,
        CrashAfterQuery,
    }

    fn fake_service(path: &Path, mode: Mode) {
        let listener = sock::bind_at(path, sock::uid()).unwrap();
        let mode = Arc::new(mode);
        std::thread::spawn(move || {
            sock::serve_on(
                listener,
                sock::uid(),
                4,
                Arc::new(move |mut conn: UnixConn| {
                    let hello = Hello::new(Protocol::Index, VERSION);
                    if read_hello(&mut conn, &hello).is_err() || write_frame(&mut conn, &hello).is_err() {
                        return;
                    }
                    let mut buf = Vec::new();
                    while let Ok(Message::Query { gen, .. }) = read_frame::<_, Message>(&mut conn, &mut buf) {
                        match *mode {
                            Mode::Answer => {
                                let _ = write_frame(&mut conn, &Message::QueryDone { gen, total: 42, version: 0 });
                            }
                            Mode::CrashAfterQuery => return,
                        }
                    }
                }),
            )
        });
    }

    fn worker(dir: &Dir) -> (Worker<crate::P>, Receiver<(WindowId, SearchEvent)>) {
        let (me, rx) = unbounded();
        let (out, events) = unbounded();
        let mut w = Worker::<crate::P>::new(rx, me, out, Arc::new(|| {}), || 0, TagCell::default());
        let socket = dir.socket();
        w.connect = Box::new(move || sock::connect_at(&socket, sock::uid(), sock::CONNECT_TIMEOUT));
        let files = dir.0.join("files");
        w.fallback = Box::new(move || Ok((WalkIndex::with_roots(vec![("files".into(), files.clone(), "ext4".into())]), None)));
        (w, events)
    }

    fn query(w: &mut Worker<crate::P>, latest: &Arc<WindowSearch>) {
        w.request(1, latest.clone(), SearchRequest::Query { gen: 1, text: "report".into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::All, paths: Default::default() });
    }

    fn status(got: &[SearchEvent]) -> Option<(SearchBackend, Option<String>)> {
        got.iter().find_map(|e| match e {
            SearchEvent::Status { backend, note, .. } => Some((*backend, note.clone())),
            _ => None,
        })
    }

    fn local_answer(w: &mut Worker<crate::P>, events: &Receiver<(WindowId, SearchEvent)>, got: &mut Vec<SearchEvent>) -> bool {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            w.tick();
            got.extend(events.try_iter().map(|(_, e)| e));
            if got.iter().any(|e| matches!(e, SearchEvent::Done { gen: 1, total: 1, .. })) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    #[test]
    fn a_running_service_answers_the_search_without_an_index_in_flit() {
        let dir = Dir::new("answer");
        fake_service(&dir.socket(), Mode::Answer);
        let (mut w, events) = worker(&dir);
        let latest = window_search(1);
        query(&mut w, &latest);
        let mut got: Vec<SearchEvent> = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !got.contains(&SearchEvent::Done { gen: 1, total: 42, version: 0 }) && Instant::now() < deadline {
            if let Ok((_, e)) = events.recv_timeout(Duration::from_millis(100)) {
                got.push(e);
            }
        }
        assert_eq!(status(&got), Some((SearchBackend::Service, None)), "{got:?}");
        assert!(got.contains(&SearchEvent::Done { gen: 1, total: 42, version: 0 }), "{got:?}");
        assert!(w.local.is_none(), "no second index runs inside Flit");
    }

    #[test]
    fn a_service_that_dies_mid_search_hands_the_search_to_the_index_in_flit() {
        let dir = Dir::new("crash");
        fake_service(&dir.socket(), Mode::CrashAfterQuery);
        let (mut w, events) = worker(&dir);
        let latest = window_search(1);
        query(&mut w, &latest);
        assert_eq!(status(&events.try_iter().map(|(_, e)| e).collect::<Vec<_>>()), Some((SearchBackend::Service, None)));
        let Ok(Cmd::Lost(window, why)) = w.rx.recv_timeout(Duration::from_secs(10)) else { panic!("the dead service was not noticed") };
        w.lost(window, why);
        let mut got: Vec<SearchEvent> = events.try_iter().map(|(_, e)| e).collect();
        let (backend, note) = status(&got).unwrap();
        assert_eq!(backend, SearchBackend::Fallback);
        assert!(note.is_some_and(|n| n.contains("closed")));
        assert!(local_answer(&mut w, &events, &mut got), "the same query is answered by the index in Flit: {got:?}");
    }

    #[test]
    fn without_a_service_search_works_as_before() {
        let dir = Dir::new("absent");
        let (mut w, events) = worker(&dir);
        let latest = window_search(1);
        let started = Instant::now();
        query(&mut w, &latest);
        assert!(started.elapsed() < Duration::from_secs(1), "a missing service costs no waiting");
        let mut got: Vec<SearchEvent> = events.try_iter().map(|(_, e)| e).collect();
        let (backend, note) = status(&got).unwrap();
        assert_eq!(backend, SearchBackend::Fallback);
        assert!(note.is_some_and(|n| n.contains("not reachable")));
        assert!(local_answer(&mut w, &events, &mut got), "{got:?}");
    }

    #[test]
    fn a_socket_others_may_open_is_ignored() {
        let dir = Dir::new("open");
        fake_service(&dir.socket(), Mode::Answer);
        std::fs::set_permissions(dir.socket().parent().unwrap(), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let (mut w, events) = worker(&dir);
        let latest = window_search(1);
        query(&mut w, &latest);
        let mut got: Vec<SearchEvent> = events.try_iter().map(|(_, e)| e).collect();
        assert_eq!(status(&got).map(|s| s.0), Some(SearchBackend::Fallback));
        assert!(local_answer(&mut w, &events, &mut got), "{got:?}");
    }

    fn recording_service(path: &Path, version: u32) -> Receiver<Message> {
        let listener = sock::bind_at(path, sock::uid()).unwrap();
        let (seen, messages) = unbounded();
        std::thread::spawn(move || {
            let serve = move |mut conn: UnixConn| {
                let hello = Hello::new(Protocol::Index, version);
                let greeted = read_hello(&mut conn, &hello).is_ok();
                if write_frame(&mut conn, &hello).is_err() || !greeted {
                    return;
                }
                let mut buf = Vec::new();
                while let Ok(message) = read_frame::<_, Message>(&mut conn, &mut buf) {
                    if let Message::Query { gen, .. } = message {
                        let _ = write_frame(&mut conn, &Message::QueryDone { gen, total: 42, version: 0 });
                    }
                    let _ = seen.send(message);
                }
            };
            sock::serve_on(listener, sock::uid(), 4, Arc::new(serve))
        });
        messages
    }

    fn service_answered(events: &Receiver<(WindowId, SearchEvent)>, gen: u64) -> bool {
        std::iter::from_fn(|| events.recv_timeout(Duration::from_secs(5)).ok()).any(|(_, e)| matches!(e, SearchEvent::Done { gen: done, total: 42, .. } if done == gen))
    }

    fn answer_in_flit(w: &mut Worker<crate::P>, latest: &Arc<WindowSearch>, gen: u64, text: &str) {
        latest.generation.store(gen, Ordering::Release);
        w.request(1, latest.clone(), SearchRequest::Query { gen, text: text.into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::All, paths: Default::default() });
    }

    #[test]
    fn a_query_answered_in_flit_ends_the_previous_one_in_the_service() {
        for (version, name) in [(VERSION, "supersede"), (WITHOUT_CLOSE, "supersede-previous")] {
            let dir = Dir::new(name);
            let messages = recording_service(&dir.socket(), version);
            let (mut w, events) = worker(&dir);
            let latest = window_search(1);
            for (gen, text) in [(1, "tag:work"), (3, "regex:("), (5, "$ annual report")] {
                query_gen(&mut w, &latest, gen);
                assert!(service_answered(&events, gen), "{version}, {text}");
                answer_in_flit(&mut w, &latest, gen + 1, text);
                assert_eq!(w.links.contains_key(&1), version == VERSION, "{version}, {text}");
                assert!(matches!(messages.recv_timeout(Duration::from_secs(5)), Ok(Message::Query { gen: asked, .. }) if asked == gen));
                if version == VERSION {
                    assert_eq!(messages.recv_timeout(Duration::from_secs(5)), Ok(Message::Close), "{text}");
                }
            }
            query_gen(&mut w, &latest, 7);
            assert!(service_answered(&events, 7));
            w.request(1, latest.clone(), SearchRequest::Close);
            assert!(messages.try_iter().all(|m| version == VERSION || m != Message::Close));
            assert!(w.remote_failed.is_none() && w.local.is_none());
        }
    }

    #[test]
    fn losing_the_service_neither_restarts_an_answer_from_flit_nor_wakes_a_closed_search() {
        let dir = Dir::new("lost");
        let _messages = recording_service(&dir.socket(), VERSION);
        let (mut w, events) = worker(&dir);
        let latest = window_search(1);
        query_gen(&mut w, &latest, 1);
        w.request(1, latest.clone(), SearchRequest::Close);
        assert!(service_answered(&events, 1));
        w.lost(1, "the service was updated".into());
        assert!(w.links.is_empty() && w.local.is_none(), "a closed search needs no index in Flit");
        let gone = SearchEvent::Status { backend: SearchBackend::Fallback, volumes: Vec::new(), note: Some("the service was updated".into()) };
        assert_eq!(events.try_iter().filter(|(_, e)| matches!(e, SearchEvent::Status { .. })).collect::<Vec<_>>(), [(1, gone)], "the window no longer takes its drives for indexed");
        w.retry = Duration::ZERO;
        query_gen(&mut w, &latest, 2);
        assert!(service_answered(&events, 2));
        answer_in_flit(&mut w, &latest, 3, "tag:");
        events.try_iter().for_each(drop);
        let answer = w.hits[&1].found.clone();
        w.lost(1, "the service was updated".into());
        assert!(Arc::ptr_eq(&answer, &w.hits[&1].found));
        assert!(!events.try_iter().any(|(_, e)| matches!(e, SearchEvent::Done { .. })));
    }

    #[test]
    fn the_index_in_flit_stops_a_while_after_the_last_search_closes_and_starts_again() {
        let dir = Dir::new("idle");
        let (mut w, events) = worker(&dir);
        w.idle = Duration::from_millis(50);
        let latest = window_search(1);
        query_gen(&mut w, &latest, 1);
        let index = Arc::downgrade(w.local.as_ref().unwrap());
        std::thread::sleep(w.idle * 2);
        w.tick();
        assert!(w.local.is_some(), "an open search keeps its index");
        w.request(1, latest.clone(), SearchRequest::Close);
        w.tick();
        assert!(w.local.is_some(), "a search opened again soon finds the index ready");
        std::thread::sleep(w.idle * 2);
        w.tick();
        assert!(w.links.is_empty() && w.local.is_none() && w.remote_failed.is_some());
        let deadline = Instant::now() + Duration::from_secs(10);
        while index.strong_count() > 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(index.strong_count(), 0, "the indexer thread stops");
        events.try_iter().for_each(drop);
        latest.generation.store(1, Ordering::Release);
        query(&mut w, &latest);
        assert!(local_answer(&mut w, &events, &mut Vec::new()));
    }

    #[test]
    fn a_service_from_before_the_close_message_still_answers_and_never_gets_it() {
        let dir = Dir::new("previous");
        let messages = recording_service(&dir.socket(), WITHOUT_CLOSE);
        let (mut w, events) = worker(&dir);
        let latest = window_search(1);
        for gen in [1, 2] {
            query_gen(&mut w, &latest, gen);
            assert!(service_answered(&events, gen), "generation {gen}");
            w.request(1, latest.clone(), SearchRequest::Close);
            assert!(!w.links.contains_key(&1));
        }
        assert!(w.remote_failed.is_none());
        assert!(messages.try_iter().all(|m| matches!(m, Message::Query { .. })));
    }

    #[test]
    fn a_service_that_never_greets_is_given_up_after_the_hello_timeout() {
        let dir = Dir::new("mute");
        let _listener = sock::bind_at(&dir.socket(), sock::uid()).unwrap();
        let (mut w, events) = worker(&dir);
        let latest = window_search(1);
        let started = Instant::now();
        query(&mut w, &latest);
        let waited = started.elapsed();
        assert!(waited >= HELLO_TIMEOUT && waited < HELLO_TIMEOUT * 3, "{waited:?}");
        let mut got: Vec<SearchEvent> = events.try_iter().map(|(_, e)| e).collect();
        assert_eq!(status(&got).map(|s| s.0), Some(SearchBackend::Fallback));
        assert!(local_answer(&mut w, &events, &mut got), "{got:?}");
    }

    fn query_gen(w: &mut Worker<crate::P>, latest: &Arc<WindowSearch>, gen: u64) {
        query_window(w, 1, latest, gen);
    }

    fn query_window(w: &mut Worker<crate::P>, window: WindowId, latest: &Arc<WindowSearch>, gen: u64) {
        latest.generation.store(gen, Ordering::Release);
        w.request(window, latest.clone(), SearchRequest::Query { gen, text: "report".into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::All, paths: Default::default() });
    }

    fn counted(w: &mut Worker<crate::P>, dir: &Dir) -> Arc<std::sync::atomic::AtomicUsize> {
        let tries = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (socket, n) = (dir.socket(), tries.clone());
        w.connect = Box::new(move || {
            n.fetch_add(1, Ordering::AcqRel);
            sock::connect_at(&socket, sock::uid(), sock::CONNECT_TIMEOUT)
        });
        tries
    }

    #[test]
    fn a_service_started_later_takes_over_at_the_next_search_after_the_pause() {
        let dir = Dir::new("later");
        let (mut w, events) = worker(&dir);
        w.retry = Duration::ZERO;
        let latest = window_search(1);
        query_gen(&mut w, &latest, 1);
        assert_eq!(status(&events.try_iter().map(|(_, e)| e).collect::<Vec<_>>()).map(|s| s.0), Some(SearchBackend::Fallback));
        fake_service(&dir.socket(), Mode::Answer);
        query_gen(&mut w, &latest, 2);
        let mut got: Vec<SearchEvent> = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !got.contains(&SearchEvent::Done { gen: 2, total: 42, version: 0 }) && Instant::now() < deadline {
            if let Ok((_, e)) = events.recv_timeout(Duration::from_millis(100)) {
                got.push(e);
            }
        }
        assert_eq!(status(&got), Some((SearchBackend::Service, None)), "{got:?}");
        assert!(got.contains(&SearchEvent::Done { gen: 2, total: 42, version: 0 }), "{got:?}");
        assert!(w.remote_failed.is_none());
    }

    #[test]
    fn every_window_returns_to_the_service_and_the_index_in_flit_stops() {
        let dir = Dir::new("return");
        let (mut w, _events) = worker(&dir);
        w.retry = Duration::ZERO;
        let windows = [1, 2, 3].map(|window| (window, window_search(1)));
        for (window, latest) in &windows {
            query_window(&mut w, *window, latest, 1);
        }
        w.request(3, windows[2].1.clone(), SearchRequest::Close);
        let index = Arc::downgrade(w.local.as_ref().unwrap());
        let local = |w: &Worker<crate::P>| w.links.iter().filter(|(_, link)| matches!(link, Link::Local { .. })).map(|(&window, _)| window).collect::<Vec<_>>();
        assert_eq!(local(&w).len(), 3);
        fake_service(&dir.socket(), Mode::Answer);
        query_window(&mut w, 1, &windows[0].1, 2);
        assert_eq!(local(&w), [2], "the closed search has nothing to keep");
        assert!(w.local.is_some());
        query_window(&mut w, 2, &windows[1].1, 2);
        assert!(local(&w).is_empty() && w.local.is_none());
        let deadline = Instant::now() + Duration::from_secs(10);
        while index.strong_count() > 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(index.strong_count(), 0, "the indexer thread stops");
    }

    #[test]
    fn a_failed_service_is_not_asked_again_before_the_pause() {
        let dir = Dir::new("pause");
        let (mut w, events) = worker(&dir);
        let tries = counted(&mut w, &dir);
        let latest = window_search(1);
        for gen in 1..=3 {
            query_gen(&mut w, &latest, gen);
        }
        assert_eq!(tries.load(Ordering::Acquire), 1, "one attempt per minute at most");
        assert!(events.try_iter().all(|(_, e)| !matches!(e, SearchEvent::Status { backend: SearchBackend::Service, .. })));
        w.retry = Duration::ZERO;
        w.request(1, latest.clone(), SearchRequest::Rows { gen: 3, from: 0, to: 64 });
        assert_eq!(tries.load(Ordering::Acquire), 1, "page requests never wait for the service");
        query_gen(&mut w, &latest, 4);
        assert_eq!(tries.load(Ordering::Acquire), 2, "a new search after the pause asks again");
    }
}

#[test]
fn dropping_the_client_releases_the_worker_while_idle() {
    let (held, freed) = unbounded::<()>();
    let client = SearchClient::start::<crate::P>(
        Arc::new(move || {
            let _ = &held;
        }),
        || 0,
        TagCell::default(),
    )
    .unwrap();
    drop(client);
    assert_eq!(freed.recv_timeout(Duration::from_secs(3)), Err(RecvTimeoutError::Disconnected));
}

#[test]
fn queued_facets_cannot_recreate_forgotten_windows_or_replace_a_reused_id() {
    let (tx, rx) = unbounded();
    let (out, events) = unbounded();
    let mut worker = Worker::<crate::P>::new(rx, tx.clone(), out, Arc::new(|| {}), || 0, TagCell::default());
    let mut client = SearchClient { tx, latest: HashMap::new(), events, portable: false, tags_enabled: true };
    let mut forgotten = Vec::new();
    for window in 1..=100 {
        client.submit(window, SearchRequest::Facets { gen: 1, open: true });
        forgotten.push(Arc::downgrade(&client.latest[&window].facets));
        client.forget(window);
    }
    assert!(client.latest.is_empty());
    client.submit(1, SearchRequest::Indexing(false));
    client.submit(1, SearchRequest::Query { gen: 2, text: "report".into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::All, paths: Default::default() });
    client.submit(1, SearchRequest::Facets { gen: 2, open: true });
    let current = client.latest[&1].facets.clone();
    client.tx.send(Cmd::Shutdown).unwrap();
    worker.run();
    assert!(forgotten.iter().all(|flag| flag.strong_count() == 0));
    assert_eq!(worker.latests.len(), 1);
    assert!(Arc::ptr_eq(&current, &worker.latests[&1].facets));
    assert_eq!(current.load(Ordering::Acquire), 2);
}

#[test]
fn forgetting_a_window_cancels_the_search_before_the_worker_receives_the_command() {
    let (tx, rx) = unbounded();
    let mut client = SearchClient { tx, latest: HashMap::new(), events: unbounded().1, portable: false, tags_enabled: true };
    client.submit(5, SearchRequest::Query { gen: 23, text: "aaa".into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::All, paths: Default::default() });
    let Cmd::Req(_, token, _) = rx.recv().unwrap() else { panic!("missing request") };
    client.forget(5);
    assert_ne!(token.generation.load(Ordering::Acquire), 23);
}

#[test]
fn closing_the_search_cancels_it_before_the_worker_receives_the_command() {
    let (tx, rx) = unbounded();
    let mut client = SearchClient { tx, latest: HashMap::new(), events: unbounded().1, portable: false, tags_enabled: true };
    client.submit(5, SearchRequest::Query { gen: 23, text: "aaa".into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::All, paths: Default::default() });
    client.submit(5, SearchRequest::Facets { gen: 23, open: true });
    let Cmd::Req(_, token, _) = rx.recv().unwrap() else { panic!("missing request") };
    client.submit(5, SearchRequest::Close);
    assert_eq!((token.generation.load(Ordering::Acquire), token.facets.load(Ordering::Acquire)), (0, 0));
    client.submit(5, SearchRequest::Query { gen: 24, text: "aaa".into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::All, paths: Default::default() });
    assert_eq!(token.generation.load(Ordering::Acquire), 24);
}

#[test]
fn a_missing_folder_is_walked_instead_of_asked_from_the_index() {
    let dir = crate::find::tests::Scratch::new("scope-missing", &["one.txt"]);
    let missing = Location::Local(dir.path().join(b"gone"));
    let mut scope = SearchScope::Indexed(missing.clone());
    follow_links(&mut scope);
    assert_eq!(scope, SearchScope::Walk(missing));
}

#[cfg(windows)]
#[test]
fn a_junction_searches_the_index_under_the_folder_it_points_to() {
    let dir = crate::find::tests::Scratch::new("scope-junction", &["Real/one.txt"]);
    let (real, link) = (dir.0.join("Real"), dir.0.join("link"));
    let made = std::process::Command::new("cmd").args(["/d", "/c", "mklink", "/J"]).arg(&link).arg(&real).output().unwrap();
    assert!(made.status.success(), "{made:?}");
    let expected = std::fs::canonicalize(&real).unwrap();
    let expected = SearchScope::Indexed(Location::parse(expected.to_str().unwrap().strip_prefix(r"\\?\").unwrap()).unwrap());
    for typed in [link.to_str().unwrap().to_owned(), real.to_str().unwrap().to_uppercase()] {
        let mut scope = SearchScope::Indexed(Location::parse(&typed).unwrap());
        follow_links(&mut scope);
        assert_eq!(scope, expected, "{typed}");
    }
    std::fs::remove_dir(&link).unwrap();
}

#[cfg(windows)]
#[test]
fn a_folder_is_walked_until_the_index_in_flit_has_read_its_drive() {
    let dir = crate::find::tests::Scratch::new("scope-unread", &["one.txt"]);
    let folder = Location::from_local(dir.path());
    let id = String::from_utf8(dir.path().as_bytes()[..2].to_vec()).unwrap();
    let (me, rx) = unbounded();
    let mut w = Worker::<crate::P>::new(rx, me, unbounded().0, Arc::new(|| {}), || 0, TagCell::default());
    let index = SharedIndex::new();
    w.local = Some(index.clone());
    w.fail_service("no service".into());
    let mut walked = |gen, state: Option<VolumeState>| {
        if let Some(state) = state {
            index.set_volume(VolumeInfo { id: id.clone(), label: String::new(), file_system: "NTFS".into(), files: 1, state });
        }
        w.request(3, window_search(gen), SearchRequest::Query { gen, text: "one".into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::Indexed(folder.clone()), paths: Default::default() });
        assert!(w.links.contains_key(&3), "the index is started and followed");
        w.hits.get(&3).is_some_and(|hits| hits.gen == gen && matches!(hits.kind, Kind::Live(SearchSource::Walk)))
    };
    assert!(walked(1, None));
    assert!(walked(2, Some(VolumeState::Scanning { progress: 0.5 })));
    assert!(!walked(3, Some(VolumeState::Ready)));
}

#[test]
fn superseded_walks_do_not_start_or_wake_the_window() {
    let dir = crate::find::tests::Scratch::new("superseded", &["one.txt"]);
    let folder = flit_core::Location::from_local(dir.path());
    let (me, rx) = unbounded();
    let (out, _events) = unbounded();
    let (wake, wakes) = unbounded();
    let mut worker = Worker::<crate::P>::new(rx, me, out, Arc::new(move || wake.send(()).unwrap()), || 0, TagCell::default());
    let latest = window_search(101);
    let mut started = 0;
    for gen in 1..=101 {
        worker.request(3, latest.clone(), SearchRequest::Query { gen, text: "ext:txt".into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::Walk(folder.clone()), paths: Default::default() });
        if worker.hits.contains_key(&3) {
            assert_eq!(worker.tick_interval(), Some(LIVE_TICK));
            assert!(matches!(worker.rx.recv_timeout(Duration::from_secs(5)), Ok(Cmd::Finished(3, n)) if n == gen));
            worker.publish(3, gen);
            started += 1;
        }
    }
    assert_eq!(worker.hits[&3].gen, 101);
    assert_eq!(started, 1);
    assert_eq!(wakes.len(), 1);
    assert_eq!(worker.tick_interval(), None);
}

#[test]
fn only_active_searches_and_local_subscriptions_need_a_timer() {
    let (me, rx) = unbounded();
    let (out, events) = unbounded();
    let mut w = Worker::<crate::P>::new(rx, me, out, Arc::new(|| {}), || 0, tag_cell(&[r"C:\a.txt"]));
    let latest = window_search(1);
    assert_eq!(w.tick_interval(), None);
    w.request(7, latest.clone(), SearchRequest::Query { gen: 1, text: "tag:important".into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::All, paths: Default::default() });
    assert_eq!(w.tick_interval(), Some(TICK));
    w.request(7, latest.clone(), SearchRequest::Close);
    assert_eq!(w.tick_interval(), None);
    let index = SharedIndex::new();
    w.local = Some(index.clone());
    w.remote_failed = Some("no service".into());
    for window in [7, 8] {
        w.links.insert(window, Link::Local { session: Session::new(index.clone(), || 0), latest: latest.clone() });
        w.last_query.insert(window, SearchRequest::Query { gen: 1, text: "report".into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::All, paths: Default::default() });
        w.latests.insert(window, latest.clone());
    }
    assert_eq!(w.tick_interval(), Some(TICK));
    w.request(7, latest.clone(), SearchRequest::Close);
    w.tick();
    assert_eq!((w.tick_interval(), w.idle_since), (Some(TICK), None), "the other window still searches");
    w.request(8, latest, SearchRequest::Close);
    w.tick();
    assert!(w.tick_interval().is_some_and(|wait| wait > INDEX_IDLE / 2), "a closed search asks nothing of the index");
    w.idle = Duration::ZERO;
    assert_eq!(w.tick_interval(), Some(Duration::ZERO));
    events.try_iter().for_each(drop);
    w.tick();
    let mut told: Vec<_> = events.try_iter().collect();
    told.sort_by_key(|(window, _)| *window);
    let gone = SearchEvent::Status { backend: SearchBackend::Fallback, volumes: Vec::new(), note: Some("no service".into()) };
    assert_eq!(told, [(7, gone.clone()), (8, gone)], "no window takes its drives for indexed any more");
    assert_eq!((w.links.len(), w.tick_interval()), (0, None));
    assert_eq!(Arc::strong_count(&index), 1, "nothing holds the index any more");
}

#[test]
fn a_closed_search_learns_that_the_index_finished_reading_a_drive() {
    let (me, rx) = unbounded();
    let (out, events) = unbounded();
    let mut w = Worker::<crate::P>::new(rx, me, out, Arc::new(|| {}), || 0, tag_cell(&[]));
    let latest = window_search(1);
    let index = SharedIndex::new();
    let drive = |state| VolumeInfo { id: "C:".into(), label: String::new(), file_system: "NTFS".into(), files: 3, state };
    index.set_volume(drive(VolumeState::Scanning { progress: 0.5 }));
    w.local = Some(index.clone());
    w.remote_failed = Some("no service".into());
    w.links.insert(7, Link::Local { session: Session::new(index.clone(), || 0), latest: latest.clone() });
    w.latests.insert(7, latest.clone());
    w.request(7, latest, SearchRequest::Close);
    w.tick();
    assert_eq!(w.tick_interval(), Some(TICK), "a drive is still being read");
    events.try_iter().for_each(drop);
    index.set_volume(drive(VolumeState::Ready));
    w.tick();
    let told: Vec<_> = events.try_iter().collect();
    assert!(matches!(&told[..], [(7, SearchEvent::Status { volumes, .. })] if volumes.len() == 1 && volumes[0].state == flit_core::ui::IndexState::Ready), "{told:?}");
    assert!(w.tick_interval().is_some_and(|wait| wait > INDEX_IDLE / 2), "nothing is left to follow");
}

#[test]
fn portable_ratings_and_comments_are_read_by_a_walk_of_the_folder() {
    let dir = crate::find::tests::Scratch::new("portable-terms", &["one.txt"]);
    let folder = flit_core::Location::from_local(dir.path());
    let (me, rx) = unbounded();
    let (out, _events) = unbounded();
    let mut w = Worker::<crate::P>::new(rx, me, out, Arc::new(|| {}), || 0, TagCell::default());
    w.portable = true;
    for (gen, text) in ["rating:5", "comment:trip", "portable-tag:travel rating:>=4"].into_iter().enumerate() {
        let gen = gen as u64 + 1;
        w.request(3, window_search(gen), SearchRequest::Query { gen, text: text.into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::Walk(folder.clone()), paths: Default::default() });
        assert!(matches!(w.hits[&3].kind, Kind::Live(SearchSource::Walk)), "{text}");
    }
}

#[test]
fn invalid_replies_preserve_the_query_generation() {
    let mut entries = EntryBatch::default();
    entries.push(b"row", Meta::default());
    let replies = [Message::QueryDone { gen: 1, total: u64::MAX, version: 1 }, Message::Rows { gen: 1, from: 0, entries, dirs: Vec::new() }];
    for reply in replies {
        assert!(matches!(to_event(reply, SearchBackend::Service, &None), Some(SearchEvent::QueryError { gen: 1, .. })));
    }
}

#[test]
fn background_settings_disable_indexing_before_the_first_window_search() {
    let (tx, rx) = unbounded();
    let (out, events) = unbounded();
    let mut worker = Worker::<crate::P>::new(rx, tx.clone(), out, Arc::new(|| {}), || 0, TagCell::default());
    worker.connect = Box::new(|| panic!("unexpected service connection"));
    worker.fallback = Box::new(|| panic!("unexpected indexer startup"));
    let mut client = SearchClient { tx, latest: HashMap::new(), events, portable: false, tags_enabled: true };
    {
        let mut first = flit_core::ui::App::new(Default::default(), Vec::new(), 0, false, 1.0, (1100, 720), Instant::now());
        first.apply_doc(&flit_core::ui::settings::parse(r#"{"advanced.indexing":false}"#));
        client.configure_indexing(&first.setting_values());
    }
    client.submit(7, SearchRequest::Query { gen: 1, text: "report".into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::All, paths: Default::default() });
    client.tx.send(Cmd::Shutdown).unwrap();
    worker.run();
    assert!(!worker.indexing && worker.links.is_empty() && worker.local.is_none());
    assert_eq!(client.events.try_iter().collect::<Vec<_>>(), [(7, SearchEvent::Status { backend: SearchBackend::Off, volumes: Vec::new(), note: None }), (7, SearchEvent::Done { gen: 1, total: 0, version: 0 })]);
}

#[test]
fn portable_search_failures_are_terminal_and_versioned() {
    let (me, rx) = unbounded();
    let (out, events) = unbounded();
    let mut w = Worker::<crate::P>::new(rx, me, out, Arc::new(|| {}), || 0, tag_cell(&[]));
    for portable in [false, true] {
        w.portable = portable;
        w.request(7, window_search(2), SearchRequest::Query { gen: 2, text: "portable-tag:travel".into(), conditions: Vec::new(), sort: SearchSort::default(), scope: SearchScope::All, paths: Default::default() });
        assert!(matches!(events.try_iter().collect::<Vec<_>>().as_slice(), [(7, SearchEvent::QueryError { gen: 2, .. })]));
    }
}

#[test]
fn unix_tag_scope_respects_case_and_literal_backslashes() {
    let (me, rx) = unbounded();
    let (out, events) = unbounded();
    let cell = tag_cell(&["/Foo/sub/a", "/foo/b", r"/Foo\other/c", "/Foobar/d"]);
    let mut w = Worker::<crate::P>::new(rx, me, out, Arc::new(|| {}), || 0, cell);
    let scope = SearchScope::Walk(flit_core::Location::parse("/Foo").unwrap());
    w.request(1, window_search(1), SearchRequest::Query { gen: 1, text: "tag:".into(), conditions: Vec::new(), sort: SearchSort::default(), scope, paths: Default::default() });
    assert!(matches!(events.try_recv(), Ok((1, SearchEvent::Done { total: 1, .. }))));
}

#[test]
fn folder_sizes_from_the_index_are_checked_before_use() {
    use flit_core::ui::space_map::Report;
    let mut entries = EntryBatch::default();
    entries.push(b"docs", Meta { attrs: flit_core::attr::DIR, ..Default::default() });
    entries.push(b"a.TXT", Meta { size: 5000, ..Default::default() });
    let mut sizes = Sizes::default();
    assert!(sizes.add(&entries, &[0, 1], true));
    let mut report = Report::new();
    report.apply(sizes.batch);
    let total = report.totals(0);
    assert_eq!((total.bytes, total.disk, total.files), (5000, 8192, 1));
    assert_eq!(report.extension(report.item(2).kind), "txt");
    for parents in [&[0u32, 2][..], &[0, 9], &[0], &[1, 0]] {
        assert!(!Sizes::default().add(&entries, parents, true), "{parents:?}");
    }
    entries.push(br"..\evil", Meta::default());
    assert!(!Sizes::default().add(&entries, &[0, 1, 0], true));
}

#[test]
fn a_finished_index_in_flit_gives_the_first_picture_of_a_folder() {
    use flit_core::ui::space_map::Report;
    use flit_search::index::{IndexRecord, IndexSink, VolumeIndex};
    let index = SharedIndex::new();
    let mut v = VolumeIndex::new("C:", br"C:\", b'\\');
    for (id, parent, name, size, attrs) in [(5u64, 5u64, &b"."[..], 0u64, flit_core::attr::DIR), (6, 5, b"Work", 0, flit_core::attr::DIR), (7, 6, b"plan.txt", 10, 0)] {
        v.upsert(&IndexRecord { id, parent, name, size, modified: 0, attrs });
    }
    v.commit();
    index.write().volumes.push(v);
    let path = FsPath::parse(r"C:\Work").unwrap();
    assert!(indexed_sizes(&index, &path, &OpCtl::new(None)).is_none());
    index.set_volume(VolumeInfo { id: "C:".into(), label: String::new(), file_system: "NTFS".into(), files: 2, state: VolumeState::Ready });
    let mut report = Report::new();
    report.apply(indexed_sizes(&index, &path, &OpCtl::new(None)).unwrap());
    assert_eq!((report.totals(0).bytes, report.name(1)), (10, &b"plan.txt"[..]));
    let stopped = OpCtl::new(None);
    stopped.cancel();
    assert!(indexed_sizes(&index, &path, &stopped).is_none());
}
