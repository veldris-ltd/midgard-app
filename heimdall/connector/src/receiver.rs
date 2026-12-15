//! The receiving side: takes signed orders from one Heimdall and acts on each ticket at
//! most once. [RF-H-4] [FR-H-5] [NFR-SEC-1]
//!
//! An order is acted on only if, in this order: policy permits the peer to
//! [`SUBMIT_ORDER`]; the order verifies and is the peer's own; its ticket is new; no
//! stop file is present; its marking is within this receiver's clearance; its type and
//! mode are ones this receiver accepts; its parameters are within the limits declared
//! **here**, whatever Heimdall declared; and it has not expired. The last checks run
//! when the receiver is about to act, after any order before it has finished.
//!
//! The receiver records that it is acting before it acts and the result after, both
//! sealed at rest. A repeated order is answered with the recorded result. An order that
//! was being acted on when the receiver stopped is **not** run again: nobody can tell
//! from here whether it took effect, so it is answered as failed with a request to
//! check.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use audit_writer::{LedgerStore, SealedEntry, SealedJournal, Sealer};
use gateway::{Authorised, RequestHandler, Router};
use governance::{AuditContext, Governance};
use policy::{dominates, Clearance, Purpose, Resource};
use pq_mtls::{Authorization, IdentityCert, TrustAnchor, WorkloadIdentity};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::SigningKey;
use service_runtime::json::{parse, Json};
use service_runtime::marking::parse_marking;
use service_runtime::mesh_context;
use service_runtime::strict_json::{array, text};
use service_runtime::sync::recover_noting;
use telemetry::{Logger, MetricsRegistry, StdoutJsonSink};

use crate::config::{head, strict, version, Mode, Params};
use crate::order::{put, Order, OrderError, Reader, Receipt, ReceiptStatus};

/// The method an order is submitted with; also the policy action it is authorised as.
pub const SUBMIT_ORDER: &str = "SubmitOrder";
/// How far an authorisation may be dated ahead of the receiver's clock, in seconds.
pub const CLOCK_SKEW: u64 = 300;
/// The longest detail a receipt carries, in characters.
pub const MAX_DETAIL: usize = 512;
const DOMAIN: &[u8] = b"midgard-heimdall-receiver-orders-v1";

/// The first byte of every answer.
pub mod reply {
    /// A signed receipt follows.
    pub const RECEIPT: u8 = 0;
    /// The peer may not submit orders; the order was not considered.
    pub const DENIED: u8 = 1;
    /// The order does not verify; it was not considered.
    pub const MALFORMED: u8 = 2;
    /// Something failed here; whether the order was acted on is not said.
    pub const FAILED: u8 = 3;
    /// The order is being acted on now: ask again for its receipt.
    pub const IN_PROGRESS: u8 = 4;
}

/// Carries out an order the receiver has accepted. Called once per ticket.
pub trait Driver: Send + Sync {
    /// Act on `order`, whose signed form is `signed`: what was done, or why it failed.
    fn act(&self, order: &Order, signed: &[u8]) -> Result<String, String>;
}

/// Hands orders over as files: `<ticket>.json`, and `<ticket>.order` holding the signed
/// original as evidence of who asked for it.
pub struct Inbox(pub PathBuf);

impl Driver for Inbox {
    fn act(&self, order: &Order, signed: &[u8]) -> Result<String, String> {
        let write = |ext: &str, bytes: &[u8]| -> std::io::Result<()> {
            let path = self.0.join(format!("{}.{ext}", order.ticket));
            let tmp = self.0.join(format!(".{}.{ext}.tmp", order.ticket));
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(bytes)?;
            f.sync_all()?;
            std::fs::rename(&tmp, &path)
        };
        // The evidence first, so whoever sees the order can already check it.
        write("order", signed)
            .and_then(|()| write("json", order_json(order).as_bytes()))
            .map_err(|e| format!("the order was not handed over: {e}"))?;
        Ok("in the inbox".into())
    }
}

/// Drives equipment through a site's own command: the order as JSON on its standard
/// input, its exit status as the result, and what it prints as the detail. The command
/// gets no arguments and no environment from here, so nothing in an order reaches a
/// shell. One that runs past its time is stopped and the order fails.
pub struct CommandDriver {
    /// The command.
    pub command: PathBuf,
    /// How long it may run.
    pub timeout: Duration,
}

