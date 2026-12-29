//! Live sessions between calls: which conversation each kept `claude`
//! process serves, who owns it, and the drain that owns it while no call
//! does.
//!
//! Ownership: a session's process ([`Proc`]) is owned by exactly one task.
//! While a `Provider::stream` call runs it, that call's task owns it; when
//! the call ends with tool calls or an answer it is parked: a drain task
//! takes it, reads (and discards) what the process prints, takes the
//! `tools/call`s of the pending calls, and ends the session on a surprise,
//! on its idle time, on eviction or when the provider goes. A matching
//! request takes it back ([`Control::Take`]): the drain returns the process
//! between two reads (line reading is cancel-safe, so no line is lost or
//! read twice), and only then are the results delivered or the user
//! message written, so every line after that belongs to the new call.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use super::session::{self, Continue, Facts, Miss, RequestFacts, State};
use super::{end_process, next_call, Claim, Line, Proc, REAP_WAIT};
use crate::http::log_field;

/// What a parked session's drain is told.
pub(super) enum Control {
    /// Hand the process to a call.
    Take(oneshot::Sender<Handed>),
    /// End the session.
    End(&'static str),
}

/// A session the provider knows of.
pub(super) struct Slot {
    key: u64,
    facts: Facts,
    /// The environment section of the system text it last got.
    environment: String,
    last_used: Instant,
    /// Set while it is parked: its drain's control.
    control: Option<mpsc::UnboundedSender<Control>>,
    /// Told to end; gone once its process is.
    ending: bool,
}

impl Slot {
    /// A new session started for `request`, owned by its call.
    pub(super) fn new(request: &RequestFacts) -> Slot {
        Slot {
            key: 0,
            facts: request.facts(State::Streaming),
            environment: request.system.environment.clone(),
            last_used: Instant::now(),
            control: None,
            ending: false,
        }
    }
}

/// A parked session that a request continues.
pub(super) struct Reuse {
    pub key: u64,
    pub kind: Continue,
    /// Messages of the request the session had already.
    pub from: usize,
    /// The new environment section, when it changed.
    pub environment: Option<String>,
    control: mpsc::UnboundedSender<Control>,
}

impl Reuse {
    /// The process, from its drain; `None` if the session ended meanwhile.
    pub(super) async fn take(&self) -> Option<Proc> {
        let (reply, taken) = oneshot::channel();
        self.control.send(Control::Take(reply)).ok()?;
        taken.await.ok()?.proc.take()
    }
}

/// A process on its way from the drain to a request. Dropped on the way
/// (the request was dropped after the drain had sent it) it is ended the
/// usual way, as `cancelled`, and its slot forgotten.
pub(super) struct Handed {
    proc: Option<Proc>,
    kept: Weak<Kept>,
    key: u64,
    name: String,
}

impl Drop for Handed {
    fn drop(&mut self) {
        let Some(proc) = self.proc.take() else {
            return;
        };
        let (kept, key, name) = (self.kept.clone(), self.key, std::mem::take(&mut self.name));
        if let Some(kept) = kept.upgrade() {
            kept.mark_ending(key);
        }
        // Without a runtime the process is killed as it is dropped.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                end(proc, "cancelled", &name).await;
                if let Some(kept) = kept.upgrade() {
                    kept.remove(key);
                }
            });
        }
    }
}

pub(super) enum Found {
    Reuse(Reuse),
    Miss(Miss),
}

/// The sessions of one provider.
pub(super) struct Kept {
    slots: Mutex<Vec<Slot>>,
    next: AtomicU64,
}

impl Kept {
    pub(super) fn new() -> Kept {
        Kept {
            slots: Mutex::new(Vec::new()),
            next: AtomicU64::new(1),
        }
    }

    fn slots(&self) -> std::sync::MutexGuard<'_, Vec<Slot>> {
        self.slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn len(&self) -> usize {
        self.slots().len()
    }

