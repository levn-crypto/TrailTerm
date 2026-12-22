#![forbid(unsafe_code)]
//! Pure domain types, deterministic Scheme v2 identity/version hashing,
//! UTF-8/UTF-16/CRLF coordinate mapping, and canonical error envelopes.

pub mod app;
pub mod error;
pub mod identity;
pub mod sha256;
pub mod text;
