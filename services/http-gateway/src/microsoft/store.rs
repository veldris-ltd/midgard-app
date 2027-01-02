//! What the enclosure keeps about Microsoft sign-in, sealed at rest: the organisations
//! people may come from, who each Microsoft person is here, who is asking for access,
//! and changes waiting for a second administrator. [RF-IAM-4] [RC-29]
//!
//! A person is their organisation and the identifier it gave them, never their email
//! address. Each record is one JSON object in a sealed journal, replayed at boot.

use std::collections::BTreeMap;
use std::path::Path;

use audit_writer::{SealedJournal, Sealer};
use pqc_agility::hash::sha256;

use super::token::Identity;
use crate::admin_api::ParkedEnrolment;
use crate::hex_encode;
use crate::json::{parse, Json};

const DOMAIN: &[u8] = b"midgard-microsoft-sign-in-v1";
/// The most people who may be asking for access at once.
pub const MAX_ASKING: usize = 200;

/// An organisation whose people may sign in.
#[derive(Clone, PartialEq, Eq)]
pub struct Organisation {
    /// Its name here, in addresses and commands.
    pub id: String,
    /// Its name on the sign-in page.
    pub name: String,
    /// Its Microsoft tenant.
    pub tenant: String,
    /// The application registered there for this enclosure.
    pub client: String,
    /// That application's secret.
    pub secret: String,
    /// When the secret stops working, if the administrator said.
    pub secret_expires: Option<u64>,
    /// The highest band any of its people may hold here.
    pub ceiling: u8,
    /// Whether Microsoft must say multi-factor authentication was passed.
    pub require_mfa: bool,
    /// Whether Midgard asks for its own one-time code as well.
    pub midgard_code: bool,
    /// Whether people nobody has approved may ask for access.
    pub requests: bool,
}

impl Organisation {
    /// Whether these settings lower the ceiling `old` had, or ask for a second factor it
    /// did not.
    fn is_stricter_than(&self, old: &Self) -> bool {
        self.ceiling < old.ceiling
            || (self.require_mfa && !old.require_mfa)
            || (self.midgard_code && !old.midgard_code)
    }
}

/// The secret never reaches a log.
impl std::fmt::Debug for Organisation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Organisation({}, {})", self.id, self.tenant)
    }
}

/// A Microsoft person who signs in here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    /// The principal they are.
    pub subject: String,
    /// Their name when they were approved, to show.
    pub name: String,
    /// Their account when they were approved, to show.
    pub account: String,
    /// Whether their Midgard one-time code is set up.
    pub code_set: bool,
}

/// Someone from an allowed organisation nobody has approved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asking {
    /// Their organisation's tenant.
    pub tenant: String,
    /// Their identifier there.
    pub object: String,
    /// Their name, to show.
    pub name: String,
    /// Their account, to show.
    pub account: String,
    /// When they first asked.
    pub since: u64,
}

/// A change waiting for a second administrator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Add an organisation, or replace its settings.
    Organisation(Organisation),
    /// Enrol someone who is asking, as a new principal.
    Enrol(Asking, ParkedEnrolment),
    /// Let someone who is asking sign in as a principal already enrolled.
    Link(Asking, String),
}

impl Change {
    /// What the change is about, which its approver names.
    pub fn subject(&self) -> &str {
        match self {
            Self::Organisation(o) => &o.id,
            Self::Enrol(_, p) => &p.subject,
            Self::Link(_, subject) => subject,
        }
    }

    /// Who it would give access to: nobody in particular, for an organisation.
    pub fn person(&self) -> Option<&Asking> {
        match self {
            Self::Organisation(_) => None,
            Self::Enrol(a, _) | Self::Link(a, _) => Some(a),
        }
    }

    /// The change as the ledger names it.
    pub fn describe(&self) -> String {
        match self {
            Self::Organisation(o) => format!("organisation:{}", o.id),
            Self::Enrol(a, p) => format!("person:{} {}", p.subject, who(&a.tenant, &a.object)),
            Self::Link(a, s) => format!("link:{s} {}", who(&a.tenant, &a.object)),
        }
    }
}

/// A Microsoft person as the ledger names them: identifiers, no name or address.
pub fn who(tenant: &str, object: &str) -> String {
    format!("microsoft:{tenant}/{object}")
}

/// The sealed records and what they add up to.
pub struct Store {
    journal: SealedJournal,
    organisations: BTreeMap<String, Organisation>,
    people: BTreeMap<(String, String), Person>,
    asking: BTreeMap<String, Asking>,
    parked: BTreeMap<String, Change>,
    /// Sessions of a principal begun at or before this time are over.
    ended: BTreeMap<String, u64>,
}

