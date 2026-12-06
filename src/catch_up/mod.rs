//! "Catch me up": a short summary of the messages a person missed in a
//! conversation, written by an AI service with the person's own key. Off until
//! turned on in Settings; nothing leaves the computer while it is off.
//!
//! The pieces: the saved preferences (`settings`), the key and where it lives
//! (`key`, `secret_store`), the service that writes the summary behind a
//! fixed address (`http`, `claude`, `summarizer`), `service`, the one place
//! that names which service is in use, the per-conversation state machine
//! (`controller`) and the text-only rows a summary is drawn as (`render`).

pub mod claude;
pub mod controller;
#[cfg(any(test, feature = "demo-fixtures"))]
pub mod fixture;
pub mod http;
pub mod key;
pub mod key_management;
pub mod render;
pub mod secret_store;
pub mod service;
pub mod settings;
pub mod summarizer;

// Written from the contract before any code existed (the `red-team-review`
// and `spec-and-tickets` rules); the builder may add tests but not weaken these.
#[cfg(test)]
mod refusal_tests;
