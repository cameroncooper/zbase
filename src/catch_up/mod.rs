//! "Catch me up": a short summary of the messages a person missed in a
//! conversation, written by an AI service with the person's own key. Off until
//! turned on in Settings; nothing leaves the computer while it is off.
//!
//! The pieces: the saved preferences (`settings`), the key and where it lives
//! (`key`, `secret_store`), the service that writes the summary behind a
//! fixed address (`http`, `claude`), and `service`, the one place that names
//! which service is in use.

pub mod claude;
pub mod http;
pub mod key;
pub mod key_management;
pub mod secret_store;
pub mod service;
pub mod settings;
pub mod summarizer;

// Written from the contract before any code existed; the whole file runs once
// the summary pieces exist, this subset runs now.
#[cfg(test)]
mod refusal_tests_m1;
