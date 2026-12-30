//! What the gateway can say of itself, for the console's platform pages: how long it has
//! run, whether it is ready, the requests it has served, the room left on its state
//! volume, the public keys its signatures are checked under, its mesh certificate, and
//! the calls it answers. [AC-M-4] [RC-33]
//!
//! Every figure is this process's own, read when it is asked for. Of a key, only the
//! SHA-256 of its public half is given, the fingerprint a trust bundle records. Users,
//! private keys and their custody, and other services' state are not here: the first are
//! administration, and the others the gateway does not know. [NFR-SEC-2]

use pq_mtls::IdentityCert;
use pqc_agility::hash::sha256;
use pqc_agility::VerifyingKey;
use service_runtime::volume::VolumeSpace;
use telemetry::MetricsRegistry;

use crate::json::Json;

/// The path the facts are served at.
pub const PATH: &str = "/api/v1/server";

/// The gateway's certificate for the PQ-mTLS mesh, by its terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeshCertificate {
    service: String,
    serial: u64,
    from: u64,
    until: u64,
}

impl From<&IdentityCert> for MeshCertificate {
    fn from(cert: &IdentityCert) -> Self {
        MeshCertificate {
            service: cert.identity.id.0.clone(),
            serial: cert.terms.serial,
            from: cert.terms.not_before,
            until: cert.terms.not_after,
        }
    }
}

impl MeshCertificate {
    pub(crate) fn to_json(&self) -> Json {
        Json::obj(vec![
            ("service", Json::s(&self.service)),
            ("serial", seconds(self.serial)),
            ("from", seconds(self.from)),
            ("until", seconds(self.until)),
        ])
    }
}

/// A whole number as JSON holds it.
pub(crate) fn seconds(n: u64) -> Json {
    Json::Int(i64::try_from(n).unwrap_or(i64::MAX))
}

/// The public key `signs` is checked under, by its algorithm and fingerprint.
pub(crate) fn key(signs: &str, key: &VerifyingKey) -> Json {
    let fingerprint = crate::hex_encode(&sha256(key.as_bytes()));
    Json::obj(vec![
        ("signs", Json::s(signs)),
        ("alg", Json::s(key.alg().as_str())),
        ("fingerprint", Json::s(&format!("sha256:{fingerprint}"))),
    ])
}

/// The state volume as last measured, or null where it is not: a gateway in memory, or
/// a volume that cannot be read.
pub(crate) fn storage(metrics: &MetricsRegistry) -> Json {
    let bytes = |name| metrics.gauge_value(name, &[]).map(|v| v as u64);
    match (
        bytes("state_volume_size_bytes"),
        bytes("state_volume_available_bytes"),
    ) {
        (Some(size), Some(available)) => Json::obj(vec![
            ("size", seconds(size)),
            ("available", seconds(available)),
            ("low", Json::Bool(VolumeSpace { size, available }.is_low())),
        ]),
        _ => Json::Null,
    }
}

/// Who may make a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    /// Anyone who can reach the gateway.
    Anyone,
    /// A signed-in user, whom policy must also permit.
    SignedIn,
    /// An administrator, by passkey.
    Administrator,
}

fn access(method: &str, path: &str) -> Access {
    if method == "POST" && path.starts_with("/api/v1/admin/") {
        return Access::Administrator;
    }
    let open = matches!(
        path,
        "/" | "/metrics"
            | "/api/v1/health"
            | "/api/v1/ready"
            | "/api/v1/login"
            | "/api/v1/activate"
            | "/api/v1/session/arrive"
    );
    if open || path.starts_with("/api/v1/auth/") {
        Access::Anyone
    } else {
        Access::SignedIn
    }
}

/// The calls answered here, of `routes`: those `serves` says this gateway has something
/// behind.
pub(crate) fn calls(
    routes: impl Iterator<Item = (&'static str, &'static str)>,
    serves: impl Fn(&str) -> bool,
) -> Json {
    Json::Arr(
        routes
            .filter(|(_, path)| serves(path))
            .map(|(method, path)| {
                let access = match access(method, path) {
                    Access::Anyone => "anyone",
                    Access::SignedIn => "signed-in",
                    Access::Administrator => "administrator",
                };
                Json::obj(vec![
                    ("method", Json::s(method)),
                    ("path", Json::s(path)),
                    ("access", Json::s(access)),
                ])
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The room on the volume is what was measured, and null before it is.
    #[test]
    fn storage_is_null_until_measured() {
        let metrics = MetricsRegistry::new();
        assert_eq!(storage(&metrics), Json::Null);
        metrics.set_gauge("state_volume_size_bytes", &[], 100.0);
        assert_eq!(storage(&metrics), Json::Null);
        metrics.set_gauge("state_volume_available_bytes", &[], 40.0);
        assert_eq!(
            storage(&metrics).encode(),
            r#"{"size":100,"available":40,"low":false}"#
        );
    }

    /// A certificate is given by its terms.
    #[test]
    fn a_certificate_says_when_it_ends() {
        let certificate = MeshCertificate {
            service: "http-gateway".into(),
            serial: 7,
            from: 10,
            until: 20,
        };
        assert_eq!(
            certificate.to_json().encode(),
            r#"{"service":"http-gateway","serial":7,"from":10,"until":20}"#
        );
    }
}
