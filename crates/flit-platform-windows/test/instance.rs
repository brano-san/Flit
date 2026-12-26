use super::*;
use std::io::Write;
use flit_proto::instance::{VERSION, MAX_FRAME};
use flit_proto::transport::{Hello, Protocol, read_hello};
use flit_core::open::parse_args;
use std::sync::{Arc, Mutex};
use windows::Win32::System::Pipes::CreatePipe;

fn test_pipe(tag: &str) -> Vec<u16> {
    format!(r"\\.\pipe\flit-test-{tag}-{}", std::process::id()).encode_utf16().chain(Some(0)).collect()
}

fn start_server(pipe: &[u16]) -> crossbeam_channel::Receiver<Open> {
    let (tx, rx) = crossbeam_channel::unbounded();
    let sink: OpenSink = Arc::new(Mutex::new(Some(tx)));
    let pipe = pipe.to_vec();
    std::thread::spawn(move || listen_loop(pipe, sink, Arc::new(|| {})));
    rx
}

#[test]
fn deadline_reader_times_out_then_reads_what_arrived() {
    let (mut r, mut w) = (HANDLE::default(), HANDLE::default());
    unsafe { CreatePipe(&mut r, &mut w, None, 0) }.unwrap();
    let (r, mut w) = unsafe { (File::from_raw_handle(r.0), File::from_raw_handle(w.0)) };
    let started = Instant::now();
    let mut byte = [0u8; 1];
    let e = Deadline { pipe: &r, until: Instant::now() + Duration::from_millis(50) }.read(&mut byte).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(1));
    w.write_all(b"abc").unwrap();
    let mut buf = [0u8; 8];
    let n = Deadline::new(&r).read(&mut buf).unwrap();
    assert_eq!(&buf[..n], b"abc");
    drop(w);
    assert!(Deadline::new(&r).read(&mut buf).is_err());
}

#[test]
fn forwards_open_to_the_listener() {
    let pipe = test_pipe("forward");
    let rx = start_server(&pipe);
    let open = parse_args(&[b"--new-window".to_vec(), b"C:\\Windows".to_vec()], None);
    let deadline = Instant::now() + Duration::from_secs(3);
    while !matches!(ask(&pipe, &Request::Open(open.clone())), Answer::Reply(Reply::Accepted)) {
        assert!(Instant::now() < deadline, "listener never came up");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(rx.recv_timeout(Duration::from_secs(1)).unwrap(), open);
}

#[test]
fn a_start_during_the_exit_of_the_primary_becomes_the_primary() {
    let (pipe, mutex) = (test_pipe("exiting"), format!(r"Local\flit-test-exiting-{}", std::process::id()).encode_utf16().chain(Some(0)).collect::<Vec<u16>>());
    let exiting = claim(&mutex).unwrap().unwrap().0 as usize;
    let (server, sink): (_, OpenSink) = (pipe.clone(), Arc::new(Mutex::new(None)));
    std::thread::spawn(move || listen_loop(server, sink, Arc::new(|| {})));
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        unsafe { CloseHandle(HANDLE(exiting as _)) }.unwrap();
    });
    let open = Request::Open(Open::default());
    assert!(matches!(PipeInstance::acquire_named(&mutex, pipe, &open), Instance::Primary(_)));
}

fn raw_frame(r: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut len = [0; 4];
    r.read_exact(&mut len)?;
    let mut payload = vec![0; u32::from_le_bytes(len) as usize];
    r.read_exact(&mut payload)?;
    Ok(payload)
}

const OPEN: u8 = 0;
const ACCEPTED: [u8; 1] = [0];
const EXITING: [u8; 1] = [1];

fn start_old_server(pipe: &[u16], clients: usize) -> std::thread::JoinHandle<Vec<Vec<u8>>> {
    let pipe = pipe.to_vec();
    std::thread::spawn(move || {
        (0..clients)
            .map(|_| {
                let h = unsafe { CreateNamedPipeW(PCWSTR(pipe.as_ptr()), PIPE_ACCESS_DUPLEX, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT, PIPE_UNLIMITED_INSTANCES, 64 * 1024, 64 * 1024, 0, None) };
                assert!(!h.is_invalid());
                let _ = unsafe { ConnectNamedPipe(h, None) };
                let f = unsafe { File::from_raw_handle(h.0) };
                let ours = Hello::new(Protocol::Instance, 3);
                read_hello(&mut Deadline::new(&f), &ours).unwrap();
                flit_proto::transport::write_frame(&mut &f, &ours).unwrap();
                let request = raw_frame(&mut Deadline::new(&f)).unwrap();
                if request[0] == OPEN {
                    (&f).write_all(&[1, 0, 0, 0, ACCEPTED[0]]).unwrap();
                    let _ = (&f).read(&mut [0; 1]);
                }
                request
            })
            .collect()
    })
}

