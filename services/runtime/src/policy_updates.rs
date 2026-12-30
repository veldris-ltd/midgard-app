//! The rules a release adds to an existing `policy.json`, so nobody edits it by hand.
//! [NFR-SEC-1] [NFR-SEC-2] [RC-33]
//!
//! A deployment's policy file is its own: an upgrade never replaces it. When a release
//! needs a rule an older file does not have, the rule is a named [`PolicyUpdate`] here, in
//! the signed binary, and the service adds it to its own file as it starts, if
//! [`UPDATES_FLAG`] names it. The deployment therefore says which updates it takes, and
//! the installer and the chart name the ones their release brings.
//!
//! - **Once.** Each update leaves a row in the service's signed ledger, and one that has a
//!   row is never made again: a rule an administrator later removes stays removed.
//! - **Nothing of yours changes.** A rule is only ever added. Where the file already has a
//!   rule of any effect for the same role and action, that rule is kept and the update's
//!   is left out, so what was narrowed or denied stays so.
//! - **Whole or not at all.** The file as it was is kept beside it, the new one is read
//!   back before it is used, and it replaces the old in one rename.
//! - **It never stops a service.** An update that cannot be made is logged and the service
//!   starts with the rules it had, which permit less. A ledger that cannot be written is
//!   the exception, as everywhere.
//!
//! An update that is not named is not made; the service's log says it is waiting.

use std::path::{Path, PathBuf};

use audit_writer::{Action, Actor, AuditContext, AuditRecord, AuditWriter, LedgerStore};
use audit_writer::{RecordId, Resource, Timestamp};
use policy::{PolicySet, Rule};

use crate::policy_file::{parse_policy, render_policy_lines};

/// The option that names the updates to make: names separated by commas, or `none`.
pub const UPDATES_FLAG: &str = "policy-updates";
/// The value of [`UPDATES_FLAG`] that makes none.
const NONE: &str = "none";
/// What an update's ledger row says was done, before the update's name.
const ACTION: &str = "UPDATE policy";
/// The ledger row's resource.
const RESOURCE: &str = "policy.json";

/// Rules a release adds to one service's policy file.
#[derive(Debug, Clone, Copy)]
pub struct PolicyUpdate {
    /// What the deployment names it by. Never reused, and never removed from the list.
    pub name: &'static str,
    /// The service whose file it is for.
    pub service: &'static str,
    /// What it lets people do, for the log.
    pub why: &'static str,
    /// The rules, as a policy file.
    rules: &'static str,
}

/// Every update there has been, oldest first.
pub const POLICY_UPDATES: &[PolicyUpdate] = &[
    PolicyUpdate {
        name: "breakglass-alerts",
        service: "http-gateway",
        why: "security officers and auditors read break-glass alerts",
        rules: r#"{ "version": 1, "rules": [
            { "id": "security-officer-alerts", "role": "security-officer", "action": "ReadAlerts",
              "resource": "breakglass-alerts", "effect": "permit" },
            { "id": "auditor-alerts", "role": "auditor", "action": "ReadAlerts",
              "resource": "breakglass-alerts", "effect": "permit" } ] }"#,
    },
    PolicyUpdate {
        name: "bifrost-console",
        service: "bifrost-fleet",
        why: "operators and approvers read the fleet in the Bifrost console",
        rules: r#"{ "version": 1, "rules": [
            { "id": "gateway-channel", "role": "fabric-gateway", "action": "OpenChannel",
              "resource": "*", "effect": "permit" },
            { "id": "gateway-relay", "role": "fabric-gateway", "action": "Relay",
              "resource": "*", "effect": "permit" },
            { "id": "console-operator-read", "role": "operator", "action": "ReadFleet",
              "resource": "*", "effect": "permit" },
            { "id": "console-approver-read", "role": "approver", "action": "ReadFleet",
              "resource": "*", "effect": "permit" } ] }"#,
    },
];

/// Refuse a value of [`UPDATES_FLAG`] that names an update there has never been. One for
/// another service is allowed, so a deployment gives every service the same list.
pub fn check_updates(named: &str) -> Result<(), String> {
    if named == NONE {
        return Ok(());
    }
    for name in named.split(',') {
        if !POLICY_UPDATES.iter().any(|u| u.name == name) {
            return Err(format!(
                "--{UPDATES_FLAG}: there is no policy update '{name}'"
            ));
        }
    }
    Ok(())
}

