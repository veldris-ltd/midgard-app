//! Microsoft's identity tokens: read, checked, and reduced to who signed in. [RF-IAM-4]
//!
//! Every check is made here and every one must pass: an RS256 signature under one of
//! the organisation's published keys, the issuer, the application the token is for, the
//! organisation, its times, and the nonce this sign-in was started with. A person is
//! `tid` and `oid`, which Microsoft never reassigns; the name and account beside them
//! are for people to read, and decide nothing. Roles and groups in the token are not
//! read at all: Midgard's administrators say what someone may do.

use iam::enc::unb64url;

use super::rs256;
use crate::json::{parse, Json};

/// The one place organisations sign in at.
pub const HOST: &str = "login.microsoftonline.com";
/// How far Microsoft's clock and this one may differ, in seconds.
const SKEW: i64 = 120;
/// The longest token read.
const MAX_TOKEN_BYTES: usize = 64 * 1024;

/// A public key an organisation's tokens are signed with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    id: String,
    modulus: Vec<u8>,
    exponent: Vec<u8>,
    issuer: Option<String>,
}

impl Key {
    /// Whether this is the key named `id`.
    pub fn is(&self, id: &str) -> bool {
        self.id == id
    }
}

/// Who Microsoft says signed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// Their organisation.
    pub tenant: String,
    /// Their identifier in it, never reassigned.
    pub object: String,
    /// Their name, to show.
    pub name: String,
    /// Their account, to show: it can change hands, so it decides nothing.
    pub account: String,
    /// Whether Microsoft says they passed multi-factor authentication.
    pub mfa: bool,
}

/// The issuer of `tenant`'s tokens.
pub fn issuer(tenant: &str) -> String {
    format!("https://{HOST}/{tenant}/v2.0")
}

/// The signing keys in a key set; those that are not RSA signing keys are passed over.
pub fn read_keys(text: &str) -> Result<Vec<Key>, String> {
    let doc = parse(text).map_err(|e| format!("the key set is not JSON: {e}"))?;
    let Some(Json::Arr(items)) = doc.get("keys") else {
        return Err("the key set has no keys".into());
    };
    let keys: Vec<Key> = items
        .iter()
        .filter(|k| k.str_field("kty") == Some("RSA"))
        .filter(|k| k.str_field("use").is_none_or(|u| u == "sig"))
        .filter_map(|k| {
            Some(Key {
                id: k.str_field("kid")?.to_string(),
                modulus: unb64url(k.str_field("n")?)?,
                exponent: unb64url(k.str_field("e")?)?,
                issuer: k.str_field("issuer").map(str::to_string),
            })
        })
        .collect();
    if keys.is_empty() {
        return Err("the key set has no RSA signing key".into());
    }
    Ok(keys)
}

/// The id of the key `token` says it is signed with, so a new one can be fetched.
pub fn key_id(token: &str) -> Option<String> {
    let header = parse(&String::from_utf8(unb64url(token.split('.').next()?)?).ok()?).ok()?;
    header.str_field("kid").map(str::to_string)
}

