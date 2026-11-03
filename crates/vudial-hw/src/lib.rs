//! Hardware layer for VU dials: wire protocol, transports, hub commands.

pub mod eink;
pub mod error;
pub mod hub;
pub mod mock;
pub mod protocol;
pub mod serial;
pub mod transport;

pub use error::{Error, Result};
pub use hub::{DialInfo, EasingConfig, Hub, Rgbw};
pub use protocol::{Command, DataType, Frame, Status};
pub use serial::SerialTransport;
pub use transport::{Transport, transact};
