use super::*;

const DEADLINE: Duration = Duration::from_secs(3);

#[test]
fn visible_work_uses_lifo_before_normal_and_background_work() {
    let pool = Scheduler::new(1).unwrap();
    let (started, ready) = unbounded();
    let (unblock, gate) = unbounded();
    pool.schedule(Priority::Visible, LaneKey::Volume(vec![1]), 1, "gate", move |_| {
        started.send(()).unwrap();
        let _ = gate.recv_timeout(DEADLINE);
    });
    ready.recv_timeout(DEADLINE).unwrap();
    let (done, completed) = unbounded();
    for (priority, label) in [(Priority::Background, "background"), (Priority::Visible, "old visible"), (Priority::Normal, "normal"), (Priority::Visible, "new visible")] {
        let done = done.clone();
        pool.schedule(priority, LaneKey::Volume(vec![1]), 1, label, move |_| {
            done.send(label).unwrap();
        });
    }
    unblock.send(()).unwrap();
    let actual: Vec<_> = (0..4).map(|_| completed.recv_timeout(DEADLINE).unwrap()).collect();
    assert_eq!(actual, ["new visible", "old visible", "normal", "background"]);
}

#[test]
fn a_third_job_for_one_server_does_not_take_another_servers_worker() {
    let pool = Scheduler::new(3).unwrap();
    let (entered, running) = unbounded();
    let (unblock, gate) = unbounded();
    for label in ["first", "second", "third"] {
        let (entered, gate) = (entered.clone(), gate.clone());
        pool.schedule(Priority::Visible, LaneKey::Server(b"server-a".to_vec()), 2, label, move |_| {
            entered.send(label).unwrap();
            let _ = gate.recv_timeout(DEADLINE);
        });
    }
    let first = running.recv_timeout(DEADLINE).unwrap();
    let second = running.recv_timeout(DEADLINE).unwrap();
    let other = entered.clone();
    pool.schedule(Priority::Normal, LaneKey::Server(b"server-b".to_vec()), 2, "other server", move |_| {
        other.send("other server").unwrap();
    });
    assert_eq!(running.recv_timeout(DEADLINE).unwrap(), "other server");
    assert!(running.try_recv().is_err());
    unblock.send(()).unwrap();
    let remaining = running.recv_timeout(DEADLINE).unwrap();
    let mut names = [first, second, remaining];
    names.sort_unstable();
    assert_eq!(names, ["first", "second", "third"]);
    unblock.send(()).unwrap();
    unblock.send(()).unwrap();
}

fn busy_pool() -> (Pool, Receiver<String>, Receiver<()>) {
    let (log, logs) = unbounded();
    let mut pool = Pool { target: 1, slow: SLOW, stalled: STALLED, report: Box::new(move |label, _| log.send(label.to_owned()).unwrap()), messages: unbounded().0, sequence: 0, lanes: HashMap::new(), worker_id: 0, workers: HashMap::new() };
    let id = pool.new_worker().unwrap();
    let since = Instant::now() - STALLED * 2;
    let progress = Progress(Arc::new(Heartbeat { origin: since, millis: AtomicU64::default() }));
    pool.workers.get_mut(&id).unwrap().running = Some(Running { key: LaneKey::Volume(vec![1]), label: "blocked", since, progress, logged: false, retiring: false });
    let (done, completed) = unbounded();
    pool.submit(Task { priority: Priority::Visible, label: "visible", key: LaneKey::Volume(vec![2]), limit: 1, progress: Progress::default(), work: Box::new(move || done.send(()).unwrap()) });
    (pool, logs, completed)
}

#[test]
fn the_scheduler_logs_a_slow_task_and_starts_a_replacement_without_repeating_it() {
    let (mut pool, logs, completed) = busy_pool();
    pool.stalled = STALLED * 4;
    pool.check_slow();
    assert_eq!(logs.try_recv().unwrap(), "blocked");
    pool.dispatch();
    assert!(completed.is_empty());
    assert_eq!(pool.workers.len(), 1);
    pool.stalled = STALLED;
    assert!(pool.next_check().unwrap() < Instant::now());
    pool.check_slow();
    assert!(logs.is_empty());
    assert!(pool.workers[&1].running.as_ref().unwrap().retiring);
    pool.dispatch();
    completed.recv_timeout(DEADLINE).unwrap();
    assert_eq!(pool.workers.len(), 2);
}

#[test]
fn one_spinning_volume_keeps_its_slot_even_if_a_worker_stalls() {
    let pool = Scheduler::start(1, Duration::from_millis(20), Duration::from_millis(80), Box::new(|_, _| {})).unwrap();
    let (ready, started) = unbounded();
    let (unblock, gate) = unbounded();
    pool.schedule(Priority::Normal, LaneKey::Volume(vec![1]), 1, "slow volume", move |_| {
        ready.send(()).unwrap();
        let _ = gate.recv_timeout(DEADLINE);
    });
    started.recv_timeout(DEADLINE).unwrap();
    let (done, completed) = unbounded();
    let other = done.clone();
    pool.schedule(Priority::Visible, LaneKey::Volume(vec![1]), 1, "same volume", move |_| {
        done.send("same").unwrap();
    });
    pool.schedule(Priority::Normal, LaneKey::Volume(vec![2]), 1, "other volume", move |_| {
        other.send("other").unwrap();
    });
    assert_eq!(completed.recv_timeout(DEADLINE).unwrap(), "other");
    assert!(completed.try_recv().is_err());
    unblock.send(()).unwrap();
    assert_eq!(completed.recv_timeout(DEADLINE).unwrap(), "same");
}

#[test]
fn a_long_scan_that_keeps_reporting_progress_does_not_get_a_replacement() {
    let (mut pool, logs, completed) = busy_pool();
    let progress = pool.workers[&1].running.as_ref().unwrap().progress.clone();
    std::thread::spawn(move || {
        for _ in 0..100_000 {
            progress.record();
        }
    })
    .join()
    .unwrap();
    pool.check_slow();
    assert_eq!(logs.try_recv().unwrap(), "blocked");
    assert!(pool.next_check().unwrap() > Instant::now());
    pool.dispatch();
    assert!(!pool.workers[&1].running.as_ref().unwrap().retiring);
    assert_eq!(pool.workers.len(), 1);
    assert!(completed.is_empty());
    pool.completed(1);
    pool.dispatch();
    completed.recv_timeout(DEADLINE).unwrap();
}
