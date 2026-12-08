//! "Catch me up": a short summary of the messages a person missed in a
//! conversation, written by the person's own Claude Code installed on their
//! computer. Off until turned on in Settings; nothing is run while it is off.
//!
//! Zbase never handles a credential: the person signs Claude Code in
//! themselves, and Zbase only asks it whether it is signed in. It runs Claude
//! Code as a locked-down subprocess that can read the messages it is given and
//! write the summary, and nothing else.
//!
//! The pieces: the saved preferences (`settings`), the process runner and its
//! fake (`runner`), finding Claude Code, checking it and running it
//! (`claude_code`), the swappable summarizer (`summarizer`), `service`, the one
//! place that names which assistant is in use, the per-conversation state
//! machine (`controller`) and the text-only rows a summary is drawn as
//! (`render`), what the Copy buttons put on the clipboard (`copy`), the custom range's typed start and end (`picker`), the window a summary covers and its arithmetic (`window`) and the
//! words that name it (`words`), and questions about the messages a summary
//! covered, with web search for context when its own switch is on
//! (`question`).

pub mod claude_code;
pub mod controller;
pub mod copy;
#[cfg(any(test, feature = "demo-fixtures"))]
pub mod fixture;
pub mod picker;
pub mod question;
pub mod render;
pub mod runner;
pub mod service;
pub mod settings;
pub mod summarizer;
pub mod window;
pub mod words;

// What must be refused and must never happen, written before any of the
// feature's code existed; later work may add tests here but not weaken these.
#[cfg(test)]
mod refusal_tests;
#[cfg(test)]
mod refusal_tests_m5;
#[cfg(test)]
mod refusal_tests_m6;
// The frozen file builds two answer lists with vec!; clippy's useless_vec lint
// is allowed here so the frozen file stays untouched.
#[cfg(test)]
#[allow(clippy::useless_vec)]
mod refusal_tests_m7;
// The fix pass: Zbase removes nothing from Claude's words for what they say.
#[cfg(test)]
mod refusal_tests_m7b;
// M8: questions about the messages, with web search for context. The frozen
// file has one `match` with an empty arm; clippy's single_match is allowed
// here so the frozen file stays untouched.
#[cfg(test)]
#[allow(clippy::single_match)]
mod refusal_tests_m8;
// The M8 fix pass 1: links from structured data only, parsed addresses,
// shaped titles, other tools refused, ten questions per open panel, consent
// that ends with the panel, and the smaller findings of review round 1.
#[cfg(test)]
mod refusal_tests_m8_fix1;
#[cfg(test)]
mod refusal_tests_send_gate;