impl Store {
    /// Open the journal at `path`, creating it on first use.
    pub fn open(path: impl AsRef<Path>, sealer: Box<dyn Sealer>) -> Result<Self, String> {
        let at = "the Microsoft sign-in records";
        let (journal, records) = SealedJournal::open(path.as_ref(), sealer, DOMAIN)
            .map_err(|e| format!("{at} do not open: {e}"))?;
        let mut store = Self {
            journal,
            organisations: BTreeMap::new(),
            people: BTreeMap::new(),
            asking: BTreeMap::new(),
            parked: BTreeMap::new(),
            ended: BTreeMap::new(),
        };
        for record in records {
            String::from_utf8(record)
                .ok()
                .and_then(|text| parse(&text).ok())
                .and_then(|record| store.apply(&record))
                .ok_or_else(|| format!("{at} hold one that does not read"))?;
        }
        Ok(store)
    }

    pub fn organisations(&self) -> impl Iterator<Item = &Organisation> {
        self.organisations.values()
    }

    pub fn organisation(&self, id: &str) -> Option<&Organisation> {
        self.organisations.get(id)
    }

    pub fn of_tenant(&self, tenant: &str) -> Option<&Organisation> {
        self.organisations.values().find(|o| o.tenant == tenant)
    }

    pub fn people(&self) -> impl Iterator<Item = (&(String, String), &Person)> {
        self.people.iter()
    }

    pub fn person(&self, tenant: &str, object: &str) -> Option<&Person> {
        self.people.get(&(tenant.to_string(), object.to_string()))
    }

    /// Whether some Microsoft person already signs in as `subject`.
    pub fn is_linked(&self, subject: &str) -> bool {
        self.people.values().any(|p| p.subject == subject)
    }

    pub fn asking(&self) -> &BTreeMap<String, Asking> {
        &self.asking
    }

    pub fn parked(&self) -> &BTreeMap<String, Change> {
        &self.parked
    }

    /// Whether a session of `subject` begun at `issued` has been ended.
    pub fn is_ended(&self, subject: &str, issued: u64) -> bool {
        self.ended.get(subject).is_some_and(|at| issued <= *at)
    }

    /// Note that `who` asked for access. `Ok(None)` when too many already are;
    /// otherwise whether they are new.
    pub fn ask(&mut self, person: &Identity, now: u64) -> Result<Option<bool>, String> {
        let id = asking_id(&person.tenant, &person.object);
        if self.asking.contains_key(&id) {
            return Ok(Some(false));
        }
        if self.asking.len() >= MAX_ASKING {
            return Ok(None);
        }
        let asking = Asking {
            tenant: person.tenant.clone(),
            object: person.object.clone(),
            name: person.name.clone(),
            account: person.account.clone(),
            since: now,
        };
        self.write("ask", vec![("who", asking_json(&asking))])?;
        Ok(Some(true))
    }

    /// Drop a request for access, and any change waiting to grant it, even one approved
    /// but not written.
    pub fn dismiss(&mut self, id: &str) -> Result<(), String> {
        self.write("dismiss", vec![("id", Json::s(id))])
    }

    /// Keep `change` until a second administrator decides it.
    pub fn park(&mut self, id: &str, change: &Change) -> Result<(), String> {
        let mut fields = vec![("id", Json::s(id))];
        match change {
            Change::Organisation(o) => fields.push(("organisation", organisation_json(o))),
            Change::Enrol(a, p) => {
                fields.push(("who", asking_json(a)));
                fields.push(("principal", principal_json(p)));
            }
            Change::Link(a, s) => {
                fields.push(("who", asking_json(a)));
                fields.push(("subject", Json::s(s)));
            }
        }
        self.write("park", fields)
    }

    /// Forget the change parked under `id`.
    pub fn settle(&mut self, id: &str) -> Result<(), String> {
        self.write("settle", vec![("id", Json::s(id))])
    }

    /// Add `organisation`, or replace the one of that name. One that now names another
    /// tenant leaves its earlier people, and their sessions up to `now`, behind. One that
    /// now asks more of its people, or lets them hold less, ends their sessions up to
    /// `now`, which were begun on the earlier terms.
    pub fn set_organisation(&mut self, o: &Organisation, now: u64) -> Result<(), String> {
        self.write(
            "organisation",
            vec![
                ("organisation", organisation_json(o)),
                ("at", Json::Int(now as i64)),
            ],
        )
    }

