use std::fmt;

#[derive(Debug, Clone)]
pub enum CoreError {
    InvalidHotkey(String),
    InvalidConfig(String),
    Io(String),
    Serialization(String),
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CoreError::InvalidHotkey(msg) => write!(f, "invalid hotkey: {msg}"),
            CoreError::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            CoreError::Io(msg) => write!(f, "io error: {msg}"),
            CoreError::Serialization(msg) => write!(f, "serialization error: {msg}"),
        }
    }
}

impl std::error::Error for CoreError {}

impl From<std::io::Error> for CoreError {
    fn from(err: std::io::Error) -> Self {
        CoreError::Io(err.to_string())
    }
}
