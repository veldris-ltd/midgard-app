//! The principal lifecycle at the identity layer: the second factor is mandatory
//! (AMN-CRY-005); a principal can be disabled, have every session ended and be removed,
//! durably (AMN-CRY-004); tokens name their audience and signing key, and a verifier
//! refuses another audience, another issuer or an unknown key while a rotated-out key
//! keeps verifying (AMN-CRY-020). [AC-RF-IAM-1a] [AC-RF-IAM-1c] [RC-29] [NFR-SEC-2]
#![cfg(feature = "backend-fips")]

use std::collections::BTreeSet;

use iam::{
    key_id, verify_token, verify_token_for, AuthError, Authenticator, Credentials,
    DurableDirectory, Enrollment, Idp, InMemoryDirectory, MfaProof, PasswordHasher, Pbkdf2Hasher,
    TokenError, TokenExpectations, TotpSecret, UserRecord, GATEWAY_AUDIENCE,
};
use kms::{Kms, KmsSealer, SoftwareTrustRoot};
use policy::{ClassificationLevel, Clearance, Purpose, Role};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::{OsRng, Rng};

const NOW: u64 = 1_700_000_000;
const TTL: u64 = 3_600;
const PASSWORD: &[u8] = b"correct horse battery staple";

struct SeedRng(u64);
impl Rng for SeedRng {
    fn fill(&mut self, buf: &mut [u8]) {
        for b in buf {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            *b = (self.0 >> 33) as u8;
        }
    }
}

fn sealer() -> Box<KmsSealer<SoftwareTrustRoot>> {
    let provider = fips_provider();
    let root = SoftwareTrustRoot::generate(&provider, "lifecycle-root", &mut SeedRng(11)).unwrap();
    Box::new(KmsSealer::new(Kms::new(provider, root)))
}

fn purpose() -> Purpose {
    Purpose("investigation".into())
}

fn user() -> UserRecord {
    UserRecord {
        roles: [Role("analyst".into())].into_iter().collect(),
        clearance: Clearance {
            level: ClassificationLevel::SECRET,
            compartments: BTreeSet::new(),
        },
        purposes: [purpose()].into_iter().collect(),
    }
}

fn totp() -> TotpSecret {
    TotpSecret::new(b"a-shared-totp-secret-32-bytes-xx".to_vec())
}

fn enrollment(hasher: &Pbkdf2Hasher, totp: Option<TotpSecret>) -> Enrollment {
    Enrollment {
        user: user(),
        credentials: Credentials {
            password_hash: hasher.hash(PASSWORD),
            totp,
            ..Credentials::default()
        },
    }
}

fn scratch(tag: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "iam-lifecycle-{tag}-{}.journal",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    path
}

/// AMN-CRY-005: a password-only directory entry is refused at login, even with the
/// right password and no matter what it is cleared for; only the development
/// allowance admits it. [AC-RF-IAM-1a]
#[test]
fn a_password_only_entry_is_refused_at_login() {
    let idp = Idp::generate("idp", &mut OsRng).unwrap();
    let hasher = Pbkdf2Hasher::new(1_000);
    let mut dir = InMemoryDirectory::new();
    dir.enroll("pat", enrollment(&hasher, None));

    let auth = Authenticator::new(&idp, &dir, &hasher);
    for mfa in [MfaProof::None, MfaProof::Totp("123456".into())] {
        assert_eq!(
            auth.authenticate("pat", PASSWORD, mfa, purpose(), NOW, TTL),
            Err(AuthError::MfaRequired)
        );
    }
    // A wrong password is still a wrong password first.
    assert_eq!(
        auth.authenticate("pat", b"wrong", MfaProof::None, purpose(), NOW, TTL),
        Err(AuthError::BadPassword)
    );
    let dev = Authenticator::new(&idp, &dir, &hasher).allow_password_only_for_development(true);
    assert!(dev
        .authenticate("pat", PASSWORD, MfaProof::None, purpose(), NOW, TTL)
        .is_ok());
}

/// AMN-CRY-004: a disabled principal cannot log in with every factor right, and no
/// token of theirs opens a session; re-enabling restores both. Durable across a
/// restart. [AC-RF-IAM-1c]
#[test]
fn a_disabled_principal_cannot_log_in_and_survives_a_restart_disabled() {
    let path = scratch("disable");
    let idp = Idp::generate("idp", &mut OsRng).unwrap();
    let hasher = Pbkdf2Hasher::new(1_000);
    let secret = totp();
    {
        let mut dir = DurableDirectory::open(&path, sealer()).unwrap();
        dir.enroll("dana", enrollment(&hasher, Some(secret.clone())))
            .unwrap();
        assert!(dir.get("dana").unwrap().credentials.admits_session(0));
        assert_eq!(dir.set_disabled("dana", true).unwrap(), true);
        assert_eq!(dir.set_disabled("nobody", true).unwrap(), false);
    }
    let mut dir = DurableDirectory::open(&path, sealer()).unwrap();
    let entry = dir.get("dana").unwrap();
    assert!(entry.credentials.disabled, "the disablement was journalled");
    assert!(!entry.credentials.admits_session(0));
    let code = MfaProof::Totp(secret.code_at(NOW));
    assert_eq!(
        Authenticator::new(&idp, &dir, &hasher).authenticate(
            "dana",
            PASSWORD,
            code,
            purpose(),
            NOW,
            TTL
        ),
        Err(AuthError::Disabled)
    );

    assert_eq!(dir.set_disabled("dana", false).unwrap(), true);
    let code = MfaProof::Totp(secret.code_at(NOW));
    assert!(Authenticator::new(&idp, &dir, &hasher)
        .authenticate("dana", PASSWORD, code, purpose(), NOW, TTL)
        .is_ok());
    let _ = std::fs::remove_file(&path);
}

