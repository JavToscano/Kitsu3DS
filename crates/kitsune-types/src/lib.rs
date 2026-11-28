//! Core domain types (SDD §9). These are proposed contracts and may be refined by ADR.

use serde::{Deserialize, Serialize};

macro_rules! id_type {
    ($(#[$m:meta])* $name:ident) => {
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);
    };
}

id_type!(
    /// Identifies an imported game.
    GameId
);
id_type!(
    /// Identifies a build job.
    BuildId
);
id_type!(
    /// Identifies a build artifact.
    ArtifactId
);
id_type!(
    /// Identifies a play session.
    SessionId
);

/// Supported source formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GameFormat {
    /// Cartridge image.
    Cci,
    /// Executable NCCH.
    Cxi,
    /// Installable title.
    Cia,
    /// Homebrew 3DSX.
    ThreeDsx,
    /// ELF executable.
    Elf,
}

/// Build targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BuildTarget {
    /// aarch64-linux-android.
    AndroidArm64,
    /// aarch64-unknown-linux.
    LinuxArm64,
    /// x86_64-unknown-linux.
    LinuxX64,
    /// aarch64-apple-darwin.
    MacOsArm64,
    /// x86_64-pc-windows.
    WindowsX64,
}

/// Native compiler optimisation level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OptimizationLevel {
    /// No optimisation, debug info.
    Debug,
    /// `-O1`.
    O1,
    /// `-O2`.
    O2,
    /// `-O3`.
    O3,
    /// `-Os`.
    Size,
}

/// Verified compatibility level (SDD §34.1). Never set without a real test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CompatibilityStatus {
    /// No verified results.
    Untested,
    /// Build or execution fails.
    Broken,
    /// Compiles.
    Builds,
    /// Reaches a menu.
    Boots,
    /// Gameplay with major issues.
    InGame,
    /// Playable with minor issues.
    Playable,
    /// No significant issues.
    Perfect,
}

/// Logical 3DS screens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ScreenId {
    /// Top screen.
    Top,
    /// Bottom (touch) screen.
    Bottom,
}

/// Screen layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DisplayLayout {
    /// One logical screen per physical display.
    PhysicalDualScreen,
    /// Stacked on one display.
    Vertical,
    /// Side by side on one display.
    Horizontal,
    /// A single screen.
    SingleScreen,
    /// User-defined.
    Custom,
}

/// Graphics backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GraphicsBackend {
    /// OpenGL ES.
    OpenGlEs,
    /// Vulkan.
    Vulkan,
}

/// Metadata extracted from a game container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameMetadata {
    /// Identity.
    pub game_id: GameId,
    /// Title ID, when the format carries one.
    pub title_id: Option<u64>,
    /// Display title.
    pub title: String,
    /// Publisher, if known.
    pub publisher: Option<String>,
    /// Region, if known.
    pub region: Option<String>,
    /// Lowercase hex SHA-256 of the source file.
    pub source_hash: String,
    /// Source format.
    pub format: GameFormat,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_serialize_as_plain_strings() {
        let json = serde_json::to_string(&GameId("abc".into())).unwrap();
        assert_eq!(json, "\"abc\"");
    }

    #[test]
    fn metadata_round_trips() {
        let m = GameMetadata {
            game_id: GameId("g".into()),
            title_id: Some(0x0004_0000_0000_0001),
            title: "Test".into(),
            publisher: None,
            region: Some("EUR".into()),
            source_hash: "00".repeat(32),
            format: GameFormat::Cci,
        };
        let back: GameMetadata = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(m, back);
    }

    #[test]
    fn compatibility_is_ordered() {
        assert!(CompatibilityStatus::Playable > CompatibilityStatus::Boots);
        assert!(CompatibilityStatus::Untested < CompatibilityStatus::Broken);
    }
}
