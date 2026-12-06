use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    Api,
    Capability,
    Backend,
    Os,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Unsupported,
    NoHardware,
    ResourceLimit,
    InvalidConfig,
    InvalidState,
    Platform(i64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub layer: Layer,
    pub kind: ErrorKind,
    pub message: String,
}

impl Error {
    pub fn new(layer: Layer, kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            layer,
            kind,
            message: message.into(),
        }
    }

    pub fn unsupported(layer: Layer, message: impl Into<String>) -> Self {
        Self::new(layer, ErrorKind::Unsupported, message)
    }

    pub fn no_hardware(message: impl Into<String>) -> Self {
        Self::new(Layer::Capability, ErrorKind::NoHardware, message)
    }

    pub fn resource_limit(message: impl Into<String>) -> Self {
        Self::new(Layer::Capability, ErrorKind::ResourceLimit, message)
    }

    pub fn invalid_config(message: impl Into<String>) -> Self {
        Self::new(Layer::Api, ErrorKind::InvalidConfig, message)
    }

    pub fn invalid_state(message: impl Into<String>) -> Self {
        Self::new(Layer::Api, ErrorKind::InvalidState, message)
    }

    pub fn platform(code: i64, message: impl Into<String>) -> Self {
        Self::new(Layer::Os, ErrorKind::Platform(code), message)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?} refused: {:?}: {}",
            self.layer, self.kind, self.message
        )
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;
