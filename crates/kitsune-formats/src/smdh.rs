//! SMDH: application titles, region lock and icons.

use crate::{invalid, le_u16, le_u32};
use kitsune_errors::Result;

/// Exact size of an SMDH file.
pub const SMDH_SIZE: usize = 0x36C0;
const TITLES_OFFSET: usize = 0x8;
const TITLE_STRIDE: usize = 0x200;
const REGION_LOCK_OFFSET: usize = 0x2018;
const SMALL_ICON_OFFSET: usize = 0x2040;
const SMALL_ICON_SIZE: usize = 24 * 24 * 2;
const LARGE_ICON_OFFSET: usize = 0x24C0;
const LARGE_ICON_SIZE: usize = 48 * 48 * 2;

/// Title languages in table order.
pub const LANGUAGES: [&str; 12] = [
    "Japanese",
    "English",
    "French",
    "German",
    "Italian",
    "Spanish",
    "SimplifiedChinese",
    "Korean",
    "Dutch",
    "Portuguese",
    "Russian",
    "TraditionalChinese",
];

/// Localised strings for one language.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SmdhTitle {
    /// Short description (usually the title).
    pub short: String,
    /// Long description.
    pub long: String,
    /// Publisher.
    pub publisher: String,
}

/// Parsed SMDH.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Smdh {
    /// SMDH version.
    pub version: u16,
    /// One entry per language in [`LANGUAGES`].
    pub titles: Vec<SmdhTitle>,
    /// Region lock bit mask.
    pub region_lock: u32,
    /// 24x24 RGB565 tiled icon bytes (raw, not decoded).
    pub small_icon: Vec<u8>,
    /// 48x48 RGB565 tiled icon bytes (raw, not decoded).
    pub large_icon: Vec<u8>,
}

fn utf16(b: &[u8]) -> String {
    let units: Vec<u16> = b
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

impl Smdh {
    /// Parses an SMDH from exactly [`SMDH_SIZE`] bytes.
    pub fn parse(b: &[u8]) -> Result<Self> {
        if b.len() != SMDH_SIZE {
            return Err(
                invalid("SMDH has the wrong size").with_context("size", format!("{:#x}", b.len()))
            );
        }
        if &b[0..4] != b"SMDH" {
            return Err(invalid("bad SMDH magic"));
        }
        let titles = (0..LANGUAGES.len())
            .map(|i| {
                let o = TITLES_OFFSET + i * TITLE_STRIDE;
                SmdhTitle {
                    short: utf16(&b[o..o + 0x80]),
                    long: utf16(&b[o + 0x80..o + 0x180]),
                    publisher: utf16(&b[o + 0x180..o + 0x200]),
                }
            })
            .collect();
        Ok(Self {
            version: le_u16(b, 4),
            titles,
            region_lock: le_u32(b, REGION_LOCK_OFFSET),
            small_icon: b[SMALL_ICON_OFFSET..SMALL_ICON_OFFSET + SMALL_ICON_SIZE].to_vec(),
            large_icon: b[LARGE_ICON_OFFSET..LARGE_ICON_OFFSET + LARGE_ICON_SIZE].to_vec(),
        })
    }

    /// English title if non-empty, otherwise the first non-empty one.
    pub fn preferred_title(&self) -> Option<&SmdhTitle> {
        self.titles
            .get(1)
            .filter(|t| !t.short.is_empty())
            .or_else(|| self.titles.iter().find(|t| !t.short.is_empty()))
    }

    /// Human-readable region from the lock mask, `None` if no known bit is set.
    pub fn region_name(&self) -> Option<String> {
        const NAMES: [(u32, &str); 7] = [
            (1, "JPN"),
            (2, "USA"),
            (4, "EUR"),
            (8, "AUS"),
            (0x10, "CHN"),
            (0x20, "KOR"),
            (0x40, "TWN"),
        ];
        if self.region_lock & 0x7F == 0x7F {
            return Some("Region free".into());
        }
        let v: Vec<&str> = NAMES
            .iter()
            .filter(|(bit, _)| self.region_lock & bit != 0)
            .map(|(_, n)| *n)
            .collect();
        (!v.is_empty()).then(|| v.join("/"))
    }
}
