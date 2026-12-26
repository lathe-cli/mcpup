use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    InvalidRequest,
    UnknownHost,
    InvalidEnv,
    NotLossless,
    InvalidConfig,
    NonStdioTransport,
    ExecutableNotFound,
    CommandFailed,
    HermesConfirmationMissing,
    AlreadyExists,
    IoError,
}

impl Category {
    pub fn as_str(self) -> &'static str {
        match self {
            Category::InvalidRequest => "invalid-request",
            Category::UnknownHost => "unknown-host",
            Category::InvalidEnv => "invalid-env",
            Category::NotLossless => "not-lossless",
            Category::InvalidConfig => "invalid-config",
            Category::NonStdioTransport => "non-stdio-transport",
            Category::ExecutableNotFound => "executable-not-found",
            Category::CommandFailed => "command-failed",
            Category::HermesConfirmationMissing => "hermes-confirmation-missing",
            Category::AlreadyExists => "already-exists",
            Category::IoError => "io-error",
        }
    }
}

impl fmt::Display for Category {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    InvalidEnv,
    NotLossless,
    MalformedConfig,
    InvalidConfig,
    Unreadable,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::InvalidEnv => "invalid-env",
            Reason::NotLossless => "not-lossless",
            Reason::MalformedConfig => "malformed-config",
            Reason::InvalidConfig => "invalid-config",
            Reason::Unreadable => "unreadable",
        }
    }

    pub fn category(self) -> Category {
        match self {
            Reason::InvalidEnv => Category::InvalidEnv,
            Reason::NotLossless => Category::NotLossless,
            Reason::MalformedConfig | Reason::InvalidConfig => Category::InvalidConfig,
            Reason::Unreadable => Category::IoError,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub category: Category,
    pub message: String,
}

impl Failure {
    pub fn new(category: Category, message: impl Into<String>) -> Self {
        Self {
            category,
            message: message.into(),
        }
    }

    pub fn from_reason(reason: Reason, host: &str) -> Self {
        Self::new(reason.category(), format!("{host}: {}", reason.as_str()))
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.category, self.message)
    }
}

impl std::error::Error for Failure {}

pub type Result<T> = std::result::Result<T, Failure>;

pub(crate) fn unsafe_display_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{FFF9}'..='\u{FFFB}'
        )
}

pub(crate) fn single_line(text: &str) -> String {
    text.chars()
        .map(|c| if unsafe_display_char(c) { ' ' } else { c })
        .collect()
}
