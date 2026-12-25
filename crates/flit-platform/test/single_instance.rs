use super::*;
use flit_core::Open;
use std::cell::Cell;
use std::sync::{Arc, Mutex};

fn failed() -> PlatformError {
    PlatformError::new(-1, "frozen")
}

#[test]
fn a_start_during_an_exit_waits_for_the_lock_and_becomes_primary() {
    let freed = Instant::now() + Duration::from_millis(200);
    let got = acquire(&Request::Probe, || Ok((Instant::now() >= freed).then_some(())), |_| Answer::Reply(Reply::Exiting));
    assert!(matches!(got, Instance::Primary(())));
}

#[test]
fn a_start_during_an_exit_joins_the_instance_that_took_the_lock_first() {
    let asked = Cell::new(0);
    let answers = [Reply::Exiting, Reply::Accepted];
    let got = acquire::<()>(&Request::Probe, || Ok(None), |_| Answer::Reply(answers[asked.replace(asked.get() + 1)]));
    assert!(matches!(got, Instance::Forwarded));
}

#[test]
fn a_frozen_instance_is_tried_once_more_without_waiting() {
    let open = Request::Open(Open::default());
    let (started, claims) = (Instant::now(), Cell::new(0));
    let claim = |free_at: u32| {
        claims.set(claims.get() + 1);
        Ok((claims.get() == free_at).then_some(()))
    };
    assert!(matches!(acquire(&open, || claim(0), |_| Answer::Failed(failed())), Instance::Standalone(e) if e.message == "frozen"));
    assert_eq!(claims.replace(0), 2);
    assert!(matches!(acquire(&open, || claim(2), |_| Answer::Failed(failed())), Instance::Primary(())), "the instance ended between the two steps");
    assert!(matches!(acquire(&Request::Probe, || claim(0), |_| Answer::Failed(failed())), Instance::Forwarded), "a background start leaves the frozen instance alone");
    assert!(matches!(acquire::<()>(&Request::Probe, || Err(failed()), |_| Answer::Failed(failed())), Instance::Standalone(_)), "a background start runs when the lock itself cannot be used");
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn a_released_lock_wins_over_the_wait_for_the_missing_listener() {
    let started = Instant::now();
    let freed = started + Duration::from_millis(100);
    assert!(matches!(acquire(&Request::Probe, || Ok((Instant::now() >= freed).then_some(())), |_| Answer::Unreachable(failed())), Instance::Primary(())));
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn requests_after_the_last_window_closed_are_answered_with_exiting() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let sink: OpenSink = Arc::new(Mutex::new(Some(tx)));
    assert_eq!(deliver(&sink, Request::Probe), Reply::Accepted);
    assert!(rx.is_empty(), "a probe opens nothing");
    assert_eq!(deliver(&sink, Request::Open(Open::default())), Reply::Accepted);
    assert_eq!(rx.len(), 1);
    drop(rx);
    assert_eq!(deliver(&sink, Request::Open(Open::default())), Reply::Exiting);
    sink.lock().unwrap().take();
    assert_eq!(deliver(&sink, Request::Probe), Reply::Exiting);
}
