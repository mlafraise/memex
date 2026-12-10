//! End-to-end tests of the desktop core: a real server and one or two
//! desktops, driven through their local HTTP API and by touching files on
//! disk. Nothing leaves 127.0.0.1.

mod common;

mod ai;
mod convergence;
mod crash;
mod import;
mod local;
mod offline;
mod onboarding;
mod realtime;
mod renames;
mod rights;
mod security;
mod spaces;
mod tls;