/// AMN-CRY-004: ending a subject's sessions raises their generation; a token minted
/// before carries the old one and no longer opens a session, one minted after does.
/// [AC-RF-IAM-1c]
#[test]
fn revoking_sessions_ends_every_earlier_token() {
    let path = scratch("revoke");
    let idp = Idp::generate("idp", &mut OsRng).unwrap();
    let hasher = Pbkdf2Hasher::new(1_000);
    let secret = totp();
    let mut dir = DurableDirectory::open(&path, sealer()).unwrap();
    dir.enroll("rui", enrollment(&hasher, Some(secret.clone())))
        .unwrap();

    let login = |dir: &DurableDirectory, at: u64| {
        Authenticator::new(&idp, dir, &hasher)
            .authenticate(
                "rui",
                PASSWORD,
                MfaProof::Totp(secret.code_at(at)),
                purpose(),
                at,
                TTL,
            )
            .unwrap()
    };
    let before = login(&dir, NOW);
    let claims = verify_token(idp.provider(), idp.verifying_key(), &before, NOW).unwrap();
    assert_eq!(claims.generation, 0);

    assert_eq!(dir.revoke_sessions("rui").unwrap(), Some(1));
    assert_eq!(dir.revoke_sessions("nobody").unwrap(), None);
    drop(dir);
    let dir = DurableDirectory::open(&path, sealer()).unwrap();
    let credentials = &dir.get("rui").unwrap().credentials;
    assert!(!credentials.admits_session(claims.generation));

    let after = login(&dir, NOW + 60);
    let fresh = verify_token(idp.provider(), idp.verifying_key(), &after, NOW + 60).unwrap();
    assert_eq!(fresh.generation, 1);
    assert!(credentials.admits_session(fresh.generation));
    let _ = std::fs::remove_file(&path);
}

/// AMN-CRY-004: a removed principal is gone after a restart, and a principal enrolled
/// later under the same name starts past every generation the removed one had, so no
/// token of the removed principal opens a session for the new one. [AC-RF-IAM-1c]
#[test]
fn a_removed_principal_stays_removed_and_their_tokens_never_transfer() {
    let path = scratch("remove");
    let hasher = Pbkdf2Hasher::new(1_000);
    {
        let mut dir = DurableDirectory::open(&path, sealer()).unwrap();
        dir.enroll("rob", enrollment(&hasher, Some(totp())))
            .unwrap();
        assert_eq!(dir.revoke_sessions("rob").unwrap(), Some(1));
        assert_eq!(dir.remove("rob").unwrap(), true);
        assert_eq!(dir.remove("rob").unwrap(), false);
        assert!(dir.get("rob").is_none());
    }
    let mut dir = DurableDirectory::open(&path, sealer()).unwrap();
    assert!(dir.get("rob").is_none(), "the removal was journalled");
    dir.enroll("rob", enrollment(&hasher, Some(totp())))
        .unwrap();
    let generation = dir.get("rob").unwrap().credentials.generation;
    assert_eq!(generation, 2);
    for old in 0..2 {
        assert!(!dir.get("rob").unwrap().credentials.admits_session(old));
    }
    drop(dir);
    let dir = DurableDirectory::open(&path, sealer()).unwrap();
    assert_eq!(dir.get("rob").unwrap().credentials.generation, 2);

    let mut memory = InMemoryDirectory::new();
    memory.enroll("rob", enrollment(&hasher, Some(totp())));
    assert!(memory.remove("rob").is_some());
    memory.enroll("rob", enrollment(&hasher, Some(totp())));
    assert!(!iam::Directory::enrollment(&memory, "rob")
        .unwrap()
        .credentials
        .admits_session(0));
    let _ = std::fs::remove_file(&path);
}

