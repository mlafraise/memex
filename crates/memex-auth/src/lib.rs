//! Authentication for Memex.
//!
//! - [`crypto`]: password hashing, opaque tokens, PKCE;
//! - [`accounts`]: first-run bootstrap, login, sessions, invitations, password resets;
//! - [`keys`]: the key pair of an account, which opens its encrypted brains;
//! - [`apikeys`]: keys of the REST API, scoped and capped by their account;
//! - [`oauth`]: the OAuth 2.1 authorization server used by MCP clients;
//! - [`ratelimit`]: a small in-memory limiter for sensitive endpoints.
//!
//! Tokens of every kind are random, opaque, and stored hashed (SHA-256), so a
//! leaked database does not leak usable credentials and revocation is a row
//! deletion.

pub mod accounts;
pub mod apikeys;
pub mod crypto;
pub mod keys;
pub mod oauth;
pub mod ratelimit;

pub use ratelimit::{KnownAddresses, RateLimiter};
