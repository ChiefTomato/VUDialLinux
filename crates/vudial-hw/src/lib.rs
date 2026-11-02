//! Hardware layer for VU dials: wire protocol, transports, hub commands.

pub mod error;
pub mod mock;
pub mod protocol;
pub mod transport;

pub use error::{Error, Result};
pub use protocol::{Command, DataType, Frame, Status};
pub use transport::{Transport, transact};
