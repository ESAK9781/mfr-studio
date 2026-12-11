//! Core domain types, AFH 33-337 (The Tongue and Quill) formatting primitives,
//! personnel records, and built-in document templates.

pub mod document;
pub mod envelope;
pub mod format;
pub mod person;
pub mod seal;
pub mod templates;

pub use document::*;
pub use envelope::*;
pub use format::*;
pub use person::*;
pub use seal::*;
pub use templates::*;
