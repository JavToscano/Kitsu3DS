//! Structured, machine-readable errors shared by all Kitsune crates (SDD §36).

use std::fmt;

/// Error categories from SDD §36.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// Container failed structural validation.
    InvalidContainer,
    /// Container or executable format is not supported.
    UnsupportedFormat,
    /// Container is encrypted and cannot be read.
    UnsupportedEncryption,
    /// Guest instruction cannot be translated.
    UnsupportedInstruction,
    /// Guest memory access fault.
    InvalidMemoryAccess,
    /// Guest requested an unimplemented HLE service.
    UnsupportedService,
    /// Recompilation failed.
    RecompilationFailed,
    /// Native compilation failed.
    CompilationFailed,
    /// Linking failed.
    LinkingFailed,
    /// Artifact is malformed.
    InvalidArtifact,
    /// Artifact hash or provenance check failed.
    ArtifactIntegrityFailure,
    /// Artifact ABI is outside the accepted range.
    IncompatibleAbi,
    /// Required toolchain is missing.
    ToolchainUnavailable,
    /// Not enough disk space.
    InsufficientStorage,
    /// Not enough memory.
    InsufficientMemory,
    /// Graphics backend failed to start.
    GraphicsInitializationFailed,
    /// Audio backend failed to start.
    AudioInitializationFailed,
    /// Requested display is not available.
    DisplayUnavailable,
    /// Runtime crashed.
    RuntimeCrash,
    /// Build was cancelled by the user.
    BuildCancelled,
    /// Permission denied.
    PermissionDenied,
    /// Network failure.
    NetworkError,
    /// Bug in Kitsu3DS itself.
    InternalError,
}

impl ErrorKind {
    /// Stable machine-readable code, never reused or renumbered.
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidContainer => "K3DS-E0001",
            Self::UnsupportedFormat => "K3DS-E0002",
            Self::UnsupportedEncryption => "K3DS-E0003",
            Self::UnsupportedInstruction => "K3DS-E0004",
            Self::InvalidMemoryAccess => "K3DS-E0005",
            Self::UnsupportedService => "K3DS-E0006",
            Self::RecompilationFailed => "K3DS-E0007",
            Self::CompilationFailed => "K3DS-E0008",
            Self::LinkingFailed => "K3DS-E0009",
            Self::InvalidArtifact => "K3DS-E0010",
            Self::ArtifactIntegrityFailure => "K3DS-E0011",
            Self::IncompatibleAbi => "K3DS-E0012",
            Self::ToolchainUnavailable => "K3DS-E0013",
            Self::InsufficientStorage => "K3DS-E0014",
            Self::InsufficientMemory => "K3DS-E0015",
            Self::GraphicsInitializationFailed => "K3DS-E0016",
            Self::AudioInitializationFailed => "K3DS-E0017",
            Self::DisplayUnavailable => "K3DS-E0018",
            Self::RuntimeCrash => "K3DS-E0019",
            Self::BuildCancelled => "K3DS-E0020",
            Self::PermissionDenied => "K3DS-E0021",
            Self::NetworkError => "K3DS-E0022",
            Self::InternalError => "K3DS-E0023",
        }
    }

    /// Whether the user can plausibly recover without a code change.
    pub const fn is_recoverable(self) -> bool {
        !matches!(
            self,
            Self::InternalError | Self::RuntimeCrash | Self::InvalidMemoryAccess
        )
    }
}

/// An error with a kind, a human-readable message and optional context.
///
/// The contents live behind one pointer: a `Result` carrying this error then costs a word, which
/// matters on paths that return one millions of times a second and almost never fail (every
/// guest memory access, every interpreted instruction).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KitsuneError(Box<Details>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Details {
    kind: ErrorKind,
    message: String,
    context: Vec<(String, String)>,
}

/// Convenience result alias.
pub type Result<T> = std::result::Result<T, KitsuneError>;

impl KitsuneError {
    /// Creates an error of `kind` with a human-readable `message`.
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self(Box::new(Details {
            kind,
            message: message.into(),
            context: Vec::new(),
        }))
    }

    /// Attaches a key/value context entry (for example `service = "fs:"`).
    #[must_use]
    pub fn with_context(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.0.context.push((key.into(), value.into()));
        self
    }

    /// The error category.
    pub fn kind(&self) -> ErrorKind {
        self.0.kind
    }

    /// The stable machine-readable code.
    pub fn code(&self) -> &'static str {
        self.0.kind.code()
    }

    /// The human-readable message.
    pub fn message(&self) -> &str {
        &self.0.message
    }

    /// Context entries in insertion order.
    pub fn context(&self) -> &[(String, String)] {
        &self.0.context
    }
}

impl fmt::Display for KitsuneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.code(), self.0.message)?;
        for (k, v) in &self.0.context {
            write!(f, " ({k}={v})")?;
        }
        Ok(())
    }
}

impl std::error::Error for KitsuneError {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    const ALL: [ErrorKind; 23] = [
        ErrorKind::InvalidContainer,
        ErrorKind::UnsupportedFormat,
        ErrorKind::UnsupportedEncryption,
        ErrorKind::UnsupportedInstruction,
        ErrorKind::InvalidMemoryAccess,
        ErrorKind::UnsupportedService,
        ErrorKind::RecompilationFailed,
        ErrorKind::CompilationFailed,
        ErrorKind::LinkingFailed,
        ErrorKind::InvalidArtifact,
        ErrorKind::ArtifactIntegrityFailure,
        ErrorKind::IncompatibleAbi,
        ErrorKind::ToolchainUnavailable,
        ErrorKind::InsufficientStorage,
        ErrorKind::InsufficientMemory,
        ErrorKind::GraphicsInitializationFailed,
        ErrorKind::AudioInitializationFailed,
        ErrorKind::DisplayUnavailable,
        ErrorKind::RuntimeCrash,
        ErrorKind::BuildCancelled,
        ErrorKind::PermissionDenied,
        ErrorKind::NetworkError,
        ErrorKind::InternalError,
    ];

    #[test]
    fn codes_are_unique() {
        let codes: HashSet<_> = ALL.iter().map(|k| k.code()).collect();
        assert_eq!(codes.len(), ALL.len());
    }

    #[test]
    fn display_includes_code_message_and_context() {
        let e = KitsuneError::new(ErrorKind::UnsupportedService, "no handler")
            .with_context("service", "fs:")
            .with_context("command", "0x0001");
        assert_eq!(
            e.to_string(),
            "[K3DS-E0006] no handler (service=fs:) (command=0x0001)"
        );
        assert_eq!(e.kind(), ErrorKind::UnsupportedService);
    }

    #[test]
    fn crashes_are_not_recoverable() {
        assert!(!ErrorKind::RuntimeCrash.is_recoverable());
        assert!(ErrorKind::BuildCancelled.is_recoverable());
    }
}
