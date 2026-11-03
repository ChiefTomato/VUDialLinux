//! Shared model for vudiald and vudial-tui: config, status file, file paths.

pub mod config;
pub mod error;
pub mod fs;
pub mod source;
pub mod status;

pub use config::Config;
pub use error::{Error, Invalid, Result};
pub use status::Status;
