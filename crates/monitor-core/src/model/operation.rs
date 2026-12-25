//! Bounded, process-local operation receipts. Losing a receipt never retries a command.
use crate::model::ids::ProcessIdentity;
use serde::Serialize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Debug, Serialize)]
pub struct Receipt {
    pub id: String,
    pub action: &'static str,
    pub target: Option<String>,
    pub state: &'static str,
    pub detail: &'static str,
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
    pub(crate) fn update(&self, f: impl FnOnce(&mut Receipt)) {
        let mut r = self.receipt.lock().unwrap();
        if matches!(r.state, "queued" | "running") {
            f(&mut r);
        }
    }
    pub(crate) fn finish(&self, state: &'static str, detail: &'static str) {
        self.update(|r| {
            r.state = state;
            r.detail = detail;
        });
    }
    pub(crate) fn expired(&self) -> bool {
        self.started.elapsed() >= Duration::from_secs(300)
    }
    fn pending(&self) -> bool {
        if self.expired() {
            self.finish("unknown", "deadline");
        }
        matches!(self.receipt.lock().unwrap().state, "queued" | "running")
    }
}

#[derive(Default)]
pub struct Operations(Mutex<std::collections::VecDeque<Ticket>>);

impl Operations {
    pub fn begin(&self, action: &'static str, target: Option<String>) -> Option<(String, Ticket)> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut list = self.0.lock().unwrap();
        if list.len() >= 256 {
            let i = list.iter().position(|t| !t.pending())?;
            list.remove(i);
        }
        let id = format!(
            "{:x}-{:x}-{:x}",
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let t = Ticket {
            started: Instant::now(),
            receipt: Arc::new(Mutex::new(Receipt {
                id: id.clone(),
                action,
                target,
                state: "queued",
                detail: "accepted",
                before: None,
                after: None,
                checks_ok: None,
            })),
        };
        list.push_back(t.clone());
        Some((id, t))
    }
    pub fn lookup(&self, id: &str) -> Option<Receipt> {
        let list = self.0.lock().unwrap();
        let t = list.iter().find(|t| t.receipt.lock().unwrap().id == id)?;
        t.pending();
        Some(t.receipt.lock().unwrap().clone())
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
