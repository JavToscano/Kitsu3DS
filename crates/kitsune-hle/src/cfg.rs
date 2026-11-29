//! `cfg:u`, the system configuration service.
//!
//! The block ids, sizes and the language table follow the public 3dbrew "Config Savegame" page.
//! The *values* are emulator defaults (a freshly set-up console): they are settings, not claims
//! about any real device. Blocks that are not populated are refused and reported rather than
//! invented.

use kitsune_errors::Result;
use kitsune_kernel::{HleService, IpcRequest, IpcResponse, ResultCode, ServiceContext};
use std::collections::HashMap;

mod cmd {
    pub const GET_CONFIG_INFO_BLK2: u16 = 0x0001;
    pub const GET_REGION: u16 = 0x0002;
}

/// Console region ids (`SecureInfo` region byte).
pub mod region {
    /// Japan.
    pub const JPN: u8 = 0;
    /// North America.
    pub const USA: u8 = 1;
    /// Europe.
    pub const EUR: u8 = 2;
    /// China.
    pub const CHN: u8 = 4;
    /// Korea.
    pub const KOR: u8 = 5;
    /// Taiwan.
    pub const TWN: u8 = 6;
}

/// Block ids used here.
pub mod blk {
    /// User name (0x1C bytes: UTF-16 name, NG-word flag, NG-word version).
    pub const USER_NAME: u32 = 0x000A_0000;
    /// Birthday (u8 month, u8 day).
    pub const BIRTHDAY: u32 = 0x000A_0001;
    /// Language (u8).
    pub const LANGUAGE: u32 = 0x000A_0002;
    /// Stereo display settings (0x20 bytes, eight f32 values hard-coded by the real cfg module).
    pub const STEREO_DISPLAY: u32 = 0x0005_0005;
}

/// System language ids.
pub mod language {
    /// Japanese.
    pub const JAPANESE: u8 = 0;
    /// English.
    pub const ENGLISH: u8 = 1;
    /// French.
    pub const FRENCH: u8 = 2;
    /// German.
    pub const GERMAN: u8 = 3;
    /// Italian.
    pub const ITALIAN: u8 = 4;
    /// Spanish.
    pub const SPANISH: u8 = 5;
    /// Korean.
    pub const KOREAN: u8 = 7;
}

/// The configuration service and its block store.
pub struct Cfg {
    blocks: HashMap<u32, Vec<u8>>,
    region: u8,
}

impl Default for Cfg {
    fn default() -> Self {
        Self::new()
    }
}

impl Cfg {
    /// Service name.
    pub const NAME: &'static str = "cfg:u";

    /// Creates the service with default settings: English, user name "Kitsu", birthday 1 January.
    pub fn new() -> Self {
        let mut cfg = Self {
            blocks: HashMap::new(),
            region: region::USA,
        };
        let mut name = vec![0u8; 0x1C];
        for (i, u) in "Kitsu".encode_utf16().enumerate() {
            name[i * 2..i * 2 + 2].copy_from_slice(&u.to_le_bytes());
        }
        cfg.set_block(blk::USER_NAME, name);
        cfg.set_block(blk::BIRTHDAY, vec![1, 1]);
        cfg.set_block(blk::LANGUAGE, vec![language::ENGLISH]);
        // Values listed on 3dbrew's Config Savegame page for block 0x50005 (assumed pupillary
        // distance, eye distance, upper screen width/height, then four more).
        let stereo: [f32; 8] = [62.0, 289.0, 76.80, 46.08, 10.0, 5.0, 55.58, 21.57];
        let bytes: Vec<u8> = stereo.iter().flat_map(|v| v.to_le_bytes()).collect();
        cfg.set_block(blk::STEREO_DISPLAY, bytes);
        cfg
    }

    /// Sets (or replaces) a block.
    pub fn set_block(&mut self, id: u32, data: Vec<u8>) {
        self.blocks.insert(id, data);
    }

    /// Sets the console region reported by `GetRegion` (one of [`region`]).
    pub fn set_region(&mut self, id: u8) {
        self.region = id;
    }

    /// Sets the system language (one of [`language`]).
    pub fn set_language(&mut self, id: u8) {
        self.set_block(blk::LANGUAGE, vec![id]);
    }
}

