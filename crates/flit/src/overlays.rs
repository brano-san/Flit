use crossbeam_channel::{unbounded, Receiver, Sender};
use flit_core::ui::{OverlayBatch, OverlayItem, OverlayReply};
use flit_platform::{Shell, WindowId};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub(crate) const HUNG: Duration = Duration::from_secs(3);
pub(crate) const BUDGET: Duration = Duration::from_millis(400);
pub(crate) const MAX_HANGS: u32 = 2;

pub(crate) type Shown = Arc<Mutex<Vec<u64>>>;
pub(crate) type Deliver = Arc<dyn Fn(WindowId, OverlayReply) + Send + Sync>;

pub(crate) struct Job {
    pub window: WindowId,
    pub batch: OverlayBatch,
    pub shown: Shown,
}

struct Busy {
    worker: u64,
    since: Instant,
    window: WindowId,
    reply: OverlayReply,
    current: u64,
    left: std::vec::IntoIter<OverlayItem>,
}

#[derive(Default)]
struct State {
    busy: Option<Busy>,
    closed: bool,
}

struct Gate {
    state: Mutex<State>,
    seen: Condvar,
    ids: AtomicU64,
    hangs: AtomicU32,
    hung: Duration,
    budget: Duration,
}

pub(crate) struct Overlays {
    tx: Sender<Job>,
    gate: Option<Arc<Gate>>,
}

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Overlays {
    pub(crate) fn start<S: Shell + 'static>(deliver: Deliver) -> Overlays {
        if !S::ICON_OVERLAYS {
            return Overlays { tx: unbounded().0, gate: None };
        }
        Self::with_limits::<S>(deliver, HUNG, BUDGET)
    }

    pub(crate) fn with_limits<S: Shell + 'static>(deliver: Deliver, hung: Duration, budget: Duration) -> Overlays {
        let (tx, rx) = unbounded::<Job>();
        let gate = Arc::new(Gate { state: Mutex::default(), seen: Condvar::new(), ids: AtomicU64::new(1), hangs: AtomicU32::new(0), hung, budget });
        spawn_worker::<S>(1, rx.clone(), gate.clone(), deliver.clone());
        let watched = gate.clone();
        let spawned = std::thread::Builder::new().name("flit-overlay-watch".into()).spawn(move || watch::<S>(&watched, &rx, &deliver));
        if let Err(e) = spawned {
            tracing::warn!("icon overlay watchdog: {e}");
        }
        Overlays { tx, gate: Some(gate) }
    }

    pub(crate) fn send(&self, job: Job) {
        let _ = self.tx.send(job);
    }
}

impl Drop for Overlays {
    fn drop(&mut self) {
        if let Some(gate) = &self.gate {
            locked(&gate.state).closed = true;
            gate.seen.notify_one();
        }
    }
}

fn spawn_worker<S: Shell + 'static>(id: u64, rx: Receiver<Job>, gate: Arc<Gate>, deliver: Deliver) {
    let spawned = std::thread::Builder::new().name(format!("flit-overlay-{id}")).spawn(move || {
        let mut shell = if gate.hangs.load(Ordering::SeqCst) < MAX_HANGS { S::new().ok() } else { None };
        for job in rx {
            if !serve(&mut shell, id, &gate, &deliver, job) {
                return;
            }
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("icon overlay thread: {e}");
    }
}

fn serve<S: Shell>(shell: &mut Option<S>, me: u64, gate: &Gate, deliver: &Deliver, job: Job) -> bool {
    let Job { window, batch, shown } = job;
    let started = Instant::now();
    let mut reply = OverlayReply { id: batch.id, size: batch.size, ..OverlayReply::default() };
    let mut items = batch.items.into_iter();
    while let Some(item) = items.next() {
        if !locked(&shown).contains(&item.key) || started.elapsed() >= gate.budget {
            reply.skipped.push(item.key);
            continue;
        }
        if reply.found.is_empty() {
            reply.found.reserve_exact(1 + items.len());
        }
        let Some(sh) = shell.as_mut() else {
            reply.found.push((item.key, None));
            continue;
        };
        let busy = Busy { worker: me, since: Instant::now(), window, reply, current: item.key, left: items };
        let mut state = locked(&gate.state);
        if state.closed {
            return false;
        }
        state.busy = Some(busy);
        drop(state);
        gate.seen.notify_one();
        let slot = sh.overlay_slot(&item.path);
        let mut state = locked(&gate.state);
        if state.closed {
            return false;
        }
        let Some(done) = state.busy.take_if(|b| b.worker == me) else { return false };
        drop(state);
        reply = done.reply;
        items = done.left;
        reply.found.push((item.key, slot.filter(|s| flit_core::ui::OVERLAY_SLOTS.contains(s))));
    }
    if let Some(sh) = shell.as_mut() {
        let mut slots: Vec<u8> = reply.found.iter().filter_map(|f| f.1).chain(batch.fetch.iter().copied()).filter(|s| !batch.have.contains(s)).collect();
        slots.sort_unstable();
        slots.dedup();
        reply.images = slots.into_iter().filter_map(|s| sh.overlay_image(s, batch.size).map(|b| (s, b))).collect();
    }
    deliver(window, reply);
    true
}

fn watch<S: Shell + 'static>(gate: &Arc<Gate>, rx: &Receiver<Job>, deliver: &Deliver) {
    loop {
        let mut state = locked(&gate.state);
        if state.closed {
            return;
        }
        let Some(since) = state.busy.as_ref().map(|b| b.since) else {
            drop(gate.seen.wait(state).unwrap_or_else(|e| e.into_inner()));
            continue;
        };
        let left = gate.hung.saturating_sub(since.elapsed());
        if !left.is_zero() {
            drop(gate.seen.wait_timeout(state, left).unwrap_or_else(|e| e.into_inner()));
            continue;
        }
        let Some(stuck) = state.busy.take() else { continue };
        drop(state);
        let hangs = gate.hangs.fetch_add(1, Ordering::SeqCst) + 1;
        tracing::warn!("a shell icon overlay handler stopped answering for {} ms ({hangs} so far), so overlays move to a new thread", stuck.since.elapsed().as_millis());
        let mut reply = stuck.reply;
        reply.found.push((stuck.current, None));
        reply.found.extend(stuck.left.map(|item| (item.key, None)));
        deliver(stuck.window, reply);
        let id = gate.ids.fetch_add(1, Ordering::SeqCst) + 1;
        spawn_worker::<S>(id, rx.clone(), gate.clone(), deliver.clone());
    }
}
