//! Gabi, the AI assistant of Kubescope Next, ported from the Python `kubescope.gabi`.
//!
//! An extension: the app loads this library and calls `activate` with its context.
//! She asks the coding assistant that is already on the computer (Claude Code or
//! Codex) about the cluster the person looks at.

pub mod attachments;
pub mod history;
pub mod settings;
