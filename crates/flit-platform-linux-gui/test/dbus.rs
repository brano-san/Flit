use crate::skip::skip;
use super::*;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::window::STARTUP_TOKEN_USERS;

#[test]
fn methods_turn_uris_into_folders_or_selections() {
    let uris = [b"file:///home/u/a%20b".to_vec(), b"sftp://host/x".to_vec()];
    let folders = request("ShowFolders", &uris).unwrap();
    assert_eq!((folders.paths, folders.select.len(), folders.target, folders.properties), (vec![b"/home/u/a b".to_vec(), b"sftp://host/x".to_vec()], 0, OpenTarget::NewTab, false));
    let items = request("ShowItems", &[b"file:///etc/hosts".to_vec()]).unwrap();
    assert_eq!((items.paths.len(), items.select, items.properties), (0, vec![b"/etc/hosts".to_vec()], false));
    let props = request("ShowItemProperties", &[b"file:///etc".to_vec()]).unwrap();
    assert_eq!((props.paths.len(), props.select, props.properties), (0, vec![b"/etc".to_vec()], true));
    assert!(request("Other", &[b"file:///etc".to_vec()]).is_none());
    assert!(request("ShowFolders", &[b"http://h/".to_vec()]).is_none());
    assert_eq!(request("ShowFolders", &[b"smb://nas/share".to_vec()]).unwrap().paths, vec![b"smb://nas/share".to_vec()]);
}

