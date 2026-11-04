use std::fmt;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Parse(toml::de::Error),
    Serialize(toml::ser::Error),
    /// The config parsed but failed validation.
    Invalid(Invalid),
    /// A required base directory variable is unset or not absolute.
    NoBaseDir(&'static str),
    /// A data source could not be opened or read.
    Source(String),
    /// A face image could not be decoded.
    Image(image::ImageError),
}

/// One validation failure. `dial` is the UID of the offending dial, if any;
/// `field` is the dotted key within that dial (or within the file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invalid {
    pub dial: Option<String>,
    pub field: &'static str,
    pub reason: &'static str,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.dial {
            Some(uid) => write!(f, "dial {uid}: {}: {}", self.field, self.reason),
            None => write!(f, "{}: {}", self.field, self.reason),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::Parse(e) => write!(f, "parse error: {e}"),
            Error::Serialize(e) => write!(f, "serialize error: {e}"),
            Error::Invalid(i) => write!(f, "invalid config: {i}"),
            Error::NoBaseDir(var) => write!(f, "{var} is not set to an absolute path"),
            Error::Source(why) => write!(f, "source: {why}"),
            Error::Image(e) => write!(f, "image: {e}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            Error::Parse(e) => Some(e),
            Error::Serialize(e) => Some(e),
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

impl From<toml::de::Error> for Error {
    fn from(e: toml::de::Error) -> Self {
        Error::Parse(e)
    }
}

impl From<toml::ser::Error> for Error {
    fn from(e: toml::ser::Error) -> Self {
        Error::Serialize(e)
    }
}

impl From<Invalid> for Error {
    fn from(i: Invalid) -> Self {
        Error::Invalid(i)
    }
}

impl From<image::ImageError> for Error {
    fn from(e: image::ImageError) -> Self {
        Error::Image(e)
    }
}