#[test]
fn a_new_start_works_with_a_running_older_flit() {
    let (pipe, mutex) = (test_pipe("older-server"), format!(r"Local\flit-test-older-server-{}", std::process::id()).encode_utf16().chain(Some(0)).collect::<Vec<u16>>());
    let running = claim(&mutex).unwrap().unwrap();
    let server = start_old_server(&pipe, 2);
    let open = Request::Open(Open { paths: vec![br"C:\Windows".to_vec()], ..Default::default() });
    let started = Instant::now();
    assert!(matches!(PipeInstance::acquire_named(&mutex, pipe.clone(), &open), Instance::Forwarded));
    assert!(matches!(PipeInstance::acquire_named(&mutex, pipe, &Request::Probe), Instance::Forwarded), "a start in the background leaves the older Flit alone");
    assert!(started.elapsed() < READ_TIMEOUT, "{:?}", started.elapsed());
    let requests = server.join().unwrap();
    assert!(requests[0].windows(10).any(|w| w == br"C:\Windows"));
    unsafe { CloseHandle(running) }.unwrap();
}

#[test]
fn an_older_start_works_with_a_running_new_flit() {
    let ask = |pipe: &[u16]| {
        let f = connect(pipe).unwrap();
        let mut request = Vec::new();
        instance::write_request(&mut request, &Request::Open(Open::default())).unwrap();
        (&f).write_all(&request).unwrap();
        read_hello(&mut Deadline::new(&f), &Hello::new(Protocol::Instance, 3)).unwrap();
        raw_frame(&mut Deadline::new(&f)).unwrap()
    };
    let running = test_pipe("older-client");
    let rx = start_server(&running);
    assert_eq!(ask(&running), ACCEPTED);
    assert_eq!(rx.recv_timeout(Duration::from_secs(1)).unwrap(), Open::default());
    let (exiting, sink): (_, OpenSink) = (test_pipe("older-client-exit"), Arc::new(Mutex::new(None)));
    let server = exiting.clone();
    std::thread::spawn(move || listen_loop(server, sink, Arc::new(|| {})));
    assert_eq!(ask(&exiting), EXITING, "an unknown answer at once makes the older start open its own window");
}

#[test]
fn silent_and_oversized_clients_are_dropped() {
    let pipe = test_pipe("silent");
    let rx = start_server(&pipe);
    let started = Instant::now();
    let silent: Vec<File> = (0..MAX_CLIENTS).map(|_| connect(&pipe).unwrap()).collect();
    let extra = unsafe { CreateFileW(PCWSTR(pipe.as_ptr()), (GENERIC_READ | GENERIC_WRITE).0, FILE_SHARE_NONE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) };
    assert_eq!(extra.unwrap_err().code(), ERROR_PIPE_BUSY.to_hresult(), "client cap");
    let mut server_hello = Vec::new();
    (&silent[0]).read_to_end(&mut server_hello).unwrap();
    let waited = started.elapsed();
    assert!(!server_hello.is_empty());
    assert!(waited >= READ_TIMEOUT - Duration::from_millis(200) && waited < READ_TIMEOUT * 3, "{waited:?}");
    drop(silent);
    let mut byte = [0u8; 1];
    let mut big = connect(&pipe).unwrap();
    let mut out = Vec::new();
    flit_proto::transport::encode(&Hello::new(Protocol::Instance, VERSION), &mut out).unwrap();
    out.extend(((MAX_FRAME + 1) as u32).to_le_bytes());
    big.write_all(&out).unwrap();
    let theirs = read_hello(&mut Deadline::new(&big), &Hello::new(Protocol::Instance, VERSION));
    assert!(theirs.is_ok());
    assert!(!matches!(big.read(&mut byte), Ok(1)));
    assert!(rx.try_recv().is_err());
}