fn private_bus() -> Option<(Child, String)> {
    let mut daemon = Command::new("dbus-daemon").args(["--session", "--nofork", "--print-address=1"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut address = String::new();
    BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
    Some((daemon, address.trim().to_owned()))
}

fn serving(address: &str) -> (crossbeam_channel::Receiver<Open>, bool) {
    let (tx, rx) = crossbeam_channel::unbounded();
    (rx, serving_sink(address, Arc::new(Mutex::new(Some(tx)))))
}

fn serving_sink(address: &str, sink: OpenSink) -> bool {
    let (ready_tx, ready_rx) = crossbeam_channel::bounded(1);
    let bus = address.to_owned();
    std::thread::spawn(move || serve(&bus, sink, Arc::new(|| {}), move |ok| ready_tx.send(ok).unwrap()));
    ready_rx.recv_timeout(Duration::from_secs(5)).unwrap()
}

fn call(address: &str, method: &str, uri: &str, startup_id: &str) -> std::process::Output {
    Command::new("dbus-send")
        .args([&format!("--bus={address}"), "--print-reply", "--dest=org.freedesktop.FileManager1", "/org/freedesktop/FileManager1", &format!("org.freedesktop.FileManager1.{method}"), &format!("array:string:{uri}"), &format!("string:{startup_id}")])
        .output()
        .unwrap()
}

#[test]
fn a_private_session_bus_delivers_show_items_to_the_open_sink() {
    let Some((mut daemon, address)) = private_bus() else { return skip("dbus-daemon is missing") };
    let _serial = STARTUP_TOKEN_USERS.lock().unwrap_or_else(|e| e.into_inner());
    let (rx, ok) = serving(&address);
    if !ok {
        let _ = daemon.kill();
    }
    assert!(ok, "the name was not acquired on the private bus");
    let out = call(&address, "ShowItems", "file:///tmp/x%20y.txt", "flit-test_TIME42");
    let open = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let token = crate::window::take_startup_token();
    let props = call(&address, "ShowItemProperties", "file:///tmp/z", "");
    let shown = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let no_token = crate::window::take_startup_token();
    let _ = daemon.kill();
    assert!(out.status.success() && props.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(open.select, [b"/tmp/x y.txt".to_vec()]);
    assert_eq!(token.as_deref(), Some("flit-test_TIME42"));
    assert_eq!((shown.select, shown.properties, no_token), (vec![b"/tmp/z".to_vec()], true, None));
}

#[test]
fn an_exiting_flit_refuses_show_items_so_the_caller_can_fall_back() {
    let Some((mut daemon, address)) = private_bus() else { return skip("dbus-daemon is missing") };
    let _serial = STARTUP_TOKEN_USERS.lock().unwrap_or_else(|e| e.into_inner());
    let ok = serving_sink(&address, OpenSink::default());
    let out = ok.then(|| call(&address, "ShowItems", "file:///tmp/x", ""));
    crate::window::take_startup_token();
    let _ = daemon.kill();
    let out = out.expect("the name was not acquired on the private bus");
    assert!(!out.status.success());
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(error.contains("org.freedesktop.DBus.Error.Failed") && error.contains("Flit is exiting"), "{error}");
}

fn names_owner(address: &str) -> String {
    let out = Command::new("dbus-send").args([&format!("--bus={address}"), "--print-reply=literal", "--dest=org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus.GetNameOwner", "string:org.freedesktop.FileManager1"]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn a_name_held_by_another_file_manager_is_left_alone() {
    let Some((mut daemon, address)) = private_bus() else { return skip("dbus-daemon is missing") };
    let Some(api) = load() else {
        let _ = daemon.kill();
        return skip("libdbus is missing");
    };
    let addr = CString::new(address.clone()).unwrap();
    let other = unsafe {
        let mut err = Error::new();
        (api.error_init)(&mut err);
        let conn = (api.open_private)(addr.as_ptr(), &mut err);
        assert!(!conn.is_null() && (api.register)(conn, &mut err) != 0);
        const ALLOW_REPLACEMENT: u32 = 1;
        assert_eq!((api.request_name)(conn, NAME.as_ptr(), ALLOW_REPLACEMENT, &mut err), PRIMARY_OWNER);
        conn
    };
    let owner = names_owner(&address);
    let (_rx, ok) = serving(&address);
    let still = names_owner(&address);
    let queued = Command::new("dbus-send").args([&format!("--bus={address}"), "--print-reply=literal", "--dest=org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus.ListQueuedOwners", "string:org.freedesktop.FileManager1"]).output().unwrap();
    unsafe {
        (api.close)(other);
        (api.release)(other);
    }
    let _ = daemon.kill();
    assert!(!ok, "Flit took a name another file manager holds");
    assert!(!owner.is_empty() && owner == still, "{owner} -> {still}");
    let queue = String::from_utf8_lossy(&queued.stdout);
    assert_eq!(queue.split_whitespace().filter(|w| w.starts_with(':')).count(), 1, "{queue}");
}

#[test]
fn a_call_queued_by_bus_activation_is_answered() {
    let dir = crate::temp::Temp::new("dbus-activation");
    let services = dir.path().join("services");
    std::fs::create_dir_all(&services).unwrap();
    std::fs::write(services.join("org.freedesktop.FileManager1.service"), "[D-BUS Service]\nName=org.freedesktop.FileManager1\nExec=/bin/sleep 30\n").unwrap();
    let config = dir.path().join("bus.conf");
    std::fs::write(&config, format!("<busconfig><include>/usr/share/dbus-1/session.conf</include><servicedir>{}</servicedir></busconfig>", services.display())).unwrap();
    let Ok(mut daemon) = Command::new("dbus-daemon").arg(format!("--config-file={}", config.display())).args(["--nofork", "--print-address=1"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else { return skip("dbus-daemon is missing") };
    let mut address = String::new();
    BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
    let address = address.trim().to_owned();
    let _serial = STARTUP_TOKEN_USERS.lock().unwrap_or_else(|e| e.into_inner());
    let send = Command::new("dbus-send")
        .args([&format!("--bus={address}"), "--print-reply", "--reply-timeout=5000", "--dest=org.freedesktop.FileManager1", "/org/freedesktop/FileManager1", "org.freedesktop.FileManager1.ShowFolders", "array:string:file:///srv", "string:"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let (tx, rx) = crossbeam_channel::unbounded();
    let sink: OpenSink = Arc::new(Mutex::new(Some(tx)));
    let bus = address.clone();
    std::thread::spawn(move || serve(&bus, sink, Arc::new(|| {}), |_| {}));
    let open = rx.recv_timeout(Duration::from_secs(5));
    let out = send.wait_with_output().unwrap();
    let _ = daemon.kill();
    assert_eq!(open.unwrap().paths, [b"/srv".to_vec()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn launcher_values_bound_progress_and_hide_finished_operations() {
    for (input, expected) in [(Some(0), (0.0, true)), (Some(37), (0.37, true)), (Some(100), (1.0, true)), (Some(250), (1.0, true)), (None, (0.0, false))] {
        assert_eq!(launcher_values(input), expected);
    }
}

#[test]
fn launcher_worker_sends_only_the_latest_queued_progress() {
    let (tx, rx) = crossbeam_channel::unbounded();
    for percent in 0..50 {
        tx.send(Some(percent)).unwrap();
    }
    drop(tx);
    let mut sent = Vec::new();
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                launcher_updates(rx, |value| {
                    sent.push(value);
                    true
                })
            })
            .join()
            .unwrap();
    });
    assert_eq!(sent, [(0.49, true)]);
}

#[test]
fn launcher_worker_does_not_redisplay_progress_after_a_queued_hide() {
    let (tx, rx) = crossbeam_channel::unbounded();
    for percent in 0..50 {
        tx.send(Some(percent)).unwrap();
    }
    tx.send(None).unwrap();
    drop(tx);
    let mut sent = Vec::new();
    launcher_updates(rx, |value| {
        sent.push(value);
        true
    });
    assert_eq!(sent, [(0.0, false)]);
}

#[test]
fn launcher_worker_stops_after_a_failed_send_without_retrying() {
    let (tx, rx) = crossbeam_channel::unbounded();
    tx.send(Some(37)).unwrap();
    let mut sent = Vec::new();
    launcher_updates(rx, |value| {
        sent.push(value);
        if sent.len() == 1 {
            tx.send(Some(100)).unwrap();
        }
        false
    });
    assert_eq!(sent, [(0.37, true)]);
}

#[test]
fn launcher_signal_has_the_desktop_identity_and_typed_progress_properties() {
    use crate::atspi::{args, Arg};
    let api = load().expect("libdbus is needed for message serialization");
    for (percent, visible, progress) in [(Some(37), 1, 0.37), (None, 0, 0.0)] {
        let message = launcher_signal(api, launcher_values(percent)).unwrap();
        let msg = message.raw.as_ptr();
        unsafe {
            assert_eq!(text((api.path)(msg)), format!("/com/canonical/unity/launcherentry/{}", std::process::id()));
            assert_eq!(text((api.interface)(msg)), "com.canonical.Unity.LauncherEntry");
            assert_eq!(text((api.member)(msg)), "Update");
            let values = args(api, msg);
            assert_eq!(values, vec![Arg::S("application://flit.desktop".into()), Arg::L(vec![Arg::L(vec![Arg::S("progress".into()), Arg::L(vec![Arg::D(progress)])]), Arg::L(vec![Arg::S("progress-visible".into()), Arg::L(vec![Arg::I(visible)])])])]);
        }
    }
}

#[test]
#[ignore]
fn launcher_emits_progress_on_an_isolated_session_bus() {
    assert_eq!(std::env::var("FLIT_LAUNCHER_LIVE_TEST").as_deref(), Ok("1"));
    std::env::set_var("DBUS_SESSION_BUS_ADDRESS", std::env::var("FLIT_LAUNCHER_TEST_ADDRESS").expect("isolated test bus address"));
    for percent in [Some(37), Some(100), None] {
        crate::shell::launcher_progress(percent);
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn dbus_uses_the_same_initialized_api_for_all_callers() {
    let first = load().expect("libdbus is needed for message serialization");
    let second = std::thread::spawn(|| load().unwrap()).join().unwrap();
    assert!(std::ptr::eq(first, second));
}

#[test]
fn failed_writes_discard_the_message_and_abandon_only_unfinished_containers() {
    use crate::atspi::V;
    use std::cell::{Cell, RefCell};

    thread_local! {
        static FAIL: Cell<usize> = const { Cell::new(0) };
        static TRACE: RefCell<String> = const { RefCell::new(String::new()) };
    }

    fn step(op: char) -> u32 {
        TRACE.with_borrow_mut(|trace| {
            trace.push(op);
            u32::from(trace.len() != FAIL.get())
        })
    }

    unsafe extern "C" fn open(_: *mut Iter, _: c_int, _: *const c_char, _: *mut Iter) -> u32 {
        step('o')
    }
    unsafe extern "C" fn close(_: *mut Iter, _: *mut Iter) -> u32 {
        step('c')
    }
    unsafe extern "C" fn basic(_: *mut Iter, _: c_int, _: *const c_void) -> u32 {
        step('b')
    }
    unsafe extern "C" fn abandon(_: *mut Iter, _: *mut Iter) {
        step('a');
    }

    let Some(mut api) = Api::load() else { return skip("libdbus is missing") };
    api.open_container = open;
    api.close_container = close;
    api.iter_append_basic = basic;
    api.abandon_container = abandon;
    let values = [V::Props(vec![("key".into(), V::U(42))]), V::B(true)];
    for (fail, expected) in ["oobobcccb", "o", "ooa", "oobaa", "ooboaa", "oobobaaa", "oobobcaa", "oobobcca", "oobobccc", "oobobcccb"].into_iter().enumerate() {
        FAIL.set(fail);
        let message = unsafe {
            let raw = (api.new_signal)(c"/test".as_ptr(), c"org.flit.Test".as_ptr(), c"Changed".as_ptr());
            Message::encode(&api, raw, "", &values)
        };
        assert_eq!(message.is_some(), fail == 0);
        assert_eq!(TRACE.take(), expected);
    }
}

#[test]
fn calls_flit_does_not_know_are_refused_at_once() {
    let Some((mut daemon, address)) = private_bus() else { return skip("dbus-daemon is missing") };
    let (_rx, ok) = serving(&address);
    let send = |method: &str, args: &[&str]| {
        let out = Command::new("dbus-send").args([&format!("--bus={address}"), "--print-reply", "--reply-timeout=2000", "--dest=org.freedesktop.FileManager1", "/org/freedesktop/FileManager1", method]).args(args).output().unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    let refused = [send("org.freedesktop.DBus.Properties.GetAll", &["string:org.freedesktop.FileManager1"]), send("org.freedesktop.DBus.Peer.Ping", &[]), send("org.freedesktop.FileManager1.ShowNothing", &[])];
    let empty = send("org.freedesktop.FileManager1.ShowItems", &["array:string:", "string:"]);
    let _ = daemon.kill();
    assert!(ok, "the name was not acquired on the private bus");
    for (success, error) in refused {
        assert!(!success && error.contains("org.freedesktop.DBus.Error.UnknownMethod"), "{error}");
    }
    assert!(empty.0, "{}", empty.1);
}