    /// The parked session `request` continues, taken out of the search
    /// (marked as owned by a call); else why there is none: the kind of
    /// the session that came closest.
    pub(super) fn find(&self, request: &RequestFacts) -> Found {
        let mut slots = self.slots();
        let mut closest: Option<Miss> = None;
        let mut matches: Vec<(usize, Continue)> = Vec::new();
        for (index, slot) in slots.iter().enumerate() {
            match session::match_request(&slot.facts, request) {
                Ok(kind) => matches.push((index, kind)),
                Err(miss) => closest = closest.max(Some(miss)),
            }
        }
        let [(chosen, kind)] = matches[..] else {
            if matches.is_empty() {
                return Found::Miss(closest.unwrap_or(Miss::None));
            }
            // Should not happen, and which is right cannot be told: all end.
            for (index, _) in matches {
                if let Some(control) = slots[index].control.take() {
                    slots[index].facts.state = State::Streaming;
                    slots[index].ending = true;
                    let _ = control.send(Control::End("tie"));
                }
            }
            return Found::Miss(Miss::Tie);
        };
        let slot = &mut slots[chosen];
        let Some(control) = slot.control.take() else {
            return Found::Miss(Miss::Busy);
        };
        let from = slot.facts.seen_count;
        let environment =
            session::environment_changed(&slot.environment, &request.system.environment)
                .then(|| request.system.environment.clone());
        slot.environment = request.system.environment.clone();
        slot.facts = request.facts(State::Streaming);
        slot.last_used = Instant::now();
        Found::Reuse(Reuse {
            key: slot.key,
            kind,
            from,
            environment,
            control,
        })
    }

    /// Adds a session its call owns; gives its key.
    pub(super) fn insert(&self, mut slot: Slot) -> u64 {
        slot.key = self.next.fetch_add(1, Ordering::Relaxed);
        let key = slot.key;
        self.slots().push(slot);
        key
    }

    /// Forgets session `key`.
    pub(super) fn remove(&self, key: u64) {
        self.slots().retain(|slot| slot.key != key);
    }

    /// Takes session `key` out of the search while its process ends; it
    /// still counts (no second eviction) until it is removed.
    pub(super) fn mark_ending(&self, key: u64) {
        if let Some(slot) = self.slots().iter_mut().find(|slot| slot.key == key) {
            slot.facts.state = State::Streaming;
            slot.control = None;
            slot.ending = true;
        }
    }

    /// Ends every parked session, as `reason`. A session owned by a call
    /// stays with that call.
    pub(super) fn end_all(&self, reason: &'static str) {
        for slot in self.slots().iter_mut() {
            if let Some(control) = slot.control.take() {
                slot.facts.state = State::Streaming;
                slot.ending = true;
                let _ = control.send(Control::End(reason));
            }
        }
    }

    /// Ends the least recently used parked session, unless one is ending
    /// already (its process slot comes free soon); false when every session
    /// is owned by a call.
    pub(super) fn evict_least_recent(&self) -> bool {
        let mut slots = self.slots();
        if slots.iter().any(|slot| slot.ending) {
            return true;
        }
        let Some(slot) = slots
            .iter_mut()
            .filter(|slot| slot.control.is_some())
            .min_by_key(|slot| slot.last_used)
        else {
            return false;
        };
        slot.facts.state = State::Streaming;
        slot.ending = true;
        if let Some(control) = slot.control.take() {
            let _ = control.send(Control::End("evicted"));
        }
        true
    }
}

/// Parks the process of session `key` after a call that ended in `state`:
/// a drain task owns it until a request takes it or it ends.
pub(super) fn park(
    kept: Arc<Kept>,
    key: u64,
    state: State,
    proc: Proc,
    idle: Duration,
    name: String,
) {
    let (control, controlled) = mpsc::unbounded_channel();
    {
        let mut slots = kept.slots();
        // A slot that is gone leaves the drain without control: it ends.
        if let Some(slot) = slots.iter_mut().find(|slot| slot.key == key) {
            slot.facts.state = state;
            slot.last_used = Instant::now();
            slot.control = Some(control);
        }
    }
    tokio::spawn(drain(
        Arc::downgrade(&kept),
        key,
        proc,
        controlled,
        idle,
        name,
    ));
}

