//! The live-update hub: committed Drive changes fanned out to the websocket
//! connections (sync §4.5), plus the bookkeeping those connections share: the
//! connection limits and the shutdown signal.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{broadcast, watch, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::Change;

/// Changes buffered per subscriber. A connection that falls further behind is
/// closed (it re-polls when it reconnects) rather than silently missing changes.
pub const CAPACITY: usize = 1024;

/// Most acknowledged websocket connections open at once; one more is closed
/// instead of acknowledged.
pub const MAX_CONNECTIONS: usize = 32;

/// Most upgraded sockets still waiting for their `connection_init` at once; one
/// more upgrade gets 503. Kept apart from `MAX_CONNECTIONS`, so that peers that
/// never authenticate cannot take the acknowledged connections' places.
pub const MAX_WAITING: usize = 8;

/// How long a uid published as deleted is remembered, to drop changes of it that
/// are published later. Such a stale change comes from a request that committed
/// before the delete but handed its changes over after it; both publications
/// wait the same push delay (200 ms) and keep the order of the calls, so the
/// stale one follows the delete by about the time between those two requests'
/// answers. A minute covers that many times over.
const REMEMBER_DELETED: Duration = Duration::from_secs(60);

/// Uids published as deleted within `REMEMBER_DELETED`, oldest first.
#[derive(Default)]
struct Deleted {
    uids: HashSet<String>,
    order: VecDeque<(Instant, String)>,
}

impl Deleted {
    fn forget_old(&mut self, now: Instant) {
        while let Some((at, _)) = self.order.front() {
            if now.duration_since(*at) < REMEMBER_DELETED {
                break;
            }
            if let Some((_, uid)) = self.order.pop_front() {
                self.uids.remove(&uid);
            }
        }
    }
}

struct Inner {
    changes: broadcast::Sender<Change>,
    /// Server uids are never reused, so a change published after its object's
    /// delete is always stale.
    deleted: Mutex<Deleted>,
    slots: Arc<Semaphore>,
    waiting: Arc<Semaphore>,
    shutdown: watch::Sender<bool>,
    /// The newest delayed publication; the next one waits for it, so changes
    /// reach the subscribers in the order they were handed over.
    last_delayed: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Clone)]
pub struct Hub {
    inner: Arc<Inner>,
}

/// An acknowledged connection's place among the `MAX_CONNECTIONS`; dropping it
/// frees the place.
pub struct Slot {
    _permit: OwnedSemaphorePermit,
}

/// A socket's place among the `MAX_WAITING`, held from the upgrade until it has
/// been acknowledged or has ended; dropping it frees the place.
pub struct Waiting {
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
                deleted: Mutex::new(Deleted::default()),
                slots: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
                waiting: Arc::new(Semaphore::new(MAX_WAITING)),
                shutdown,
                last_delayed: Mutex::new(None),
            }),
        }
    }

    /// Sends a committed change to every subscriber. Call it only after the
    /// change's transaction has committed. A change of an object published as
    /// deleted shortly before is dropped: it would make terminals list the
    /// object again until their next poll.
    pub fn publish(&self, change: Change) {
        let now = Instant::now();
        let mut deleted = self
            .inner
            .deleted
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        deleted.forget_old(now);
        match &change {
            Change::Deleted(uid) => {
                if deleted.uids.insert(uid.clone()) {
                    deleted.order.push_back((now, uid.clone()));
                }
            }
            Change::Content(object) | Change::Metadata(object) => {
                if deleted.uids.contains(&object.uid) {
                    return;
                }
            }
            Change::Action { uid, .. } => {
                if deleted.uids.contains(uid) {
                    return;
                }
            }
        }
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
        let mut last = self
            .inner
            .last_delayed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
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

    /// A place for one more socket waiting for its `connection_init`; `None` when
    /// all are taken or the hub is shutting down.
    pub fn try_connect(&self) -> Option<Waiting> {
        if self.is_shutting_down() {
            return None;
        }
        let permit = Arc::clone(&self.inner.waiting).try_acquire_owned().ok()?;
        Some(Waiting { _permit: permit })
    }

    /// A place for one more acknowledged connection, taken while the socket still
    /// holds its `Waiting`; `None` when all are taken or the hub is shutting down.
    pub fn try_acknowledge(&self) -> Option<Slot> {
        if self.is_shutting_down() {
            return None;
        }
        let permit = Arc::clone(&self.inner.slots).try_acquire_owned().ok()?;
        Some(Slot { _permit: permit })
    }

    /// Acknowledged websocket connections open now (each holds a slot).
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
        // Every place back means every connection task has finished. A socket
        // takes its slot before it gives its waiting place back, so once every
        // waiting place is back, every connection left holds a slot.
        if let Ok(all) = self.inner.waiting.acquire_many(MAX_WAITING as u32).await {
            drop(all);
        }
        if let Ok(all) = self.inner.slots.acquire_many(MAX_CONNECTIONS as u32).await {
            drop(all);
        }
    }
}

#[cfg(test)]
#[path = "hub_tests.rs"]
mod tests;
