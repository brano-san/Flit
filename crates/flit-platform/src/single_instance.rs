use crate::{Instance, OpenSink, PlatformError};
use flit_proto::instance::{Reply, Request};
use std::time::{Duration, Instant};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const EXIT_TIMEOUT: Duration = Duration::from_secs(6);
const CONNECT_POLL: Duration = Duration::from_millis(5);
const EXIT_POLL: Duration = Duration::from_millis(50);

pub enum Answer {
    Reply(Reply),
    Unreachable(PlatformError),
    Failed(PlatformError),
}

pub fn acquire<S>(request: &Request, mut claim: impl FnMut() -> Result<Option<S>, PlatformError>, mut ask: impl FnMut(&Request) -> Answer) -> Instance<S> {
    let unanswered = |error| if matches!(request, Request::Probe) { Instance::Forwarded } else { Instance::Standalone(error) };
    let mut until = Instant::now() + CONNECT_TIMEOUT;
    let mut exiting = false;
    loop {
        match claim() {
            Ok(Some(primary)) => return Instance::Primary(primary),
            Ok(None) => {}
            Err(error) => return Instance::Standalone(error),
        }
        let (error, pause) = match ask(request) {
            Answer::Reply(Reply::Accepted) => return Instance::Forwarded,
            Answer::Reply(Reply::Exiting) => {
                if !std::mem::replace(&mut exiting, true) {
                    until = Instant::now() + EXIT_TIMEOUT;
                }
                (PlatformError::new(-1, "the running Flit instance is still exiting"), EXIT_POLL)
            }
            Answer::Unreachable(error) => (error, CONNECT_POLL),
            Answer::Failed(error) => {
                return match claim() {
                    Ok(Some(primary)) => Instance::Primary(primary),
                    _ => unanswered(error),
                }
            }
        };
        if Instant::now() >= until {
            return unanswered(error);
        }
        std::thread::sleep(pause);
    }
}

pub fn deliver(opens: &OpenSink, request: Request) -> Reply {
    let sink = opens.lock().unwrap_or_else(|e| e.into_inner());
    let taken = match (sink.as_ref(), request) {
        (Some(opens), Request::Open(open)) => opens.send(open).is_ok(),
        (Some(_), Request::Probe) => true,
        (None, _) => false,
    };
    if taken {
        Reply::Accepted
    } else {
        Reply::Exiting
    }
}

#[cfg(test)]
#[path = "../test/single_instance.rs"]
mod tests;
