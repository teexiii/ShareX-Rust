//! ShareX's command-line destination, routing and upload commands, without any UI. `sharex` uses [`legacy`] for its
//! `instance`, `route` and `upload` verbs; the `sharexcli` binary uses [`agent`]. Both go through [`ops`].

pub mod agent;
pub mod install;
pub mod legacy;
pub mod ops;