impl Driver for CommandDriver {
    fn act(&self, order: &Order, _signed: &[u8]) -> Result<String, String> {
        let name = self.command.display();
        let mut child = Command::new(&self.command)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot run {name}: {e}"))?;
        // Both pipes are served on threads of their own, so a command that reads or
        // writes nothing cannot hold the receiver past the time limit.
        if let Some(mut stdin) = child.stdin.take() {
            let body = order_json(order);
            std::thread::spawn(move || stdin.write_all(body.as_bytes()));
        }
        let (tx, rx) = std::sync::mpsc::channel();
        if let Some(mut stdout) = child.stdout.take() {
            std::thread::spawn(move || {
                let mut said = Vec::new();
                let _ = (&mut stdout).take(4096).read_to_end(&mut said);
                let _ = tx.send(said);
                let _ = std::io::copy(&mut stdout, &mut std::io::sink());
            });
        }
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if started.elapsed() < self.timeout => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                other => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(match other {
                        Err(e) => format!("{name} could not be followed: {e}; check the equipment"),
                        _ => format!(
                            "{name} was stopped after {} s: check the equipment",
                            self.timeout.as_secs()
                        ),
                    });
                }
            }
        };
        let said = rx.recv_timeout(Duration::from_secs(1)).unwrap_or_default();
        let said = detail(&String::from_utf8_lossy(&said));
        match (status.success(), said.is_empty()) {
            (true, true) => Ok("done".into()),
            (true, false) => Ok(said),
            (false, true) => Err(format!("{name} ended with {status}")),
            (false, false) => Err(format!("{name} ended with {status}: {said}")),
        }
    }
}

/// `s` as one printable line of at most [`MAX_DETAIL`] characters.
fn detail(s: &str) -> String {
    s.trim()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_DETAIL)
        .collect()
}

/// An order as the receiving system reads it.
pub fn order_json(o: &Order) -> String {
    let time = |t: u64| Json::Int(i64::try_from(t).unwrap_or(i64::MAX));
    Json::obj(vec![
        ("ticket", Json::s(&o.ticket)),
        ("actionType", Json::s(&o.action_type)),
        ("mode", Json::s(o.mode.label())),
        (
            "params",
            Json::Obj(
                o.params
                    .iter()
                    .map(|(k, v)| (k.clone(), Json::s(v)))
                    .collect(),
            ),
        ),
        ("rationale", Json::s(&o.rationale)),
        ("marking", Json::s(&o.marking)),
        ("authorisedBy", Json::s(&o.authorised_by)),
        ("executedBy", Json::s(&o.executed_by)),
        ("authorisedAt", time(o.authorised_at)),
        ("expiresAt", time(o.expires_at)),
    ])
    .encode()
}

/// What this receiver accepts: the one Heimdall it answers to, and the action types it
/// carries out, each with a mode and limits of its own.
///
/// ```json
/// { "version": 1, "from": "heimdall-feed", "accepts": [
///   { "actionType": "cue-sensor", "mode": "direct",
///     "params": { "bearing": { "min": 0, "max": 180 } } } ] }
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct Accepts {
    from: String,
    types: BTreeMap<String, (Mode, Params)>,
}

impl Accepts {
    /// Read `receiver.json`. Strict, as [`crate::config::Connectors::parse`] is.
    pub fn parse(file: &str) -> Result<Self, String> {
        let file = parse(file)?;
        strict(&file, "the file", &["version", "from", "accepts"])?;
        version(&file)?;
        let mut types = BTreeMap::new();
        for (i, v) in array(&file, "the file", "accepts")?.iter().enumerate() {
            let at = format!("accepts[{i}]");
            strict(v, &at, &["actionType", "mode", "params"])?;
            let (action_type, mode) = head(v, &at)?;
            if mode == Mode::Note {
                return Err(format!("{at}: a note never leaves Heimdall"));
            }
            let params = Params::parse(v, &at, mode)?;
            if types.insert(action_type.clone(), (mode, params)).is_some() {
                return Err(format!("{at}: '{action_type}' is listed twice"));
            }
        }
        Ok(Self {
            from: text(&file, "the file", "from")?.to_string(),
            types,
        })
    }

    /// Whether any type is accepted in `mode`.
    pub fn uses(&self, mode: Mode) -> bool {
        self.types.values().any(|(m, _)| *m == mode)
    }

    /// The Heimdall this receiver answers to.
    pub fn from(&self) -> &str {
        &self.from
    }
}

/// What is known of one ticket: the digest of its order, and the result once there is
/// one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Known {
    order: [u8; 32],
    result: Option<(ReceiptStatus, String, u64)>,
}

/// Every ticket acted on, sealed at rest.
struct OrderLog {
    journal: SealedJournal,
    known: BTreeMap<String, Known>,
    running: BTreeSet<String>,
}