impl HleService for Cfg {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn dispatch(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse> {
        Ok(match request.command_id {
            // GetConfigInfoBlk2(size, block id) with a write-only mapped buffer.
            cmd::GET_CONFIG_INFO_BLK2
                if request.normal.len() == 2 && request.translate.len() == 2 =>
            {
                let (size, id) = (request.normal[0], request.normal[1]);
                let (desc, ptr) = (request.translate[0], request.translate[1]);
                match self.blocks.get(&id) {
                    Some(data) if data.len() as u32 == size && desc == (size << 4) | 0xC => {
                        ctx.mem.write_bytes(ptr, data)?;
                        IpcResponse::result(cmd::GET_CONFIG_INFO_BLK2, ResultCode::SUCCESS)
                    }
                    // Unknown block, size mismatch or malformed buffer descriptor.
                    _ => ctx.unsupported_command(Self::NAME, request),
                }
            }
            // GetRegion() -> region byte (the reply layout follows from the header).
            cmd::GET_REGION if request.normal.is_empty() => IpcResponse::new(
                cmd::GET_REGION,
                &[ResultCode::SUCCESS.0, u32::from(self.region)],
                &[],
            ),
            _ => ctx.unsupported_command(Self::NAME, request),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testbed::TestBed;
    use kitsune_kernel::KernelEvent;
    use kitsune_memory::Perm;

    const OUT: u32 = 0x0030_0000;

    fn bed() -> TestBed {
        let mut bed = TestBed::new();
        bed.mem.map_zeroed(OUT, 0x1000, Perm::RW).unwrap();
        bed
    }

    fn get(cfg: &mut Cfg, bed: &mut TestBed, size: u32, id: u32) -> IpcResponse {
        bed.call_words(cfg, &[0x0001_0082, size, id, (size << 4) | 0xC, OUT])
    }

    #[test]
    fn language_defaults_to_english_and_can_be_changed() {
        let (mut cfg, mut bed) = (Cfg::new(), bed());
        let r = get(&mut cfg, &mut bed, 1, 0x000A_0002);
        assert_eq!(r.words(), &[0x0001_0040, 0]);
        assert_eq!(bed.mem.read_bytes(OUT, 1).unwrap(), [language::ENGLISH]);
        cfg.set_language(language::JAPANESE);
        get(&mut cfg, &mut bed, 1, 0x000A_0002);
        assert_eq!(bed.mem.read_bytes(OUT, 1).unwrap(), [language::JAPANESE]);
        assert!(bed.events.is_empty());
    }

    #[test]
    fn region_defaults_to_usa_and_can_be_changed() {
        let (mut cfg, mut bed) = (Cfg::new(), bed());
        assert_eq!(
            bed.call_words(&mut cfg, &[0x0002_0000]).words(),
            &[0x0002_0080, 0, 1]
        );
        cfg.set_region(region::EUR);
        assert_eq!(bed.call_words(&mut cfg, &[0x0002_0000]).words()[2], 2);
    }

    #[test]
    fn user_name_block_is_utf16() {
        let (mut cfg, mut bed) = (Cfg::new(), bed());
        get(&mut cfg, &mut bed, 0x1C, 0x000A_0000);
        let raw = bed.mem.read_bytes(OUT, 0x1C).unwrap();
        let units: Vec<u16> = raw
            .chunks(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        assert_eq!(String::from_utf16(&units).unwrap(), "Kitsu");
    }

    #[test]
    fn missing_blocks_wrong_sizes_and_bad_descriptors_are_refused() {
        let (mut cfg, mut bed) = (Cfg::new(), bed());
        // A block that is not populated.
        assert_eq!(
            get(&mut cfg, &mut bed, 4, 0x000B_0000).words()[1],
            ResultCode::INVALID_COMMAND_HEADER.0
        );
        // The right block with the wrong size.
        assert_eq!(
            get(&mut cfg, &mut bed, 2, 0x000A_0002).words()[1],
            ResultCode::INVALID_COMMAND_HEADER.0
        );
        // A descriptor that does not match the size.
        let r = bed.call_words(&mut cfg, &[0x0001_0082, 1, 0x000A_0002, 0x1C0, OUT]);
        assert_eq!(r.words()[1], ResultCode::INVALID_COMMAND_HEADER.0);
        assert_eq!(bed.events.len(), 3);
        assert!(matches!(
            bed.events[0],
            KernelEvent::UnsupportedCommand {
                header: 0x0001_0082,
                ..
            }
        ));
        assert_eq!(
            bed.mem.read_bytes(OUT, 1).unwrap(),
            [0],
            "nothing was written"
        );
    }
}
