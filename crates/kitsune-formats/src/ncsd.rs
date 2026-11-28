//! NCSD (cartridge image, `.3ds`/`.cci`) container header.

use crate::reader::{ReadAt, read_array};
use crate::{invalid, le_u32, le_u64};
use kitsune_errors::Result;

const HEADER_SIZE: usize = 0x200;
const MAGIC_OFFSET: usize = 0x100;
const FLAGS_OFFSET: usize = 0x188;
const PARTITION_TABLE_OFFSET: usize = 0x120;
const MAX_UNIT_SHIFT: u8 = 6;

/// One partition table entry, in bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NcsdPartition {
    /// Slot in the 8-entry table (0 is the executable content).
    pub index: u8,
    /// Absolute byte offset in the image.
    pub offset: u64,
    /// Size in bytes.
    pub size: u64,
}

/// Parsed NCSD header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ncsd {
    /// Image size declared in the header, in bytes.
    pub image_size: u64,
    /// Media ID.
    pub media_id: u64,
    /// Media unit size in bytes (`0x200 << flags[6]`).
    pub media_unit_size: u64,
    /// Non-empty partitions in table order.
    pub partitions: Vec<NcsdPartition>,
}

impl Ncsd {
    /// Parses and validates the header at the start of `src`.
    pub fn parse(src: &dyn ReadAt) -> Result<Self> {
        let h: [u8; HEADER_SIZE] = read_array(src, 0)?;
        if &h[MAGIC_OFFSET..MAGIC_OFFSET + 4] != b"NCSD" {
            return Err(invalid("bad NCSD magic"));
        }
        let shift = h[FLAGS_OFFSET + 6];
        if shift > MAX_UNIT_SHIFT {
            return Err(invalid("unreasonable NCSD media unit size")
                .with_context("shift", shift.to_string()));
        }
        let unit = 0x200u64 << shift;
        let image_size = u64::from(le_u32(&h, 0x104)) * unit;
        if image_size < HEADER_SIZE as u64 || image_size > src.len() {
            return Err(invalid("NCSD image size is inconsistent with the file")
                .with_context("declared", format!("{image_size:#x}"))
                .with_context("file", format!("{:#x}", src.len())));
        }

        let mut partitions = Vec::new();
        for i in 0..8usize {
            let off_units = u64::from(le_u32(&h, PARTITION_TABLE_OFFSET + i * 8));
            let len_units = u64::from(le_u32(&h, PARTITION_TABLE_OFFSET + i * 8 + 4));
            if len_units == 0 {
                continue;
            }
            let offset = off_units * unit;
            let size = len_units * unit;
            let end = offset
                .checked_add(size)
                .ok_or_else(|| invalid("NCSD partition range overflows"))?;
            if offset < HEADER_SIZE as u64 || end > image_size {
                return Err(invalid("NCSD partition outside image")
                    .with_context("partition", i.to_string())
                    .with_context("offset", format!("{offset:#x}"))
                    .with_context("size", format!("{size:#x}")));
            }
            partitions.push(NcsdPartition {
                index: i as u8,
                offset,
                size,
            });
        }
        if partitions.is_empty() {
            return Err(invalid("NCSD has no partitions"));
        }

        let mut sorted: Vec<&NcsdPartition> = partitions.iter().collect();
        sorted.sort_by_key(|p| p.offset);
        for w in sorted.windows(2) {
            if w[0].offset + w[0].size > w[1].offset {
                return Err(invalid("NCSD partitions overlap")
                    .with_context("a", w[0].index.to_string())
                    .with_context("b", w[1].index.to_string()));
            }
        }

        Ok(Self {
            image_size,
            media_id: le_u64(&h, 0x108),
            media_unit_size: unit,
            partitions,
        })
    }

    /// The partition in `index`, if present.
    pub fn partition(&self, index: u8) -> Option<&NcsdPartition> {
        self.partitions.iter().find(|p| p.index == index)
    }
}
