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
    pub const GEN_HASH_CONSOLE_UNIQUE: u16 = 0x0003;
    pub const IS_COPPACS_SUPPORTED: u16 = 0x0004;
    pub const GET_SYSTEM_MODEL: u16 = 0x0005;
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
    /// User time offset (u64, displayed timestamp minus RTC timestamp).
    pub const USER_TIME_OFFSET: u32 = 0x0003_0001;
    /// CountryInfo (4 bytes; byte 2 is the state/province code, byte 3 the country code).
    pub const COUNTRY_INFO: u32 = 0x000B_0000;
    /// Parental controls main data (0xC0 bytes) and COPPACS restriction data (0x14 bytes).
    pub const PARENTAL_CONTROLS: u32 = 0x000C_0000;
    /// See [`PARENTAL_CONTROLS`].
    pub const COPPACS_RESTRICTION: u32 = 0x000C_0001;
    /// Country names (0x800 bytes: UTF-16, 0x80 per language), state names (same layout) and
    /// coordinates (two s16).
    pub const COUNTRY_NAME: u32 = 0x000B_0001;
    /// See [`COUNTRY_NAME`].
    pub const STATE_NAME: u32 = 0x000B_0002;
    /// See [`COUNTRY_NAME`].
    pub const COORDINATES: u32 = 0x000B_0003;
    /// Console unique id (u64).
    pub const CONSOLE_UNIQUE_ID: u32 = 0x0009_0000;
    /// EULA version (4 bytes; the first two are the agreed minor and major version).
    pub const EULA_VERSION: u32 = 0x000D_0000;
    /// Sound output mode (u8: mono 0, stereo 1, surround 2).
    pub const SOUND_OUTPUT_MODE: u32 = 0x0007_0001;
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
        cfg.set_block(blk::SOUND_OUTPUT_MODE, vec![1]);
        cfg.set_block(blk::USER_TIME_OFFSET, vec![0; 8]);
        // United States (country code 49 in the Wii/DSi numbering), no state.
        cfg.set_block(blk::COUNTRY_INFO, vec![0, 0, 0, 49]);
        // The country name is "United States" in every language slot (not localised); the state
        // name is empty; the coordinates are 0, 0.
        let mut names = vec![0u8; 0x800];
        for slot in 0..16 {
            for (i, u) in "United States".encode_utf16().enumerate() {
                let at = slot * 0x80 + i * 2;
                names[at..at + 2].copy_from_slice(&u.to_le_bytes());
            }
        }
        cfg.set_block(blk::COUNTRY_NAME, names);
        cfg.set_block(blk::STATE_NAME, vec![0; 0x800]);
        cfg.set_block(blk::COORDINATES, vec![0; 4]);
        // Parental controls: all zero (global restriction bit clear, so nothing is restricted).
        cfg.set_block(blk::PARENTAL_CONTROLS, vec![0; 0xC0]);
        cfg.set_block(blk::COPPACS_RESTRICTION, vec![0; 0x14]);
        // An arbitrary console id (not a real console's), and the EULA agreed at version 1.1
        // (**assumed** layout: minor, major, then two unused bytes).
        cfg.set_block(
            blk::CONSOLE_UNIQUE_ID,
            0x4B49_5453_5533_4453u64.to_le_bytes().to_vec(),
        );
        cfg.set_block(blk::EULA_VERSION, vec![1, 1, 0, 0]);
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

    fn save_state(
        &mut self,
        w: &mut kitsune_memory::state::Writer,
        _mem: &mut kitsune_memory::AddressSpace,
    ) -> Result<()> {
        w.put(&self.blocks);
        w.put(&self.region);
        Ok(())
    }

    /// Blocks in the snapshot replace the current ones; blocks the snapshot does not have (added
    /// to the defaults since it was written) are kept.
    fn load_state(&mut self, r: &mut kitsune_memory::state::Reader<'_>) -> Result<()> {
        self.blocks.extend(r.get::<HashMap<u32, Vec<u8>>>()?);
        self.region = r.get()?;
        Ok(())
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
            // GenHashConsoleUnique(salt) -> u64. The real value derives from the console's
            // LocalFriendCodeSeed; there is none here, so this is a **synthetic** stable value
            // (a mix of the salt) that identifies no real console.
            cmd::GEN_HASH_CONSOLE_UNIQUE if request.normal.len() == 1 => {
                let mut z = u64::from(request.normal[0]).wrapping_add(0x9E37_79B9_7F4A_7C15);
                z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                z ^= z >> 31;
                IpcResponse::new(
                    cmd::GEN_HASH_CONSOLE_UNIQUE,
                    &[0, z as u32, (z >> 32) as u32],
                    &[],
                )
            }
            // IsCoppacsSupported() -> whether the region is Canada or the USA (the page calls the
            // command "GetRegionCanadaUSA" in some versions).
            cmd::IS_COPPACS_SUPPORTED if request.normal.is_empty() => IpcResponse::new(
                cmd::IS_COPPACS_SUPPORTED,
                &[0, u32::from(self.region == region::USA)],
                &[],
            ),
            // GetSystemModel() -> model byte; 0 is the original Nintendo 3DS (the id table is
            // from memory, unverified).
            cmd::GET_SYSTEM_MODEL if request.normal.is_empty() => {
                IpcResponse::new(cmd::GET_SYSTEM_MODEL, &[0, 0], &[])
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
    use kitsune_memory::{Memory, Perm};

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
    fn console_hash_is_stable_per_salt_and_model_is_original() {
        let (mut cfg, mut bed) = (Cfg::new(), bed());
        let a = bed.call(&mut cfg, 0x0003_0040, &[0x55D]);
        let b = bed.call(&mut cfg, 0x0003_0040, &[0x55D]);
        let c = bed.call(&mut cfg, 0x0003_0040, &[0x55E]);
        assert_eq!(a.words(), b.words());
        assert_ne!(a.words()[2..], c.words()[2..]);
        assert_eq!(bed.call(&mut cfg, 0x0005_0000, &[]).words()[2], 0);
    }

    #[test]
    fn display_and_sound_blocks_exist_with_documented_sizes() {
        let (mut cfg, mut bed) = (Cfg::new(), bed());
        assert_eq!(get(&mut cfg, &mut bed, 0x20, 0x0005_0005).words()[1], 0);
        assert_eq!(
            bed.mem.read_u32(OUT).unwrap(),
            62.0f32.to_bits(),
            "first stereo setting is 62.0"
        );
        assert_eq!(get(&mut cfg, &mut bed, 1, 0x0007_0001).words()[1], 0);
        assert_eq!(get(&mut cfg, &mut bed, 8, 0x0003_0001).words()[1], 0);
    }

    #[test]
    fn missing_blocks_wrong_sizes_and_bad_descriptors_are_refused() {
        let (mut cfg, mut bed) = (Cfg::new(), bed());
        // A block that is not populated.
        assert_eq!(
            get(&mut cfg, &mut bed, 4, 0x000F_0000).words()[1],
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
