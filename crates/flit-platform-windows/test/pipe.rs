use super::*;

fn test_pipe(tag: &str) -> String {
    format!(r"\\.\pipe\flit-test-index-{tag}-{}", std::process::id())
}

fn echo_server(name: &str, max: usize) {
    let name = name.to_owned();
    std::thread::spawn(move || {
        let on_client: OnClient<PipeConn> = Arc::new(|mut c: PipeConn| {
            let mut buf = [0u8; 64];
            while let Ok(n) = c.read(&mut buf) {
                if n == 0 || c.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
        });
        let _ = listen_at(&name, max, on_client);
    });
}

fn connect_retrying(name: &str) -> PipeConn {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match connect_to(name) {
            Ok(c) => return c,
            Err(e) => assert!(Instant::now() < deadline, "server never came up: {e}"),
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn dacl_depends_on_who_runs_the_service() {
    assert_eq!(dacl_for(SYSTEM_SID), "D:P(A;;GA;;;SY)(A;;0x12008b;;;IU)");
    assert_eq!(dacl_for("S-1-5-21-1-2-3-1001"), "D:P(A;;GA;;;S-1-5-21-1-2-3-1001)");
}

#[test]
fn round_trip_timeouts_and_concurrent_read_write() {
    let name = test_pipe("echo");
    echo_server(&name, 2);
    let mut c = connect_retrying(&name);
    assert_eq!(c.peer_sid(), user_sid().as_deref(), "console server runs as this user");
    c.write_all(b"hello").unwrap();
    let mut got = [0u8; 5];
    c.read_exact(&mut got).unwrap();
    assert_eq!(&got, b"hello");
    c.set_read_timeout(Some(Duration::from_millis(50)));
    let started = Instant::now();
    assert_eq!(c.read(&mut got).unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(2));
    let mut reader = c.try_clone().unwrap();
    reader.set_read_timeout(None);
    let pending = std::thread::spawn(move || {
        let mut b = [0u8; 3];
        reader.read_exact(&mut b).map(|()| b)
    });
    std::thread::sleep(Duration::from_millis(50));
    c.write_all(b"abc").unwrap();
    assert_eq!(&pending.join().unwrap().unwrap(), b"abc", "a blocked read does not block writes on the same pipe");
}

#[test]
fn client_cap_and_missing_service() {
    let name = test_pipe("cap");
    echo_server(&name, 1);
    let first = connect_retrying(&name);
    let started = Instant::now();
    assert!(connect_to(&name).is_err(), "only one client at a time");
    assert!(started.elapsed() < Duration::from_secs(4));
    drop(first);
    let deadline = Instant::now() + Duration::from_secs(5);
    while connect_to(&name).is_err() {
        assert!(Instant::now() < deadline, "slot was not freed");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(connect_to(&test_pipe("nobody")).is_err());
}

#[test]
fn the_writer_can_interrupt_an_idle_index_connection() {
    let name = test_pipe("disconnect");
    let handle = unsafe { CreateNamedPipeW(PCWSTR(wide(&name).as_ptr()), PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_REJECT_REMOTE_CLIENTS, 1, PIPE_BUFFER, PIPE_BUFFER, 0, None) };
    assert!(!handle.is_invalid());
    let mut conn = PipeConn::new(unsafe { OwnedHandle::from_raw_handle(handle.0) }, None).unwrap();
    let _client = connect_to(&name).unwrap();
    assert!(accept(handle));
    let writer = conn.try_clone().unwrap();
    conn.set_read_timeout(Some(Duration::from_secs(5)));
    let reader = std::thread::spawn(move || conn.read(&mut [0]));
    writer.disconnect_client().unwrap();
    let result = reader.join().unwrap();
    assert!(matches!(result, Ok(0)) || result.is_err_and(|e| e.kind() != io::ErrorKind::TimedOut));
}

#[test]
fn a_completed_byte_wins_the_timeout_race_and_only_an_abort_times_out() {
    let aborted = || Err(ERROR_OPERATION_ABORTED.to_hresult().into());
    assert_eq!(completion(Ok(()), 1, WAIT_TIMEOUT, None).unwrap(), 1);
    assert_eq!(completion(aborted(), 0, WAIT_TIMEOUT, None).unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert_eq!(completion(Err(ERROR_BROKEN_PIPE.to_hresult().into()), 0, WAIT_TIMEOUT, None).unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    assert_eq!(completion(aborted(), 0, WAIT_FAILED, Some(io::Error::from_raw_os_error(6))).unwrap_err().raw_os_error(), Some(6));
}