    /// Remove an organisation, everyone from it and their sessions up to `now`.
    pub fn remove_organisation(&mut self, id: &str, now: u64) -> Result<(), String> {
        self.write(
            "remove-organisation",
            vec![("id", Json::s(id)), ("at", Json::Int(now as i64))],
        )
    }

    /// Let `who` sign in as `subject`.
    pub fn link(&mut self, who: &Asking, subject: &str, code_set: bool) -> Result<(), String> {
        self.write(
            "link",
            vec![
                ("who", asking_json(who)),
                ("subject", Json::s(subject)),
                ("code", Json::Bool(code_set)),
            ],
        )
    }

    /// Record that `subject` has set up their one-time code.
    pub fn code_is_set(&mut self, subject: &str) -> Result<(), String> {
        self.write("code-set", vec![("subject", Json::s(subject))])
    }

    /// Stop the Microsoft person who is `subject` signing in, and end the sessions
    /// `subject` began up to `now`.
    pub fn unlink(&mut self, subject: &str, now: u64) -> Result<(), String> {
        self.write(
            "unlink",
            vec![("subject", Json::s(subject)), ("at", Json::Int(now as i64))],
        )
    }

    /// Forget everything here that lets a Microsoft person be `subject`, who has been
    /// removed or is getting new credentials: a change waiting to enrol or link them,
    /// even one approved but not written, and the link itself, with the sessions begun
    /// up to `now`. Whoever is given the name next is not joined to whoever had it.
    /// Whether there was a link. [FR-AD-5]
    pub fn forget_subject(&mut self, subject: &str, now: u64) -> Result<bool, String> {
        let waiting: Vec<String> = self
            .parked
            .iter()
            .filter(|(_, change)| {
                !matches!(change, Change::Organisation(_)) && change.subject() == subject
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in waiting {
            self.settle(&id)?;
        }
        let linked = self.is_linked(subject);
        if linked {
            self.unlink(subject, now)?;
        }
        Ok(linked)
    }

    /// Seal the record, then act on it: nothing counts that would not survive a restart.
    fn write(&mut self, op: &str, mut fields: Vec<(&str, Json)>) -> Result<(), String> {
        fields.insert(0, ("op", Json::s(op)));
        let record = Json::obj(fields);
        self.journal
            .append(record.encode().as_bytes())
            .map_err(|e| e.to_string())?;
        self.apply(&record)
            .ok_or_else(|| "the record does not read back".to_string())
    }

    fn apply(&mut self, record: &Json) -> Option<()> {
        let text = |key: &str| record.str_field(key).map(str::to_string);
        let at = || record.get("at")?.as_i64()?.try_into().ok();
        match record.str_field("op")? {
            "ask" => {
                let a = read_asking(record.get("who")?)?;
                self.asking.insert(asking_id(&a.tenant, &a.object), a);
            }
            "dismiss" => {
                let id = text("id")?;
                self.asking.remove(&id);
                self.parked.retain(|_, change| {
                    change
                        .person()
                        .is_none_or(|a| asking_id(&a.tenant, &a.object) != id)
                });
            }
            "park" => {
                let change = if let Some(o) = record.get("organisation") {
                    Change::Organisation(read_organisation(o)?)
                } else if let Some(p) = record.get("principal") {
                    Change::Enrol(read_asking(record.get("who")?)?, read_principal(p)?)
                } else {
                    Change::Link(read_asking(record.get("who")?)?, text("subject")?)
                };
                self.parked.insert(text("id")?, change);
            }
            "settle" => {
                self.parked.remove(&text("id")?);
            }
            "organisation" => {
                let o = read_organisation(record.get("organisation")?)?;
                let at = at()?;
                if let Some(old) = self.organisations.get(&o.id) {
                    let was = old.tenant.clone();
                    if was != o.tenant {
                        self.forget_tenant(&was, at);
                    } else if o.is_stricter_than(old) {
                        self.end_sessions(&was, at);
                    }
                }
                self.organisations.insert(o.id.clone(), o);
            }
            "remove-organisation" => {
                let at = at()?;
                if let Some(o) = self.organisations.remove(&text("id")?) {
                    self.forget_tenant(&o.tenant, at);
                }
            }
            "link" => {
                let a = read_asking(record.get("who")?)?;
                self.asking.remove(&asking_id(&a.tenant, &a.object));
                self.people.insert(
                    (a.tenant, a.object),
                    Person {
                        subject: text("subject")?,
                        name: a.name,
                        account: a.account,
                        code_set: record.get("code") == Some(&Json::Bool(true)),
                    },
                );
            }
            "code-set" => {
                let subject = text("subject")?;
                for p in self.people.values_mut().filter(|p| p.subject == subject) {
                    p.code_set = true;
                }
            }
            "unlink" => {
                let subject = text("subject")?;
                self.people.retain(|_, p| p.subject != subject);
                self.ended.insert(subject, at()?);
            }
            _ => return None,
        }
        Some(())
    }

    /// End the sessions of everyone from `tenant` begun up to `at`.
    fn end_sessions(&mut self, tenant: &str, at: u64) {
        for ((of, _), p) in &self.people {
            if of == tenant {
                let ended = self.ended.entry(p.subject.clone()).or_default();
                *ended = at.max(*ended);
            }
        }
    }

    /// End their sessions, and forget everyone from `tenant`: who has access, who is
    /// asking, and what waits to give them access.
    fn forget_tenant(&mut self, tenant: &str, at: u64) {
        self.end_sessions(tenant, at);
        self.people.retain(|(of, _), _| of != tenant);
        self.asking.retain(|_, a| a.tenant != tenant);
        self.parked
            .retain(|_, change| change.person().is_none_or(|a| a.tenant != tenant));
    }
}

/// The short id an administrator names a request for access by.
pub fn asking_id(tenant: &str, object: &str) -> String {
    hex_encode(&sha256(who(tenant, object).as_bytes())[..5])
}

fn asking_json(a: &Asking) -> Json {
    Json::obj(vec![
        ("tenant", Json::s(&a.tenant)),
        ("object", Json::s(&a.object)),
        ("name", Json::s(&a.name)),
        ("account", Json::s(&a.account)),
        ("since", Json::Int(a.since as i64)),
    ])
}

fn read_asking(j: &Json) -> Option<Asking> {
    let text = |key: &str| j.str_field(key).map(str::to_string);
    Some(Asking {
        tenant: text("tenant")?,
        object: text("object")?,
        name: text("name")?,
        account: text("account")?,
        since: j.get("since")?.as_i64()?.try_into().ok()?,
    })
}

/// The settings as they are sealed, secret and all.
fn organisation_json(o: &Organisation) -> Json {
    let mut fields = vec![
        ("id", Json::s(&o.id)),
        ("name", Json::s(&o.name)),
        ("tenant", Json::s(&o.tenant)),
        ("client", Json::s(&o.client)),
        ("secret", Json::s(&o.secret)),
        ("ceiling", Json::Int(i64::from(o.ceiling))),
        ("requireMfa", Json::Bool(o.require_mfa)),
        ("midgardCode", Json::Bool(o.midgard_code)),
        ("requests", Json::Bool(o.requests)),
    ];
    if let Some(at) = o.secret_expires {
        fields.push(("secretExpires", Json::Int(at as i64)));
    }
    Json::obj(fields)
}

fn read_organisation(j: &Json) -> Option<Organisation> {
    let text = |key: &str| j.str_field(key).map(str::to_string);
    let flag = |key: &str| match j.get(key) {
        Some(Json::Bool(b)) => Some(*b),
        _ => None,
    };
    Some(Organisation {
        id: text("id")?,
        name: text("name")?,
        tenant: text("tenant")?,
        client: text("client")?,
        secret: text("secret")?,
        secret_expires: match j.get("secretExpires") {
            None => None,
            Some(at) => Some(at.as_i64()?.try_into().ok()?),
        },
        ceiling: j.get("ceiling")?.as_i64()?.try_into().ok()?,
        require_mfa: flag("requireMfa")?,
        midgard_code: flag("midgardCode")?,
        requests: flag("requests")?,
    })
}

fn principal_json(p: &ParkedEnrolment) -> Json {
    let list = |items: &[String]| Json::Arr(items.iter().map(|i| Json::s(i)).collect());
    Json::obj(vec![
        ("subject", Json::s(&p.subject)),
        ("roles", list(&p.roles)),
        ("level", Json::Int(i64::from(p.level))),
        ("compartments", list(&p.compartments)),
        ("purposes", list(&p.purposes)),
    ])
}

fn read_principal(j: &Json) -> Option<ParkedEnrolment> {
    let list = |key: &str| match j.get(key)? {
        Json::Arr(items) => items
            .iter()
            .map(|i| i.as_str().map(str::to_string))
            .collect::<Option<Vec<_>>>(),
        _ => None,
    };
    Some(ParkedEnrolment {
        subject: j.str_field("subject")?.to_string(),
        roles: list("roles")?,
        level: j.get("level")?.as_i64()?.try_into().ok()?,
        compartments: list("compartments")?,
        purposes: list("purposes")?,
    })
}