/// AMN-CRY-020: a token minted for another audience, or by another issuer id, is
/// refused by a verifier expecting this one; a key it does not hold is refused; and
/// during a rotation the previous key keeps verifying the tokens it signed. Token and
/// certificate signing use different keys. [NFR-SEC-2]
#[test]
fn tokens_are_checked_for_issuer_audience_and_key() {
    let hasher = Pbkdf2Hasher::new(1_000);
    let mut dir = InMemoryDirectory::new();
    dir.enroll("ann", enrollment(&hasher, Some(totp())));
    let user = user();

    let idp = Idp::generate("enclave-a", &mut OsRng).unwrap();
    assert!(idp.token_key_is_separate());
    assert_ne!(idp.verifying_key(), idp.ca_verifying_key());
    assert_ne!(&idp.trust_anchor().ca_key, idp.verifying_key());
    let keys = [idp.verifying_key().clone()];
    let expect = TokenExpectations {
        keys: &keys,
        issuer: "enclave-a",
        audience: GATEWAY_AUDIENCE,
    };
    let token = idp.mint_token("ann", &user, purpose(), NOW, TTL).unwrap();
    let claims = verify_token_for(idp.provider(), &expect, &token, NOW).unwrap();
    assert_eq!(claims.audience, GATEWAY_AUDIENCE);
    assert_eq!(claims.key_id, key_id(idp.verifying_key()));

    // Another audience.
    let elsewhere = Idp::generate("enclave-a", &mut OsRng)
        .unwrap()
        .with_audience("another-service");
    let keys_b = [elsewhere.verifying_key().clone()];
    let token_b = elsewhere
        .mint_token("ann", &user, purpose(), NOW, TTL)
        .unwrap();
    assert_eq!(
        verify_token_for(
            idp.provider(),
            &TokenExpectations {
                keys: &keys_b,
                ..expect
            },
            &token_b,
            NOW
        ),
        Err(TokenError::WrongAudience)
    );
    // Another issuer id.
    let other_issuer = Idp::generate("enclave-b", &mut OsRng).unwrap();
    let keys_c = [other_issuer.verifying_key().clone()];
    let token_c = other_issuer
        .mint_token("ann", &user, purpose(), NOW, TTL)
        .unwrap();
    assert_eq!(
        verify_token_for(
            idp.provider(),
            &TokenExpectations {
                keys: &keys_c,
                ..expect
            },
            &token_c,
            NOW
        ),
        Err(TokenError::WrongIssuer)
    );
    // A key the verifier does not hold.
    assert_eq!(
        verify_token_for(idp.provider(), &expect, &token_c, NOW),
        Err(TokenError::UnknownKey)
    );

    // Rotation: the new token key signs from now on; the verifier holds both keys
    // until the last token of the old one expires, so old and new verify.
    let ca = Idp::generate("enclave-a", &mut OsRng).unwrap();
    let (new_vk, new_sk) = fips_provider()
        .sig_for(iam::IDP_SIG_ALG)
        .unwrap()
        .keypair(&mut OsRng)
        .unwrap();
    let (ca_vk, ca_sk) = fips_provider()
        .sig_for(iam::IDP_SIG_ALG)
        .unwrap()
        .keypair(&mut OsRng)
        .unwrap();
    drop(ca);
    let rotated = Idp::from_keys("enclave-a", ca_vk, ca_sk, new_vk.clone(), new_sk).unwrap();
    let new_token = rotated
        .mint_token("ann", &user, purpose(), NOW, TTL)
        .unwrap();
    let both = [new_vk, idp.verifying_key().clone()];
    let during = TokenExpectations {
        keys: &both,
        ..expect
    };
    assert!(verify_token_for(idp.provider(), &during, &new_token, NOW).is_ok());
    assert!(verify_token_for(idp.provider(), &during, &token, NOW).is_ok());
    // After the overlap the old key is dropped, and its tokens with it.
    let after = [both[0].clone()];
    assert_eq!(
        verify_token_for(
            idp.provider(),
            &TokenExpectations {
                keys: &after,
                ..expect
            },
            &token,
            NOW
        ),
        Err(TokenError::UnknownKey)
    );
}

/// Undo percent-encoding, as an authenticator's URI parser does.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

/// AMN-CRY-045: a subject and issuer holding URI-reserved characters yield a
/// provisioning URI that a parser splits back into exactly the label, secret and
/// parameters intended; the enrolment alphabet refuses such subjects anyway. [RC-29]
#[test]
fn a_totp_uri_with_reserved_characters_round_trips() {
    let secret = totp();
    let account = "eve?secret=AAAA&x=#y:z/w %";
    let issuer = "Mid gard&Co";
    let uri = secret.provisioning_uri(issuer, account);
    let rest = uri.strip_prefix("otpauth://totp/").unwrap();
    assert!(!rest.contains('#'));
    let (label, query) = rest.split_once('?').unwrap();
    let (label_issuer, label_account) = label.split_once(':').unwrap();
    assert_eq!(percent_decode(label_issuer), issuer);
    assert_eq!(percent_decode(label_account), account);
    let params: Vec<(String, String)> = query
        .split('&')
        .map(|kv| {
            let (k, v) = kv.split_once('=').unwrap();
            (k.to_string(), percent_decode(v))
        })
        .collect();
    let keys: Vec<&str> = params.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(keys, ["secret", "issuer", "algorithm", "digits", "period"]);
    assert_eq!(params[1].1, issuer);
    assert_ne!(params[0].1, "AAAA", "the account cannot inject a secret");

    assert!(iam::valid_subject("olivia.smith@ops-1"));
    for bad in [
        "",
        "eve?x",
        "a b",
        "a&b",
        "a#b",
        "a/b",
        "a:b",
        &"x".repeat(65),
    ] {
        assert!(!iam::valid_subject(bad), "{bad:?}");
    }
}