impl OrderLog {
    fn open(path: &Path, sealer: Box<dyn Sealer>) -> Result<Self, String> {
        let (journal, records) = SealedJournal::open(path, sealer, DOMAIN)
            .map_err(|e| format!("the order log does not open: {e}"))?;
        let mut known = BTreeMap::new();
        for r in &records {
            let (ticket, k) =
                decode(r).map_err(|e| format!("the order log does not decode: {e}"))?;
            known.insert(ticket, k);
        }
        Ok(Self {
            journal,
            known,
            running: BTreeSet::new(),
        })
    }

    fn record(&mut self, ticket: &str, k: Known) -> Result<(), String> {
        self.journal
            .append(&encode(ticket, &k))
            .map_err(|e| format!("the order log was not written: {e}"))?;
        self.known.insert(ticket.to_string(), k);
        Ok(())
    }
}

fn encode(ticket: &str, k: &Known) -> Vec<u8> {
    let mut o = Vec::new();
    put(&mut o, ticket.as_bytes());
    o.extend_from_slice(&k.order);
    match &k.result {
        None => o.push(0),
        Some((status, detail, at)) => {
            o.push(match status {
                ReceiptStatus::Accepted => 1,
                ReceiptStatus::Declined => 2,
                ReceiptStatus::Completed => 3,
                ReceiptStatus::Failed => 4,
            });
            put(&mut o, detail.as_bytes());
            o.extend_from_slice(&at.to_le_bytes());
        }
    }
    o
}

fn decode(b: &[u8]) -> Result<(String, Known), OrderError> {
    let mut r = Reader { b, p: 0 };
    let ticket = r.string()?;
    let mut order = [0u8; 32];
    order.copy_from_slice(r.take(32)?);
    let status = match r.u8()? {
        0 => None,
        1 => Some(ReceiptStatus::Accepted),
        2 => Some(ReceiptStatus::Declined),
        3 => Some(ReceiptStatus::Completed),
        4 => Some(ReceiptStatus::Failed),
        _ => return Err(OrderError::Malformed("unknown result")),
    };
    let result = match status {
        None => None,
        Some(s) => {
            let detail = r.string()?;
            let mut at = [0u8; 8];
            at.copy_from_slice(r.take(8)?);
            Some((s, detail, u64::from_le_bytes(at)))
        }
    };
    r.finish()?;
    Ok((ticket, Known { order, result }))
}

/// How a receiver is set up.
pub struct Setup {
    /// Its certificate.
    pub cert: IdentityCert,
    /// The key the certificate binds; it signs receipts.
    pub key: Arc<SigningKey>,
    /// The mesh trust anchor.
    pub anchor: TrustAnchor,
    /// What it accepts, and from whom.
    pub accepts: Accepts,
    /// What takes hand-offs.
    pub handoff: Option<Box<dyn Driver>>,
    /// What drives equipment.
    pub direct: Option<Box<dyn Driver>>,
    /// While this file exists every order is declined: the site's own stop.
    pub stop_file: Option<PathBuf>,
    /// What a request is authorised against.
    pub resource: Resource,
    /// The purpose requests are audited under.
    pub purpose: Purpose,
    /// The time, in Unix seconds.
    pub clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    /// Where requests are counted.
    pub metrics: Arc<MetricsRegistry>,
}

/// The receiving service.
pub struct Receiver<S: LedgerStore> {
    setup: Setup,
    log: Mutex<OrderLog>,
    /// Held while acting: one order at a time.
    acting: Mutex<()>,
    governance: Mutex<Governance<S>>,
}

