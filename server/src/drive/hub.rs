//! The live-update hub: committed Drive changes fanned out to the websocket
//! connections (sync §4.5), plus the bookkeeping those connections share: the
//! connection limit and the shutdown signal.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{broadcast, watch, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::Change;

/// Changes buffered per subscriber. A connection that falls further behind is
/// closed (it re-polls when it reconnects) rather than silently missing changes.
pub const CAPACITY: usize = 1024;

/// Most websocket connections open at once; one more upgrade gets 503.
pub const MAX_CONNECTIONS: usize = 32;

struct Inner {
    changes: broadcast::Sender<Change>,
    slots: Arc<Semaphore>,
    shutdown: watch::Sender<bool>,
    /// The newest delayed publication; the next one waits for it, so changes
    /// reach the subscribers in the order they were handed over.
    last_delayed: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Clone)]
pub struct Hub {
    inner: Arc<Inner>,
}

/// A connection's place among the `MAX_CONNECTIONS`; dropping it frees the place.
pub struct Slot {
    _permit: OwnedSemaphorePermit,
}

impl Default for Hub {
    fn default() -> Hub {
        Hub::new()
    }
}

impl Hub {
    pub fn new() -> Hub {
        let (changes, _) = broadcast::channel(CAPACITY);
        let (shutdown, _) = watch::channel(false);
        Hub {
            inner: Arc::new(Inner {
                changes,
                slots: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
                shutdown,
                last_delayed: Mutex::new(None),
            }),
        }
    }

    /// Sends a committed change to every subscriber. Call it only after the
    /// change's transaction has committed.
    pub fn publish(&self, change: Change) {
        // An error only means that nobody is subscribed.
        let _ = self.inner.changes.send(change);
    }

    /// Publishes `changes` in order after `delay`, on a task, so that the caller
    /// can send its answer first. Publications keep the order of the calls, so
    /// one request's changes and those of requests answered one after the other
    /// arrive in commit order; two concurrent requests may be published in
    /// either order (the terminal applies only newer timestamps). Call it only
    /// after the changes' transaction has committed, inside a tokio runtime.
    /// A publication still waiting when the runtime stops is dropped; its
    /// changes are committed, and terminals poll for them when they reconnect.
    pub fn publish_after(&self, delay: Duration, changes: Vec<Change>) {
        if changes.is_empty() {
            return;
        }
        let due = Instant::now() + delay;
        let hub = self.clone();
        let mut last = self.inner.last_delayed.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let previous = last.take();
        *last = Some(tokio::spawn(async move {
            if let Some(previous) = previous {
                // A failed (panicked or aborted) predecessor does not hold this one up.
                let _ = previous.await;
            }
            tokio::time::sleep_until(due).await;
            for change in changes {
                hub.publish(change);
            }
        }));
    }

    /// Every change published from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<Change> {
        self.inner.changes.subscribe()
    }

    /// A place for one more connection; `None` when all are taken or the hub is
    /// shutting down.
    pub fn try_connect(&self) -> Option<Slot> {
        if self.is_shutting_down() {
            return None;
        }
        let permit = Arc::clone(&self.inner.slots).try_acquire_owned().ok()?;
        Some(Slot { _permit: permit })
    }

    /// Websocket connections open now (each holds a slot).
    pub fn open_connections(&self) -> usize {
        MAX_CONNECTIONS - self.inner.slots.available_permits()
    }

    pub fn is_shutting_down(&self) -> bool {
        *self.inner.shutdown.borrow()
    }

    /// Resolves once `shutdown` has been called (at once if it already was).
    pub async fn shutting_down(&self) {
        let mut signal = self.inner.shutdown.subscribe();
        // The sender lives as long as `self`, so this cannot fail.
        let _ = signal.wait_for(|stopping| *stopping).await;
    }

    /// Tells every connection to end (each subscription gets `complete`, then
    /// the socket a Close frame with code 1000) and waits until all have
    /// ended. New upgrades are refused from now on.
    pub async fn shutdown(&self) {
        self.inner.shutdown.send_replace(true);
        // Every slot back means every connection task has finished.
        if let Ok(all) = self.inner.slots.acquire_many(MAX_CONNECTIONS as u32).await {
            drop(all);
        }
    }
}
