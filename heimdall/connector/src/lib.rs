//! # heimdall-connector — from an authorised action to the system that carries it out
//!
//! An action leaves Heimdall only after one person proposed it, another authorised it
//! and someone other than the proposer executed it, inside the authorisation's
//! lifetime. What leaves is an [`Order`](order::Order). [FR-H-5] [RF-H-4] [NFR-AI-1]
//!
//! ## Two ways to carry an order out
//! - **Hand-off** ([`Mode::Handoff`](config::Mode::Handoff)): the receiving system takes
//!   the order, and its own people or processes decide what to do. The receipt says it
//!   was accepted or declined.
//! - **Direct control** ([`Mode::Direct`](config::Mode::Direct)): the receiving side
//!   drives the equipment at once, through a command the site supplies, and the receipt
//!   says whether it completed. Every parameter is a number in a declared range or one
//!   of a declared list, never free text, and both sides check it against their own
//!   declaration.
//!
//! ## What an order is worth
//! It is signed by `heimdall-feed`'s mesh identity in a domain of its own, names one
//! receiver, carries who authorised and executed it, and expires with the
//! authorisation. The receiver acts on a ticket at most once: it records that it is
//! about to act before it acts, and answers a repeated order with the first receipt.
//! An order it was acting on when it stopped is never run again: it is answered as
//! failed, with a request to check what was done.
//!
//! An action type with no connector is refused: there is no default receiver.

pub mod config;
pub mod driver;
pub mod order;
pub mod receiver;
pub mod send;

pub use config::{Connector, Connectors, Mode, ParamSpec, Params, Route};
pub use order::{Order, OrderError, Receipt, ReceiptStatus};
pub use send::Sender;