impl<S: LedgerStore + Send + 'static> Receiver<S> {
    /// Open the receiver, resuming the order log at `log`. A mode it accepts with
    /// nothing to carry it out is refused.
    pub fn open(
        setup: Setup,
        governance: Governance<S>,
        log: impl AsRef<Path>,
        sealer: Box<dyn Sealer>,
    ) -> Result<Arc<Self>, String> {
        for (mode, driver) in [
            (Mode::Handoff, &setup.handoff),
            (Mode::Direct, &setup.direct),
        ] {
            if setup.accepts.uses(mode) && driver.is_none() {
                return Err(format!(
                    "{} orders are accepted but nothing carries them out",
                    mode.label()
                ));
            }
        }
        setup
            .metrics
            .describe("receiver_orders_total", "Orders answered, by result.");
        Ok(Arc::new(Self {
            setup,
            log: Mutex::new(OrderLog::open(log.as_ref(), sealer)?),
            acting: Mutex::new(()),
            governance: Mutex::new(governance),
        }))
    }

    /// The router the PQ-mTLS gateway serves: [`SUBMIT_ORDER`].
    pub fn router(self: &Arc<Self>) -> Router {
        let me = self.clone();
        let h: Arc<dyn RequestHandler> = Arc::new(Authorised(
            move |peer: &WorkloadIdentity, auth: &Authorization, body: &[u8]| {
                me.submit(peer, auth, body)
            },
        ));
        Router::new().route(SUBMIT_ORDER, h)
    }

    /// The audit ledger's sealed entries, oldest first.
    pub fn audit_entries(&self) -> Vec<SealedEntry> {
        self.lock(&self.governance, "receiver-governance")
            .audit_entries()
            .to_vec()
    }

    /// Answer one submitted order from `peer`. See the module docs.
    pub fn submit(
        &self,
        peer: &WorkloadIdentity,
        authorization: &Authorization,
        body: &[u8],
    ) -> Vec<u8> {
        let now = (self.setup.clock)();
        let decision = self
            .lock(&self.governance, "receiver-governance")
            .authorize(
                &mesh_context(peer, authorization, &self.setup.purpose),
                &self.setup.resource,
                SUBMIT_ORDER,
                now,
            );
        match decision {
            Ok(d) if d.permitted => {}
            Ok(_) => return self.say(reply::DENIED, "policy does not permit this peer to order"),
            Err(_) => return self.say(reply::FAILED, "the order could not be audited"),
        }
        let me = &self.setup.cert.identity.id.0;
        let from = &self.setup.accepts.from;
        if &peer.id.0 != from {
            return self.say(
                reply::DENIED,
                "this receiver takes no orders from this peer",
            );
        }
        let order = match Order::verify(body, &self.setup.anchor, from, me, &fips_provider(), now) {
            Ok(o) if is_ticket(&o.ticket) => o,
            Ok(_) => return self.say(reply::MALFORMED, "the ticket is not a plain name"),
            Err(e) => return self.say(reply::MALFORMED, &e.to_string()),
        };
        let digest = order.digest();

        // Claim the ticket, or answer with what is already known of it.
        {
            let mut log = self.lock(&self.log, "receiver-orders");
            if log.running.contains(&order.ticket) {
                return self.say(reply::IN_PROGRESS, "the order is being acted on");
            }
            match log.known.get(&order.ticket).cloned() {
                Some(k) if k.order != digest => {
                    drop(log);
                    return self.answer(
                        &order,
                        ReceiptStatus::Declined,
                        "another order already used this ticket",
                        now,
                    );
                }
                Some(Known {
                    result: Some((status, detail, at)),
                    ..
                }) => {
                    drop(log);
                    return self.answer(&order, status, &detail, at);
                }
                Some(_) => {
                    drop(log);
                    return self.conclude(
                        &order,
                        peer,
                        ReceiptStatus::Failed,
                        "the receiver stopped while acting on this order: check what was done",
                    );
                }
                None => {
                    log.running.insert(order.ticket.clone());
                }
            }
        }
        let _claim = Claim {
            receiver: self,
            ticket: &order.ticket,
        };

        let _acting = self.lock(&self.acting, "receiver-acting");
        // Read after waiting for the order before it: an order is not acted on late.
        let driver = match self.refusal(&order, (self.setup.clock)()) {
            Ok(driver) => driver,
            Err(why) => return self.conclude(&order, peer, ReceiptStatus::Declined, &why),
        };
        let started = self
            .audit(peer, "Order: acting", &order, None)
            .and_then(|()| {
                self.lock(&self.log, "receiver-orders").record(
                    &order.ticket,
                    Known {
                        order: digest,
                        result: None,
                    },
                )
            });
        if let Err(e) = started {
            return self.say(reply::FAILED, &e);
        }
        let (status, said) = match driver.act(&order, body) {
            Ok(said) if order.mode == Mode::Direct => (ReceiptStatus::Completed, said),
            Ok(said) => (ReceiptStatus::Accepted, said),
            Err(why) => (ReceiptStatus::Failed, why),
        };
        self.conclude(&order, peer, status, &said)
    }

    /// Why `order` is not acted on at `now`, or what acts on it.
    fn refusal(&self, order: &Order, now: u64) -> Result<&dyn Driver, String> {
        let s = &self.setup;
        if let Some(stop) = &s.stop_file {
            // A stop file that cannot be looked for counts as there.
            if stop.try_exists().unwrap_or(true) {
                return Err("orders are stopped at this site".into());
            }
        }
        let clearance = Clearance {
            level: s.cert.terms.clearance.level,
            compartments: s.cert.terms.clearance.compartments.clone(),
        };
        match parse_marking(&order.marking) {
            Ok(m) if dominates(&clearance, &m) => {}
            _ => return Err("the order is marked above this receiver's clearance".into()),
        }
        let (mode, params) = s
            .accepts
            .types
            .get(&order.action_type)
            .ok_or_else(|| format!("'{}' is not accepted here", order.action_type))?;
        if *mode != order.mode {
            return Err(format!(
                "'{}' is accepted here as {}, not {}",
                order.action_type,
                mode.label(),
                order.mode.label()
            ));
        }
        params.check(&order.params)?;
        if now >= order.expires_at {
            return Err("the authorisation has expired".into());
        }
        if order.authorised_at > now.saturating_add(CLOCK_SKEW) {
            return Err("the authorisation is dated in the future: check the clocks".into());
        }
        match mode {
            Mode::Direct => s.direct.as_deref(),
            _ => s.handoff.as_deref(),
        }
        .ok_or_else(|| "nothing here carries this order out".into())
    }

    /// Record the final result of `order` and answer with its receipt.
    fn conclude(
        &self,
        order: &Order,
        peer: &WorkloadIdentity,
        status: ReceiptStatus,
        said: &str,
    ) -> Vec<u8> {
        let now = (self.setup.clock)();
        let said = match detail(said) {
            s if s.is_empty() => status.label().to_string(),
            s => s,
        };
        let recorded = self.lock(&self.log, "receiver-orders").record(
            &order.ticket,
            Known {
                order: order.digest(),
                result: Some((status, said.clone(), now)),
            },
        );
        if let Err(e) = recorded {
            return self.say(reply::FAILED, &e);
        }
        let action = format!("Order: {}", status.label());
        if let Err(e) = self.audit(peer, &action, order, Some(&said)) {
            return self.say(reply::FAILED, &e);
        }
        self.answer(order, status, &said, now)
    }

    fn answer(&self, order: &Order, status: ReceiptStatus, said: &str, at: u64) -> Vec<u8> {
        let receipt = Receipt {
            ticket: order.ticket.clone(),
            order: order.digest(),
            status,
            detail: said.to_string(),
            at,
        };
        match receipt.sign(&self.setup.cert, &self.setup.key) {
            Ok(signed) => {
                self.count(status.label());
                let mut out = vec![reply::RECEIPT];
                out.extend_from_slice(&signed);
                out
            }
            Err(e) => self.say(reply::FAILED, &e),
        }
    }

    fn audit(
        &self,
        peer: &WorkloadIdentity,
        action: &str,
        order: &Order,
        said: Option<&str>,
    ) -> Result<(), String> {
        self.lock(&self.governance, "receiver-governance")
            .record_event_with(
                &peer.id.0,
                action,
                &format!("order:{}:{}", order.action_type, order.ticket),
                (self.setup.clock)(),
                AuditContext {
                    approval_id: Some(order.ticket.clone()),
                    approver: Some(order.authorised_by.clone()),
                    reason: said.map(str::to_string),
                    ..AuditContext::default()
                },
            )
            .map(|_| ())
            .map_err(|e| format!("the order could not be audited: {e}"))
    }

    fn say(&self, code: u8, message: &str) -> Vec<u8> {
        self.count(match code {
            reply::DENIED => "denied",
            reply::MALFORMED => "malformed",
            reply::IN_PROGRESS => "in-progress",
            _ => "error",
        });
        let mut out = vec![code];
        out.extend_from_slice(message.as_bytes());
        out
    }

    fn count(&self, result: &str) {
        self.setup
            .metrics
            .inc("receiver_orders_total", &[("result", result)]);
    }

    fn lock<'a, T>(&self, m: &'a Mutex<T>, name: &str) -> MutexGuard<'a, T> {
        let logger = Logger::new("heimdall-receiver", &StdoutJsonSink);
        recover_noting(m, name, &self.setup.metrics, &logger).0
    }
}

/// A ticket being acted on; released however the acting ends.
struct Claim<'a, S: LedgerStore + Send + 'static> {
    receiver: &'a Receiver<S>,
    ticket: &'a str,
}

impl<S: LedgerStore + Send + 'static> Drop for Claim<'_, S> {
    fn drop(&mut self) {
        self.receiver
            .lock(&self.receiver.log, "receiver-orders")
            .running
            .remove(self.ticket);
    }
}

/// Whether `s` may name a file: a ticket is letters, digits and `-`.
fn is_ticket(s: &str) -> bool {
    s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}
