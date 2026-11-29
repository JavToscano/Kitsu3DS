//! `ptm:u`, power and pedometer.
//!
//! Command headers follow 3dbrew's "PTM Services" page, which gives names only. Reply layouts
//! (one value byte after the result for the state queries; a write-only mapped buffer for
//! `GetStepHistory`) follow from the headers' word counts and are unverified. The values
//! reported describe a console that is plugged in, fully charged, with its shell open and a
//! pedometer that has counted nothing; there is no real power or motion hardware.

use kitsune_errors::Result;
use kitsune_kernel::{HleService, IpcRequest, IpcResponse, ResultCode, ServiceContext};

mod cmd {
    pub const GET_ADAPTER_STATE: u16 = 0x0005;
    pub const GET_SHELL_STATE: u16 = 0x0006;
    pub const GET_BATTERY_LEVEL: u16 = 0x0007;
    pub const GET_BATTERY_CHARGE_STATE: u16 = 0x0008;
    pub const GET_PEDOMETER_STATE: u16 = 0x0009;
    pub const GET_STEP_HISTORY: u16 = 0x000B;
    pub const GET_TOTAL_STEP_COUNT: u16 = 0x000C;
}

/// Battery level reported: the top of the 0..=5 scale.
pub const BATTERY_LEVEL: u32 = 5;

/// The power/pedometer service.
#[derive(Debug, Default)]
pub struct Ptm;

impl Ptm {
    /// Service name.
    pub const NAME: &'static str = "ptm:u";
}

impl HleService for Ptm {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn dispatch(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse> {
        let ok = ResultCode::SUCCESS.0;
        let value = |v: u32| Some(IpcResponse::new(request.command_id, &[ok, v], &[]));
        let reply = match request.command_id {
            // Plugged in, shell open, charging not in progress (full), pedometer idle.
            cmd::GET_ADAPTER_STATE if request.normal.is_empty() => value(1),
            cmd::GET_SHELL_STATE if request.normal.is_empty() => value(1),
            cmd::GET_BATTERY_LEVEL if request.normal.is_empty() => value(BATTERY_LEVEL),
            cmd::GET_BATTERY_CHARGE_STATE if request.normal.is_empty() => value(0),
            cmd::GET_PEDOMETER_STATE if request.normal.is_empty() => value(0),
            cmd::GET_TOTAL_STEP_COUNT if request.normal.is_empty() => value(0),
            // GetStepHistory(hours, start time u64) -> one u16 per hour in the mapped buffer.
            cmd::GET_STEP_HISTORY if request.normal.len() == 3 && request.translate.len() == 2 => {
                let (hours, desc, ptr) = (
                    request.normal[0],
                    request.translate[0],
                    request.translate[1],
                );
                if desc != ((hours * 2) << 4) | 0xC || hours > 0x1000 {
                    None
                } else {
                    ctx.mem.write_bytes(ptr, &vec![0u8; hours as usize * 2])?;
                    Some(IpcResponse::new(cmd::GET_STEP_HISTORY, &[ok], &[desc, ptr]))
                }
            }
            _ => None,
        };
        Ok(match reply {
            Some(r) => r,
            None => ctx.unsupported_command(Self::NAME, request),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testbed::TestBed;
    use kitsune_memory::Perm;

    #[test]
    fn state_queries_report_a_charged_plugged_in_console() {
        let (mut ptm, mut bed) = (Ptm, TestBed::new());
        assert_eq!(
            bed.call(&mut ptm, 0x0007_0000, &[]).words(),
            &[0x0007_0080, 0, 5]
        );
        assert_eq!(bed.call(&mut ptm, 0x0005_0000, &[]).words()[2], 1);
        assert_eq!(bed.call(&mut ptm, 0x0008_0000, &[]).words()[2], 0);
    }

    #[test]
    fn step_history_is_zero_filled() {
        let (mut ptm, mut bed) = (Ptm, TestBed::new());
        bed.mem.map_zeroed(0x0030_0000, 0x1000, Perm::RW).unwrap();
        bed.mem.write_bytes(0x0030_0000, &[0xFF; 0x30]).unwrap();
        let r = bed.call_words(&mut ptm, &[0x000B_00C2, 0x18, 0, 0, 0x30C, 0x0030_0000]);
        assert_eq!(r.words()[1], 0);
        assert_eq!(
            bed.mem.read_bytes(0x0030_0000, 0x30).unwrap(),
            vec![0u8; 0x30]
        );
    }

    #[test]
    fn other_commands_are_reported() {
        let (mut ptm, mut bed) = (Ptm, TestBed::new());
        let r = bed.call(&mut ptm, 0x0001_0002, &[0]);
        assert_eq!(r.words()[1], ResultCode::INVALID_COMMAND_HEADER.0);
        assert_eq!(bed.events.len(), 1);
    }
}
