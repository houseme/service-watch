//! Bounded receipts. Persist admission before dispatch. Replay never executes work.
use crate::model::ids::ProcessIdentity;
use crate::recover::journal::{JournalEvent, JournalSender};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

const LIMIT: usize = 256;
const WINDOW: Duration = Duration::from_secs(300);

pub fn valid_id(id: &str) -> bool {
    (16..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Receipt {
    pub id: String,
    pub accepted_at: SystemTime,
    pub client_id: bool,
    pub action: String,
    pub target: Option<String>,
    pub state: String,
    pub detail: String,
    pub before: Option<ProcessIdentity>,
    pub after: Option<ProcessIdentity>,
    pub checks_ok: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct Ticket {
    started: Instant,
    receipt: Arc<Mutex<Receipt>>,
}
impl PartialEq for Ticket {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.receipt, &other.receipt)
    }
}
impl Eq for Ticket {}

impl Ticket {
    pub(crate) fn snapshot(&self) -> Receipt {
        self.receipt.lock().unwrap().clone()
    }
    pub(crate) async fn complete(
        &self,
        tx: &JournalSender,
        state: &'static str,
        detail: &'static str,
    ) {
        let mut receipt = self.snapshot();
        receipt.state = state.into();
        receipt.detail = detail.into();
        if tx
            .send(JournalEvent::Operation {
                receipt: Box::new(receipt),
            })
            .await
            .is_ok()
        {
            self.finish(state, detail)
        } else {
            self.finish("unknown", "persistence_unavailable")
        }
    }

    pub(crate) fn update(&self, f: impl FnOnce(&mut Receipt)) {
        let mut r = self.receipt.lock().unwrap();
        if matches!(r.state.as_str(), "queued" | "running") {
            f(&mut r);
        }
    }
    pub(crate) fn finish(&self, state: &'static str, detail: &'static str) {
        self.update(|r| {
            r.state = state.into();
            r.detail = detail.into();
        });
    }
    pub(crate) fn expired(&self) -> bool {
        self.started.elapsed() >= WINDOW
    }
    fn pending(&self) -> bool {
        if self.expired() {
            self.finish("unknown", "deadline");
        }
        let r = self.receipt.lock().unwrap();
        matches!(r.state.as_str(), "queued" | "running") || (r.client_id && !self.expired())
    }
}

#[derive(Default)]
pub struct Operations(Mutex<VecDeque<Ticket>>);

pub(crate) enum ReservationError {
    Full,
    Duplicate,
}

/// Mirror the live receipt limit when replaying or building a checkpoint.
/// Never evict a fresh caller-selected key to make room for unkeyed requests.
pub(crate) fn remember(log: &mut VecDeque<Receipt>, receipt: &Receipt) {
    if let Some(previous) = log.iter_mut().find(|r| r.id == receipt.id) {
        *previous = receipt.clone();
        return;
    }
    if log.len() >= LIMIT {
        let i = log.iter().position(|r| {
            !r.client_id
                || receipt
                    .accepted_at
                    .duration_since(r.accepted_at)
                    .is_ok_and(|d| d >= WINDOW)
        });
        let Some(index) = i else { return };
        log.remove(index);
    }
    log.push_back(receipt.clone());
}

impl Operations {
    pub fn begin(&self, action: &'static str, target: Option<String>) -> Option<(String, Ticket)> {
        self.reserve(action, target, None).ok()
    }

    pub(crate) fn restore(receipts: VecDeque<Receipt>) -> Self {
        let now = Instant::now();
        let entries = receipts
            .into_iter()
            .map(|mut r| {
                if matches!(r.state.as_str(), "queued" | "running") {
                    r.state = "unknown".into();
                    r.detail = "agent_restarted".into();
                }
                let age = r.accepted_at.elapsed().unwrap_or_default().min(WINDOW);
                Ticket {
                    started: now.checked_sub(age).unwrap_or(now),
                    receipt: Arc::new(Mutex::new(r)),
                }
            })
            .collect();
        Self(Mutex::new(entries))
    }

    pub(crate) fn reserve(
        &self,
        action: &str,
        target: Option<String>,
        requested: Option<&str>,
    ) -> Result<(String, Ticket), ReservationError> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut list = self.0.lock().unwrap();
        if requested.is_some_and(|id| list.iter().any(|t| t.receipt.lock().unwrap().id == id)) {
            return Err(ReservationError::Duplicate);
        }
        if list.len() >= LIMIT {
            let i = list
                .iter()
                .position(|t| !t.pending())
                .ok_or(ReservationError::Full)?;
            list.remove(i);
        }
        let id = requested.map(str::to_owned).unwrap_or_else(|| {
            format!(
                "{:x}-{:x}-{:x}",
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos(),
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            )
        });
        let t = Ticket {
            started: Instant::now(),
            receipt: Arc::new(Mutex::new(Receipt {
                id: id.clone(),
                accepted_at: SystemTime::now(),
                client_id: requested.is_some(),
                action: action.into(),
                target,
                state: "queued".into(),
                detail: "accepted".into(),
                before: None,
                after: None,
                checks_ok: None,
            })),
        };
        list.push_back(t.clone());
        Ok((id, t))
    }
    pub fn lookup(&self, id: &str) -> Option<Receipt> {
        let list = self.0.lock().unwrap();
        let t = list.iter().find(|t| t.receipt.lock().unwrap().id == id)?;
        t.pending();
        Some(t.receipt.lock().unwrap().clone())
    }
}

#[test]
fn client_key_remains_reserved_across_eviction_and_restoration() {
    let log = Operations::default();
    let mut journal = VecDeque::new();
    let key = "a123456789012345";
    let (_, first) = log.reserve("reset", None, Some(key)).ok().unwrap();
    first.finish("completed", "applied");
    remember(&mut journal, &first.snapshot());
    for _ in 0..LIMIT + 5 {
        let (_, t) = log.begin("check", None).unwrap();
        t.finish("completed", "probe_observed");
        remember(&mut journal, &t.snapshot());
    }
    assert_eq!(journal.len(), LIMIT);
    for instance in [log, Operations::restore(journal)] {
        assert!(matches!(
            instance.reserve("restart", None, Some(key)),
            Err(ReservationError::Duplicate)
        ));
        assert_eq!(instance.lookup(key).unwrap().action, "reset");
    }
}

#[test]
fn full_receipt_log_preserves_pending_commands() {
    let log = Operations::default();
    let (first, t) = log.begin("check", None).unwrap();
    for _ in 1..256 {
        log.begin("reset", None).unwrap();
    }
    assert!(log.begin("check", None).is_none());
    t.finish("rejected", "unknown_target");
    assert_eq!(log.lookup(&first).unwrap().state, "rejected");
    assert!(log.begin("check", None).is_some());
    assert!(log.lookup(&first).is_none());
}
