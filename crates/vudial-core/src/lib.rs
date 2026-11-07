//! Shared model for vudiald and vudial-tui: config, status file, file paths,
//! data sources, face renderer.

pub mod bus;
pub mod color;
pub mod config;
pub mod error;
pub mod face;
pub mod fs;
pub mod source;
pub mod status;

pub use config::Config;
pub use error::{Error, Invalid, Result};
pub use status::Status;