/// What woke the drain.
enum Wake {
    Control(Option<Control>),
    Read(std::io::Result<Option<Line>>),
    Call(super::bridge::BridgeCall),
    Exited,
    Idle,
}

async fn drain(
    kept: Weak<Kept>,
    key: u64,
    mut proc: Proc,
    mut control: mpsc::UnboundedReceiver<Control>,
    idle: Duration,
    name: String,
) {
    let deadline = tokio::time::Instant::now() + idle;
    let reason = loop {
        let wake = tokio::select! {
            message = control.recv() => Wake::Control(message),
            read = proc.lines.next() => Wake::Read(read),
            Some(call) = next_call(&mut proc.bridge) => Wake::Call(call),
            _ = proc.child.wait() => Wake::Exited,
            () = tokio::time::sleep_until(deadline) => Wake::Idle,
        };
        match wake {
            Wake::Control(Some(Control::Take(reply))) => {
                let handed = Handed {
                    proc: Some(proc),
                    kept: kept.clone(),
                    key,
                    name: name.clone(),
                };
                match reply.send(handed) {
                    Ok(()) => return,
                    // The request that asked is gone.
                    Err(mut back) => {
                        proc = back.proc.take().expect("just put there");
                        break "cancelled";
                    }
                }
            }
            Wake::Control(Some(Control::End(reason))) => break reason,
            // The provider is gone (or, never seen, the slot was forgotten).
            Wake::Control(None) => {
                break if kept.upgrade().is_none() {
                    "shutdown"
                } else {
                    "forgotten"
                }
            }
            Wake::Read(Ok(Some(Line::Text(line)))) => {
                if surprise(&line, &proc.last_message) {
                    break "surprise";
                }
            }
            Wake::Read(Ok(Some(Line::TooLong))) => {}
            Wake::Read(Ok(None) | Err(_)) | Wake::Exited => break "exited",
            Wake::Call(call) => match proc.claim(&call) {
                Claim::Pending(position) => {
                    proc.pending[position].arrived = true;
                    proc.held.push((Some(position), call));
                }
                Claim::Again | Claim::Unknown => {
                    call.refuse("not a pending tool call");
                    break "unknown_call";
                }
            },
            Wake::Idle => break "idle",
        }
    };
    // Counted until the process is gone: no second eviction meanwhile.
    if let Some(kept) = kept.upgrade() {
        kept.mark_ending(key);
    }
    end(proc, reason, &name).await;
    if let Some(kept) = kept.upgrade() {
        kept.remove(key);
    }
}

/// A line a waiting session must not print: a new model message or the
/// end of a turn.
fn surprise(line: &[u8], last_message: &str) -> bool {
    let Ok(value) = serde_json::from_slice::<Value>(line) else {
        return false;
    };
    match value.get("type").and_then(Value::as_str) {
        Some("result") => true,
        Some("stream_event") => {
            value.pointer("/event/type").and_then(Value::as_str) == Some("message_start")
        }
        Some("assistant") => {
            let id = value
                .pointer("/message/id")
                .and_then(Value::as_str)
                .unwrap_or("");
            last_message.is_empty() || id != last_message
        }
        _ => false,
    }
}

/// Ends a parked session's process (the one end routine) and logs it.
async fn end(mut proc: Proc, reason: &'static str, name: &str) {
    let ending = end_process(&mut proc.child, &mut proc.group, Duration::ZERO).await;
    tracing::debug!(
        "claude ended provider={} how={}",
        log_field(name),
        ending.word()
    );
    log_end(name, reason, &proc);
    if let Some(mut stderr) = proc.stderr.take() {
        if let Ok(Ok(bytes)) = tokio::time::timeout(REAP_WAIT, &mut stderr.0).await {
            tracing::debug!("claude stderr provider={} bytes={bytes}", log_field(name));
        }
    }
}

/// The `claude_session_end` line.
pub(super) fn log_end(name: &str, reason: &str, proc: &Proc) {
    let age = proc.born.elapsed().as_millis();
    tracing::info!(
        "claude_session_end provider={} reason={reason} age_ms={age} calls={}",
        log_field(name),
        proc.calls
    );
}

#[cfg(test)]
#[path = "live_tests.rs"]
mod tests;