/// The policy file at `path`, after the updates `named` (the value of [`UPDATES_FLAG`],
/// if given) that are for `service` and have no row in `writer`'s ledger. `say` is told
/// of each update made, not made or waiting. Call it with the state directory locked,
/// before anything reads the file.
pub fn read_updated<S: LedgerStore>(
    path: &Path,
    service: &str,
    named: Option<&str>,
    writer: &mut AuditWriter<S>,
    now: u64,
    say: &mut dyn FnMut(&str),
) -> Result<String, String> {
    read_with(POLICY_UPDATES, path, service, named, writer, now, say)
}

fn read_with<S: LedgerStore>(
    updates: &[PolicyUpdate],
    path: &Path,
    service: &str,
    named: Option<&str>,
    writer: &mut AuditWriter<S>,
    now: u64,
    say: &mut dyn FnMut(&str),
) -> Result<String, String> {
    let mut text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let chosen = |name: &str| named.is_some_and(|n| n.split(',').any(|n| n == name));
    for update in updates.iter().filter(|u| u.service == service) {
        let action = format!("{ACTION}: {}", update.name);
        if writer.entries().iter().any(|e| {
            e.record.action.0 == action
                && e.record.resource.0 == RESOURCE
                && e.record.actor.0 == service
        }) {
            continue;
        }
        // A file that does not parse is refused by whoever reads it next.
        let Ok(current) = parse_policy(&text) else {
            return Ok(text);
        };
        let (added, kept) = match plan(&current, update) {
            Ok(plan) => plan,
            Err(e) => {
                say(&format!(
                    "policy update '{}' was not made: {e}",
                    update.name
                ));
                continue;
            }
        };
        if !chosen(update.name) {
            if !added.is_empty() && named != Some(NONE) {
                say(&format!(
                    "policy update '{}' is waiting, so that {}: start with --{UPDATES_FLAG} {}",
                    update.name, update.why, update.name
                ));
            }
            continue;
        }
        let list = |rules: &[Rule]| {
            let ids: Vec<&str> = rules.iter().map(|r| r.id.0.as_str()).collect();
            if ids.is_empty() {
                "none".to_string()
            } else {
                ids.join(", ")
            }
        };
        let outcome = format!("added: {}; already ruled on: {}", list(&added), list(&kept));
        if !added.is_empty() {
            match write(path, &text, &current, added, update.name) {
                Ok(updated) => text = updated,
                Err(e) => {
                    say(&format!(
                        "policy update '{}' was not made: {e}",
                        update.name
                    ));
                    continue;
                }
            }
        }
        // After the file, so an update is never recorded and not made. A crash between
        // the two is put right here at the next start, before anything is served.
        writer
            .append(AuditRecord {
                id: RecordId(format!("AUD-{}", writer.entries().len())),
                actor: Actor(service.to_string()),
                action: Action(action),
                resource: Resource(RESOURCE.into()),
                ts: Timestamp(now.to_string()),
                context: AuditContext {
                    reason: Some(outcome.clone()),
                    ..AuditContext::default()
                },
            })
            .map_err(|e| format!("a policy update could not be audited: {e}"))?;
        say(&format!(
            "policy update '{}' is made; {outcome}",
            update.name
        ));
    }
    Ok(text)
}

/// The update's rules `current` says nothing about, and those it already rules on.
fn plan(current: &PolicySet, update: &PolicyUpdate) -> Result<(Vec<Rule>, Vec<Rule>), String> {
    let rules = parse_policy(update.rules).map_err(|e| e.to_string())?;
    let (kept, added): (Vec<Rule>, Vec<Rule>) = rules.rules().iter().cloned().partition(|new| {
        current
            .rules()
            .iter()
            .any(|r| r.role == new.role && r.action == new.action)
    });
    match added
        .iter()
        .find(|new| current.rules().iter().any(|r| r.id == new.id))
    {
        Some(taken) => Err(format!(
            "the file has another rule with the id \"{}\"; rename it and start again",
            taken.id.0
        )),
        None => Ok((added, kept)),
    }
}

