use super::*;
use crossbeam_channel::{unbounded, Receiver, Sender};
use flit_core::attr;
use flit_proto::transport::{encode, handshake, read_frame};
use flit_search::index::{IndexRecord, IndexSink, VolumeIndex};
use flit_search::proto::{Sort, SortKey};
use std::io::{self, Write};
use std::time::Instant;

struct MemPipe {
    rx: Receiver<Vec<u8>>,
    tx: Sender<Vec<u8>>,
    pending: Vec<u8>,
    timeout: Option<Duration>,
    interrupt: (Sender<()>, Receiver<()>),
}

impl MemPipe {
    fn new(rx: Receiver<Vec<u8>>, tx: Sender<Vec<u8>>) -> Self {
        Self { rx, tx, pending: Vec::new(), timeout: None, interrupt: bounded(1) }
    }
}

impl Read for MemPipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pending.is_empty() {
            let timeout = self.timeout.map_or_else(crossbeam_channel::never, crossbeam_channel::after);
            crossbeam_channel::select_biased! {
                recv(self.interrupt.1) -> _ => return Ok(0),
                recv(self.rx) -> result => self.pending = result.unwrap_or_default(),
                recv(timeout) -> _ => return Err(io::ErrorKind::TimedOut.into()),
            }
        }
        let n = buf.len().min(self.pending.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }
}

impl Write for MemPipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tx.send(buf.to_vec()).map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Duplex for MemPipe {
    fn try_clone(&self) -> io::Result<Self> {
        Ok(Self { rx: self.rx.clone(), tx: self.tx.clone(), pending: Vec::new(), timeout: self.timeout, interrupt: self.interrupt.clone() })
    }
    fn disconnect_client(&self) -> io::Result<()> {
        let _ = self.interrupt.0.try_send(());
        Ok(())
    }
    fn set_read_timeout(&mut self, timeout: Option<Duration>) {
        self.timeout = timeout;
    }
}

fn pair() -> (MemPipe, MemPipe) {
    let (a_tx, a_rx) = unbounded();
    let (b_tx, b_rx) = unbounded();
    (MemPipe::new(a_rx, b_tx), MemPipe::new(b_rx, a_tx))
}

