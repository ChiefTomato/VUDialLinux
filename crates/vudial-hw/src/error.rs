use std::fmt;

use crate::protocol::Status;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// No response line starting with `<` arrived before the deadline.
    Timeout,
    /// A response line could not be parsed.
    Malformed(&'static str),
    /// The declared data length does not match the payload.
    LengthMismatch { declared: usize, actual: usize },
    /// Request payload exceeds the hub's receive limit.
    PayloadTooLarge(usize),
    /// The hub answered with a non-OK status code.
    Status(Status),
    /// A command argument is outside its valid range.
    InvalidArgument(&'static str),
    /// An image file could not be decoded.
    Image(image::ImageError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::Timeout => write!(f, "timed out waiting for hub response"),
            Error::Malformed(why) => write!(f, "malformed frame: {why}"),
            Error::LengthMismatch { declared, actual } => {
                write!(f, "frame length mismatch: declared {declared}, got {actual}")
            }
            Error::PayloadTooLarge(n) => write!(f, "payload of {n} bytes exceeds hub limit"),
            Error::Status(s) => write!(f, "hub returned status {s:?}"),
            Error::InvalidArgument(why) => write!(f, "invalid argument: {why}"),
            Error::Image(e) => write!(f, "image error: {e}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            Error::Image(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<image::ImageError> for Error {
    fn from(e: image::ImageError) -> Self {
        Error::Image(e)
    }
}

impl From<serialport::Error> for Error {
    fn from(e: serialport::Error) -> Self {
        Error::Io(e.into())
    }
}