/// Write `current` and `added` to `path`, keeping `before` beside it. Returns the text.
fn write(
    path: &Path,
    before: &str,
    current: &PolicySet,
    added: Vec<Rule>,
    name: &str,
) -> Result<String, String> {
    let at = |e: std::io::Error| format!("{}: {e}", path.display());
    let meta = std::fs::symlink_metadata(path).map_err(at)?;
    if !meta.is_file() {
        return Err(format!("{} is not a plain file", path.display()));
    }
    let mut rules = current.rules().to_vec();
    rules.extend(added);
    let wanted = PolicySet::new(rules).map_err(|e| e.to_string())?;
    let text = render_policy_lines(&wanted).map_err(|e| e.to_string())?;
    if parse_policy(&text).map_err(|e| e.to_string())?.rules() != wanted.rules() {
        return Err("the new file does not read back as written".into());
    }
    replace(&beside(path, &format!(".before-{name}")), before, &meta).map_err(at)?;
    replace(path, &text, &meta).map_err(at)?;
    Ok(text)
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Replace `path` in one rename, durably, with the permissions `like` has.
fn replace(path: &Path, text: &str, like: &std::fs::Metadata) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = beside(path, ".tmp");
    let mut file = std::fs::File::create(&tmp)?;
    file.set_permissions(like.permissions())?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, path)?;
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use audit_writer::{InMemoryLedger, LedgerId};
    use pqc_agility::backend::fips::{provider, FipsSig};
    use pqc_agility::{OsRng, SigId};

    const FLEET: &str = "bifrost-fleet";
    const CONSOLE: &str = "bifrost-console";
    const OLD: &str = r#"{ "version": 1, "rules": [
        { "id": "agent-check-in", "role": "fleet-agent", "action": "CheckIn",
          "resource": "*", "effect": "permit" } ] }"#;

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str, policy: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("policy-updates-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("policy.json"), policy).unwrap();
            Self(dir)
        }
        fn policy(&self) -> PathBuf {
            self.0.join("policy.json")
        }
        fn ids(&self) -> Vec<String> {
            let text = std::fs::read_to_string(self.policy()).unwrap();
            let policy = parse_policy(&text).unwrap();
            policy.rules().iter().map(|r| r.id.0.clone()).collect()
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn ledger() -> AuditWriter<InMemoryLedger> {
        let alg = SigId::MlDsa65;
        let (vk, sk) = provider()
            .sig_for(alg)
            .unwrap()
            .keypair(&mut OsRng)
            .unwrap();
        AuditWriter::new(
            InMemoryLedger::new(),
            Box::new(FipsSig::new(alg)),
            sk,
            vk,
            LedgerId("test".into()),
        )
    }

    /// Start `service` once: the text it would enforce, and what it said.
    fn start(
        dir: &Dir,
        named: Option<&str>,
        writer: &mut AuditWriter<InMemoryLedger>,
    ) -> (String, Vec<String>) {
        let mut said = Vec::new();
        let text = read_updated(&dir.policy(), FLEET, named, writer, 7, &mut |line| {
            said.push(line.to_string())
        })
        .unwrap();
        assert_eq!(text, std::fs::read_to_string(dir.policy()).unwrap());
        (text, said)
    }

    #[test]
    fn a_named_update_is_made_once_audited_and_the_old_file_kept() {
        let dir = Dir::new("once", OLD);
        let mut writer = ledger();
        let (_, said) = start(&dir, Some("breakglass-alerts,bifrost-console"), &mut writer);
        let all = [
            "agent-check-in",
            "gateway-channel",
            "gateway-relay",
            "console-operator-read",
            "console-approver-read",
        ];
        assert_eq!(dir.ids(), all);
        assert!(said[0].contains("is made"), "{said:?}");
        let kept = dir.0.join("policy.json.before-bifrost-console");
        assert_eq!(std::fs::read_to_string(kept).unwrap(), OLD);
        let row = &writer.entries()[0].record;
        assert_eq!(row.action.0, "UPDATE policy: bifrost-console");
        assert_eq!(row.actor.0, FLEET);
        assert!(row
            .context
            .reason
            .as_deref()
            .unwrap()
            .contains("gateway-relay"));

        // A rule removed afterwards stays removed.
        std::fs::write(dir.policy(), OLD).unwrap();
        let (_, said) = start(&dir, Some(CONSOLE), &mut writer);
        assert_eq!(dir.ids(), ["agent-check-in"]);
        assert!(said.is_empty(), "{said:?}");
        assert_eq!(writer.entries().len(), 1);
    }

    #[test]
    fn an_update_not_named_waits_and_none_is_silent() {
        let dir = Dir::new("waits", OLD);
        let mut writer = ledger();
        let (text, said) = start(&dir, None, &mut writer);
        assert_eq!(text, OLD);
        assert!(said[0].contains("is waiting"), "{said:?}");
        assert!(start(&dir, Some("none"), &mut writer).1.is_empty());
        assert!(writer.entries().is_empty());
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn a_rule_the_file_already_has_for_a_role_and_action_is_kept() {
        // One narrowed, one denied, each under an id of its own.
        let mine = r#"{ "version": 1, "rules": [
            { "id": "mine", "role": "operator", "action": "ReadFleet",
              "resource": "one-fleet", "effect": "permit" },
            { "id": "never", "role": "approver", "action": "ReadFleet",
              "resource": "*", "effect": "deny" } ] }"#;
        let dir = Dir::new("kept", mine);
        let mut writer = ledger();
        start(&dir, Some(CONSOLE), &mut writer);
        assert_eq!(
            dir.ids(),
            ["mine", "never", "gateway-channel", "gateway-relay"]
        );
        let reason = writer.entries()[0].record.context.reason.clone().unwrap();
        assert!(
            reason.ends_with("already ruled on: console-operator-read, console-approver-read"),
            "{reason}"
        );
    }

    #[test]
    fn a_file_that_already_has_the_rules_is_recorded_and_left_alone() {
        let dir = Dir::new("has", POLICY_UPDATES[1].rules);
        let mut writer = ledger();
        assert_eq!(
            start(&dir, Some(CONSOLE), &mut writer).0,
            POLICY_UPDATES[1].rules
        );
        assert_eq!(writer.entries().len(), 1);
    }

    #[test]
    fn an_update_that_cannot_be_made_changes_nothing_and_is_tried_again() {
        let taken = r#"{ "version": 1, "rules": [
            { "id": "gateway-relay", "role": "someone", "action": "Else",
              "resource": "*", "effect": "permit" } ] }"#;
        let dir = Dir::new("taken", taken);
        let mut writer = ledger();
        for _ in 0..2 {
            let (text, said) = start(&dir, Some(CONSOLE), &mut writer);
            assert_eq!(text, taken);
            assert!(said[0].contains("was not made"), "{said:?}");
        }
        assert!(writer.entries().is_empty());
        // A file that is not a policy is left for the service to refuse.
        std::fs::write(dir.policy(), "{").unwrap();
        assert_eq!(start(&dir, Some(CONSOLE), &mut writer).0, "{");
    }

    #[test]
    fn only_updates_there_have_been_can_be_named() {
        assert!(check_updates("none").is_ok());
        assert!(check_updates("breakglass-alerts,bifrost-console").is_ok());
        for bad in ["", "all", "bifrost-console,", "none,bifrost-console"] {
            assert!(check_updates(bad).is_err(), "{bad}");
        }
    }

    /// A new enclosure's files have every update's rules, word for word, and every
    /// deployment names every update.
    #[test]
    fn the_shipped_files_and_deployments_carry_every_update() {
        let deploy = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy");
        let read = |name: &str| std::fs::read_to_string(deploy.join(name)).unwrap();
        for update in POLICY_UPDATES {
            let file = match update.service {
                FLEET => "compose/fleet-policy.json",
                _ => "compose/core-policy.json",
            };
            let shipped = parse_policy(&read(file)).unwrap();
            for rule in parse_policy(update.rules).unwrap().rules() {
                assert!(shipped.rules().contains(rule), "{file}: {}", rule.id.0);
            }
        }
        let names: Vec<&str> = POLICY_UPDATES.iter().map(|u| u.name).collect();
        let all = names.join(",");
        for file in [
            "compose/compose.yaml",
            "installer/mg-install",
            "k8s/enclosure.yaml",
        ] {
            assert!(read(file).contains(&all), "{file} does not name {all}");
        }
    }
}