fn shared() -> Arc<SharedIndex> {
    let s = SharedIndex::new();
    let mut v = VolumeIndex::new("C:", br"C:\", b'\\');
    v.upsert(&IndexRecord { id: 5, parent: 5, name: b".", size: 0, modified: 0, attrs: attr::DIR });
    for k in 0..10u64 {
        let name = format!("report{k}.txt");
        v.upsert(&IndexRecord { id: 100 + k, parent: 5, name: name.as_bytes(), size: k, modified: 0, attrs: 0 });
    }
    v.commit();
    let mut e = s.write();
    e.volumes.push(v);
    e.version = 1;
    drop(e);
    s
}

fn start() -> (MemPipe, std::thread::JoinHandle<Result<(), ProtoError>>) {
    let (client, server) = pair();
    let sh = shared();
    (client, std::thread::spawn(move || serve(server, sh, || 0)))
}

const SORT: Sort = Sort { key: SortKey::Name, descending: false };

#[test]
fn query_and_rows_round_trip() {
    let (mut c, server) = start();
    handshake(&mut c, &Hello::new(Protocol::Index, VERSION)).unwrap();
    write_frame(&mut c, &Message::Query { gen: 1, text: r"regex:^report\d\.txt$".into(), conditions: vec!["ext:txt".into()], sort: SORT, paths: Default::default() }).unwrap();
    let mut buf = Vec::new();
    let mut next = || read_frame::<_, Message>(&mut c, &mut buf).unwrap();
    let mut got = next();
    while matches!(got, Message::IndexStatus { .. }) {
        got = next();
    }
    assert_eq!(got, Message::QueryDone { gen: 1, total: 10, version: 1 });
    assert!(matches!(next(), Message::Rows { gen: 1, from: 0, entries, .. } if entries.len() == 10));
    write_frame(&mut c, &Message::GetRows { gen: 1, from: 8, to: 20 }).unwrap();
    let mut got = read_frame::<_, Message>(&mut c, &mut buf).unwrap();
    while matches!(got, Message::IndexStatus { .. }) {
        got = read_frame::<_, Message>(&mut c, &mut buf).unwrap();
    }
    let Message::Rows { from: 8, entries, dirs, .. } = got else { panic!("{got:?}") };
    assert_eq!(entries.len(), 2);
    assert_eq!(dirs[1], br"C:\".to_vec());
    drop(c);
    assert!(server.join().unwrap().is_ok());
}

#[test]
fn version_mismatch_is_reported_to_both_sides() {
    let (mut c, server) = start();
    let err = handshake(&mut c, &Hello::new(Protocol::Index, VERSION + 1)).unwrap_err();
    assert!(matches!(err, ProtoError::VersionMismatch { theirs, .. } if theirs == VERSION));
    assert!(matches!(server.join().unwrap(), Err(ProtoError::VersionMismatch { .. })));
}

fn after_hello(bytes: &[u8]) -> Result<(), ProtoError> {
    let (mut c, server) = start();
    handshake(&mut c, &Hello::new(Protocol::Index, VERSION)).unwrap();
    c.write_all(bytes).unwrap();
    let r = server.join().unwrap();
    drop(c);
    r
}

#[test]
fn hostile_frames_drop_the_connection() {
    assert!(matches!(after_hello(&((MAX_REQUEST + 1) as u32).to_le_bytes()), Err(ProtoError::TooLarge(_))));
    assert!(matches!(after_hello(&[3, 0, 0, 0, 0xFF, 0xFF, 0xFF]), Err(ProtoError::Decode(_))));
    let mut bad = Vec::new();
    encode(&Message::QueryDone { gen: 1, total: 5, version: 0 }, &mut bad).unwrap();
    assert!(matches!(after_hello(&bad), Err(ProtoError::Invalid(_))));
    let started = Instant::now();
    assert!(matches!(after_hello(&[200, 0, 0, 0, 1]), Err(ProtoError::Io(e)) if e.kind() == io::ErrorKind::TimedOut), "a stalled frame times out");
    assert!(started.elapsed() < READ_TIMEOUT * 3);
}

#[test]
fn silent_and_foreign_clients_are_rejected() {
    let (c, server) = start();
    let started = Instant::now();
    assert!(matches!(server.join().unwrap(), Err(ProtoError::Io(_))));
    assert!(started.elapsed() >= READ_TIMEOUT - Duration::from_millis(100));
    drop(c);
    let (mut c, server) = start();
    c.write_all(b"\x05\x00\x00\x00hello").unwrap();
    assert!(matches!(server.join().unwrap(), Err(ProtoError::NotFlit)));
}

#[test]
fn a_client_that_stops_reading_cannot_grow_the_request_queue() {
    let (to_server, server_rx) = unbounded();
    let (server_tx, client_rx) = crossbeam_channel::bounded(1);
    let mut c = MemPipe::new(client_rx, to_server);
    let server = MemPipe::new(server_rx, server_tx);
    let sh = shared();
    let handle = std::thread::spawn(move || serve(server, sh, || 0));
    handshake(&mut c, &Hello::new(Protocol::Index, VERSION)).unwrap();
    write_frame(&mut c, &Message::Query { gen: 1, text: "report".into(), conditions: Vec::new(), sort: SORT, paths: Default::default() }).unwrap();
    const FLOOD: usize = 200;
    for _ in 0..FLOOD {
        write_frame(&mut c, &Message::GetRows { gen: 1, from: 0, to: 10 }).unwrap();
    }
    std::thread::sleep(Duration::from_millis(500));
    let unread = c.tx.len();
    assert!(unread >= FLOOD - MAX_QUEUED - 2, "the server consumed {} requests it cannot answer", FLOOD - unread);
    drop(c);
    let _ = handle.join().unwrap();
}

#[test]
fn a_broken_reply_stream_releases_the_session_without_another_request() {
    let (mut client, server) = pair();
    let index = shared();
    let held = Arc::downgrade(&index);
    let task = std::thread::spawn(move || serve(server, index, || 0));
    handshake(&mut client, &Hello::new(Protocol::Index, VERSION)).unwrap();
    client.rx = unbounded().1;
    write_frame(&mut client, &Message::Query { gen: 1, text: "report".into(), conditions: Vec::new(), sort: SORT, paths: Default::default() }).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !task.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(task.is_finished(), "serve must stop while the request stream is still open");
    let result = task.join().unwrap();
    assert_eq!(held.strong_count(), 0);
    drop(client);
    assert!(matches!(result, Err(ProtoError::Io(e)) if e.kind() == io::ErrorKind::BrokenPipe));
}

#[test]
fn a_closed_search_keeps_the_connection_and_stops_answering() {
    let (mut client, server) = pair();
    let index = shared();
    let task = std::thread::spawn({
        let index = index.clone();
        move || serve(server, index, || 0)
    });
    handshake(&mut client, &Hello::new(Protocol::Index, VERSION)).unwrap();
    client.set_read_timeout(Some(Duration::from_secs(10)));
    let query = |gen| Message::Query { gen, text: "report".into(), conditions: Vec::new(), sort: SORT, paths: Default::default() };
    let mut buf = Vec::new();
    write_frame(&mut client, &query(1)).unwrap();
    while !matches!(read_frame::<_, Message>(&mut client, &mut buf).unwrap(), Message::Rows { gen: 1, .. }) {}
    write_frame(&mut client, &Message::Close).unwrap();
    std::thread::sleep(TICK * 2);
    index.write().version += 1;
    std::thread::sleep(Duration::from_millis(1500));
    write_frame(&mut client, &query(2)).unwrap();
    assert!(matches!(read_frame::<_, Message>(&mut client, &mut buf).unwrap(), Message::QueryDone { gen: 2, total: 10, version: 2 }), "nothing arrives for the closed query");
    while !matches!(read_frame::<_, Message>(&mut client, &mut buf).unwrap(), Message::Rows { gen: 2, .. }) {}
    drop(client);
    assert!(task.join().unwrap().is_ok());
}

#[test]
fn folder_sizes_are_served_only_from_a_finished_index() {
    for ready in [true, false] {
        let (mut client, server) = pair();
        let index = shared();
        if ready {
            index.set_volume(flit_search::proto::VolumeInfo { id: "C:".into(), label: String::new(), file_system: "NTFS".into(), files: 10, state: flit_search::proto::VolumeState::Ready });
        }
        let task = std::thread::spawn(move || serve(server, index, || 0));
        handshake(&mut client, &Hello::new(Protocol::Index, VERSION)).unwrap();
        client.set_read_timeout(Some(Duration::from_secs(10)));
        write_frame(&mut client, &Message::GetSizes { path: flit_core::FsPath::parse(r"C:\").unwrap() }).unwrap();
        let mut buf = Vec::new();
        let mut files = 0;
        let found = loop {
            match read_frame::<_, Message>(&mut client, &mut buf).unwrap() {
                Message::Sizes { entries, parents } => {
                    assert_eq!(parents, vec![0; entries.len()]);
                    files += entries.len();
                }
                Message::SizesDone { found } => break found,
                _ => {}
            }
        };
        assert_eq!((found, files), (ready, if ready { 10 } else { 0 }));
        drop(client);
        assert!(task.join().unwrap().is_ok());
    }
}