/// Who `token` says signed in to `tenant` for application `client`, having started with
/// `nonce`, if every check passes at `now`. The error is for the gateway's own log.
pub fn verify(
    token: &str,
    keys: &[Key],
    tenant: &str,
    client: &str,
    nonce: &str,
    now: u64,
) -> Result<Identity, String> {
    if token.len() > MAX_TOKEN_BYTES {
        return Err("the token is too long".into());
    }
    let parts: Vec<&str> = token.split('.').collect();
    let [header, payload, signature] = parts[..] else {
        return Err("the token is not three parts".into());
    };
    let read = |part: &str, what: &str| {
        unb64url(part)
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|t| parse(&t).ok())
            .ok_or_else(|| format!("the token's {what} does not read"))
    };
    let header_json = read(header, "header")?;
    // The algorithm is ours to say, not the token's: anything else is refused.
    if header_json.str_field("alg") != Some("RS256") {
        return Err("the token is not signed with RS256".into());
    }
    let expected = issuer(tenant);
    let key = header_json
        .str_field("kid")
        .and_then(|id| keys.iter().find(|k| k.is(id)))
        .ok_or("the token names no key of the organisation")?;
    if let Some(of) = &key.issuer {
        if of.replace("{tenantid}", tenant) != expected {
            return Err("the token's key belongs to another organisation".into());
        }
    }
    let signature = unb64url(signature).ok_or("the token's signature does not read")?;
    let signed = &token.as_bytes()[..header.len() + 1 + payload.len()];
    if !rs256::verify(&key.modulus, &key.exponent, signed, &signature) {
        return Err("the token's signature does not verify".into());
    }

    let claims = read(payload, "claims")?;
    let is = |claim: &str, value: &str| {
        if claims.str_field(claim) == Some(value) {
            Ok(())
        } else {
            Err(format!("the token's {claim} is not the one expected"))
        }
    };
    is("iss", &expected)?;
    is("aud", client)?;
    is("tid", tenant)?;
    is("ver", "2.0")?;
    is("nonce", nonce)?;
    let time = |claim: &str| {
        claims
            .get(claim)
            .and_then(Json::as_i64)
            .ok_or_else(|| format!("the token has no {claim}"))
    };
    let now = i64::try_from(now).map_err(|_| "the clock is wrong")?;
    if time("exp")? <= now - SKEW {
        return Err("the token has expired".into());
    }
    if time("nbf")? > now + SKEW || time("iat")? > now + SKEW {
        return Err("the token is dated ahead of this server's clock".into());
    }
    let object = claims
        .str_field("oid")
        .filter(|o| is_guid(o))
        .ok_or("the token does not say who signed in")?;
    let shown = |claim: &str| {
        let text = claims.str_field(claim).unwrap_or_default();
        text.chars()
            .filter(|c| !c.is_control())
            .take(128)
            .collect::<String>()
    };
    let mfa = matches!(claims.get("amr"), Some(Json::Arr(methods))
        if methods.iter().any(|m| m.as_str() == Some("mfa")));
    Ok(Identity {
        tenant: tenant.to_string(),
        object: object.to_string(),
        name: shown("name"),
        account: shown("preferred_username"),
        mfa,
    })
}

/// Whether `text` is a lower-case GUID, as Microsoft writes tenants, applications and
/// people.
pub fn is_guid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

#[cfg(test)]
mod tests {
    use super::super::rs256::testing;
    use super::*;
    use iam::enc::b64url;

    const TENANT: &str = "11111111-2222-3333-4444-555555555555";
    const CLIENT: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    const OBJECT: &str = "99999999-8888-7777-6666-555555555555";
    const NOW: u64 = 1_800_000_000;

