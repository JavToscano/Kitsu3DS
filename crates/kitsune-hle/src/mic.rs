//! `mic:u`, the microphone.
//!
//! Command names follow 3dbrew's "MIC Services" page. There is no microphone here: nothing
//! is ever sampled, so the shared buffer a title maps stays as the title left it and the
//! "buffer full" event is never signalled. The gain, power and clamp a title sets are given
//! back when asked.

use kitsune_errors::Result;
use kitsune_kernel::{
    HleService, IpcRequest, IpcResponse, Object, ResetType, ResultCode, ServiceContext,
};

mod cmd {
    pub const IS_SAMPLING: u16 = 0x0006;
    pub const GET_BUFFER_FULL_EVENT: u16 = 0x0007;
    pub const SET_GAIN: u16 = 0x0008;
    pub const GET_GAIN: u16 = 0x0009;
    pub const SET_POWER: u16 = 0x000A;
    pub const GET_POWER: u16 = 0x000B;
    pub const SET_CLAMP: u16 = 0x000D;
    pub const GET_CLAMP: u16 = 0x000E;
}

/// The microphone service.
#[derive(Debug, Default)]
pub struct Mic {
    /// The "buffer full" event, once asked for.
    event: Option<u32>,
    gain: u8,
    power: bool,
    clamp: bool,
}

impl Mic {
    /// Service name.
    pub const NAME: &'static str = "mic:u";
}

impl HleService for Mic {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn save_state(
        &mut self,
        w: &mut kitsune_memory::state::Writer,
        _mem: &mut kitsune_memory::AddressSpace,
    ) -> Result<()> {
        w.put(&self.event);
        w.put(&self.gain);
        w.put(&self.power);
        w.put(&self.clamp);
        Ok(())
    }

    fn load_state(&mut self, r: &mut kitsune_memory::state::Reader<'_>) -> Result<()> {
        // A snapshot from before this port existed has nothing for it.
        if r.is_empty() {
            *self = Self::default();
        } else {
            self.event = r.get()?;
            self.gain = r.get()?;
            self.power = r.get()?;
            self.clamp = r.get()?;
        }
        Ok(())
    }

    fn dispatch(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse> {
        let ok = ResultCode::SUCCESS.0;
        let (id, n) = (request.command_id, &request.normal);
        Ok(match id {
            // IsSampling() -> bool: never.
            cmd::IS_SAMPLING if n.is_empty() => IpcResponse::new(id, &[ok, 0], &[]),
            // GetBufferFullEvent() -> "copy one handle" descriptor, event.
            cmd::GET_BUFFER_FULL_EVENT if n.is_empty() => {
                let handle = *self.event.get_or_insert_with(|| {
                    ctx.handles.insert(Object::Event {
                        signaled: false,
                        reset: ResetType::OneShot,
                    })
                });
                IpcResponse::new(id, &[ok], &[0, handle])
            }
            cmd::SET_GAIN if n.len() == 1 => {
                self.gain = n[0] as u8;
                IpcResponse::result(id, ResultCode::SUCCESS)
            }
            cmd::GET_GAIN if n.is_empty() => IpcResponse::new(id, &[ok, self.gain.into()], &[]),
            cmd::SET_POWER if n.len() == 1 => {
                self.power = n[0] & 0xFF != 0;
                IpcResponse::result(id, ResultCode::SUCCESS)
            }
            cmd::GET_POWER if n.is_empty() => IpcResponse::new(id, &[ok, self.power.into()], &[]),
            cmd::SET_CLAMP if n.len() == 1 => {
                self.clamp = n[0] & 0xFF != 0;
                IpcResponse::result(id, ResultCode::SUCCESS)
            }
            cmd::GET_CLAMP if n.is_empty() => IpcResponse::new(id, &[ok, self.clamp.into()], &[]),
            // Mapping the buffer, starting and stopping sampling and the rest are
            // acknowledged with nothing.
            _ => {
                ctx.log(
                    Self::NAME,
                    format!(
                        "stubbed command {:#010x} {:x?} {:x?}",
                        request.header, request.normal, request.translate
                    ),
                );
                IpcResponse::result(id, ResultCode::SUCCESS)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testbed::TestBed;

    #[test]
    fn nothing_is_sampled_and_what_is_set_is_given_back() {
        let (mut mic, mut bed) = (Mic::default(), TestBed::new());
        assert_eq!(
            bed.call(&mut mic, 0x0006_0000, &[]).words(),
            &[0x0006_0080, 0, 0]
        );
        let event = bed.call(&mut mic, 0x0007_0000, &[]).words().to_vec();
        assert_eq!(&event[..3], &[0x0007_0042, 0, 0]);
        assert!(matches!(
            bed.handles.get(event[3]),
            Some(Object::Event { .. })
        ));
        assert_eq!(bed.call(&mut mic, 0x0008_0040, &[43]).words()[1], 0);
        assert_eq!(
            bed.call(&mut mic, 0x0009_0000, &[]).words(),
            &[0x0009_0080, 0, 43]
        );
        assert_eq!(bed.call(&mut mic, 0x000A_0040, &[1]).words()[1], 0);
        assert_eq!(bed.call(&mut mic, 0x000B_0000, &[]).words()[2], 1);
        // Starting to sample is accepted.
        assert_eq!(bed.call(&mut mic, 0x0003_0140, &[0; 5]).words()[1], 0);
    }
}
