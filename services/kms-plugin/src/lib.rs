//! # mg-kms-plugin — a Kubernetes KMS v2 plugin backed by the Midgard KMS
//!
//! The Kubernetes API server encrypts Secrets at rest in etcd under data-encryption
//! keys it makes itself, and asks a KMS v2 plugin, over gRPC on a Unix socket, to
//! encrypt and decrypt those keys. This plugin does that under a key-encryption key
//! sealed to a Midgard keystore ([`plugin`]), so etcd, and every etcd backup, holds
//! Secrets only as ciphertext whose key is in Midgard custody.
//! [VLD-ANB-MIDGARD-0018] [NFR-SEC-1]
//!
//! The gRPC transport is written here rather than taken from a crate: a minimal
//! HTTP/2 server for unary calls ([`h2`]), HPACK ([`hpack`], [`huffman`]) and the
//! three KMS v2 messages ([`proto`]). It is the whole of what the API server's client
//! uses, and keeps the vendored dependency set as it is.

pub mod h2;
pub mod hpack;
pub mod huffman;
pub mod plugin;
pub mod proto;

pub use plugin::Plugin;