    fn keys() -> Vec<Key> {
        read_keys(&format!(
            r#"{{"keys":[{{"kty":"EC","kid":"x"}},{{"kty":"RSA","use":"sig","kid":"k1","n":"{}","e":"AQAB",
               "issuer":"https://{HOST}/{{tenantid}}/v2.0"}}]}}"#,
            b64url(&testing::modulus())
        ))
        .unwrap()
    }

    fn claims() -> String {
        format!(
            r#"{{"iss":"https://{HOST}/{TENANT}/v2.0","aud":"{CLIENT}","tid":"{TENANT}","ver":"2.0","nonce":"n1","iat":{NOW},"nbf":{NOW},"exp":{},"oid":"{OBJECT}","name":"Olivia","preferred_username":"olivia@example.org","amr":["pwd","mfa"],"roles":["admin"]}}"#,
            NOW + 3600
        )
    }

    fn token(header: &str, claims: &str) -> String {
        let signed = format!(
            "{}.{}",
            b64url(header.as_bytes()),
            b64url(claims.as_bytes())
        );
        let signature = b64url(&testing::sign(signed.as_bytes()));
        format!("{signed}.{signature}")
    }

    const HEADER: &str = r#"{"typ":"JWT","alg":"RS256","kid":"k1"}"#;

    fn check(token: &str, now: u64) -> Result<Identity, String> {
        verify(token, &keys(), TENANT, CLIENT, "n1", now)
    }

    #[test]
    fn a_good_token_says_who_signed_in() {
        let who = check(&token(HEADER, &claims()), NOW).unwrap();
        assert_eq!((who.tenant.as_str(), who.object.as_str()), (TENANT, OBJECT));
        assert_eq!(who.account, "olivia@example.org");
        assert!(who.mfa);
        assert_eq!(key_id(&token(HEADER, "{}")).as_deref(), Some("k1"));
        let once = claims().replace(r#","mfa"]"#, "]");
        assert!(!check(&token(HEADER, &once), NOW).unwrap().mfa);
    }

    #[test]
    fn every_claim_that_is_not_ours_is_refused() {
        // [AC-RF-IAM-4b]
        let other = "11111111-2222-3333-4444-000000000000";
        for (from, to) in [
            (format!("/{TENANT}/v2.0"), format!("/{other}/v2.0")),
            (
                format!(r#""aud":"{CLIENT}""#),
                format!(r#""aud":"{other}""#),
            ),
            (
                format!(r#""tid":"{TENANT}""#),
                format!(r#""tid":"{other}""#),
            ),
            (r#""ver":"2.0""#.into(), r#""ver":"1.0""#.into()),
            (r#""nonce":"n1""#.into(), r#""nonce":"n2""#.into()),
            (r#""nonce":"n1","#.into(), String::new()),
            (format!(r#""oid":"{OBJECT}""#), r#""oid":"me""#.into()),
            (format!(r#""oid":"{OBJECT}","#), String::new()),
            (format!(r#""exp":{}"#, NOW + 3600), r#""exp":"9""#.into()),
        ] {
            let bad = claims().replacen(&from, &to, 1);
            assert_ne!(bad, claims(), "{from}");
            assert!(check(&token(HEADER, &bad), NOW).is_err(), "{to}");
        }
    }

    #[test]
    fn times_are_checked_with_a_little_give() {
        let t = token(HEADER, &claims());
        assert!(check(&t, NOW + 3600 + 60).is_ok());
        assert!(check(&t, NOW + 3600 + 121).is_err());
        assert!(check(&t, NOW - 60).is_ok());
        assert!(check(&t, NOW - 121).is_err());
    }

    #[test]
    fn a_token_signed_any_other_way_is_refused() {
        for header in [
            r#"{"alg":"none","kid":"k1"}"#,
            r#"{"alg":"HS256","kid":"k1"}"#,
            r#"{"alg":"RS256","kid":"k2"}"#,
            r#"{"alg":"RS256"}"#,
        ] {
            assert!(check(&token(header, &claims()), NOW).is_err(), "{header}");
        }
        let good = token(HEADER, &claims());
        let parts: Vec<&str> = good.split('.').collect();
        let swapped = claims().replace("olivia@", "mallory@");
        assert!(check(
            &format!("{}.{}.{}", parts[0], b64url(swapped.as_bytes()), parts[2]),
            NOW
        )
        .is_err());
        assert!(check(&format!("{}.{}.", parts[0], parts[1]), NOW).is_err());
        assert!(check(&format!("{good}.x"), NOW).is_err());
        assert!(check("", NOW).is_err());
        // A key published for another organisation signs nothing here.
        let mut foreign = keys();
        foreign[0].issuer = Some(issuer("11111111-2222-3333-4444-000000000000"));
        assert!(verify(&good, &foreign, TENANT, CLIENT, "n1", NOW).is_err());
    }

    #[test]
    fn a_guid_is_a_guid() {
        assert!(is_guid(TENANT));
        for bad in [
            "",
            "common",
            "11111111-2222-3333-4444-55555555555",
            "11111111-2222-3333-4444-55555555555G",
            "111111112222-3333-4444-5555-55555555",
        ] {
            assert!(!is_guid(bad), "{bad}");
        }
    }
}
