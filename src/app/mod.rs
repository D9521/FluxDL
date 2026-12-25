//! Application controller, commands, events, preferences, and safe deletion logic.

pub mod command;
pub mod controller;
pub mod delete;
pub mod detail;
pub mod event;
pub mod format;
pub mod prefs;
pub mod task_options;
pub(crate) mod temp_fetch;
pub mod trackers;
pub mod updater;
mod updater_verify;
