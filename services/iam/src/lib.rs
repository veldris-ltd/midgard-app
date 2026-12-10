//! # iam — Identity & Access
//!
//! A self-contained, **fully offline** IdP for the Midgard enclosure. It is both
//! the mesh certificate authority (certifying workload identities for PQ-mTLS
//! mutual auth) and the issuer of **PQ-signed access tokens** (ML-DSA / FIPS 204).
//! No database and no outbound network: identities live in an in-memory store and
//! tokens are signed locally, so the IdP runs air-gapped. [NFR-SEC-2] [NFR-PRV-1]
//!
//! Verification is decoupled from issuance — any consumer (e.g. the gateway) can
//! verify a token or certificate with only the issuer's verifying key
//! ([`Idp::verifying_key`] / [`Idp::trust_anchor`]) and a crypto provider.

pub mod auth;
pub mod directory;
pub mod enc;
pub mod federation;
pub mod idp;
pub mod mesh_ca;
pub mod mfa;
pub mod oidc;
pub mod password;
pub mod revocation;
pub mod store;
pub mod token;

pub use auth::{
    AuthError, AuthOutcome, Authenticator, Login, MfaProof, PasswordUpgrade,
    UpgradingAuthenticator, Verified,
};
pub use directory::{
    Activation, Credentials, Directory, DurableDirectory, Enrollment, InMemoryDirectory,
};
pub use federation::{
    federated_login, FederatedClaims, FederatedIdp, FederationError, PqFederation,
};
pub use idp::{Idp, IssueError, IDP_SIG_ALG};
pub use mesh_ca::{CaError, CertStatus, IssuedCert, MeshCa};
pub use mfa::{
    valid_subject, AuthAssertion, ClientData, ClientDataParser, TotpSecret, WebAuthnCredential,
    WebAuthnError, WebAuthnPolicy, PASSKEY_SIG_ALG,
};
pub use oidc::jwks_json;
pub use password::{
    check_enrolment_hash, check_new_password, Argon2idHasher, DenyList, PasswordHasher,
    Pbkdf2Hasher, DEFAULT_ITERATIONS, MIN_PASSWORD_CHARS, MIN_PBKDF2_ITERATIONS,
};
pub use revocation::RevocationList;
pub use store::{IdentityStore, UserRecord};
pub use token::{
    key_id, sign_token, verify_token, verify_token_for, TokenClaims, TokenError, TokenExpectations,
    GATEWAY_AUDIENCE,
};
