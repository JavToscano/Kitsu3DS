//! `cecd:u`, StreetPass.
//!
//! Command names follow 3dbrew's "CECD Services" page. There is no StreetPass here: the
//! service is idle for ever and its events are never signalled, but a title that waits on
//! them needs them to be events.

use kitsune_errors::Result;
use kitsune_kernel::{
    HleService, IpcRequest, IpcResponse, Object, ResetType, ResultCode, ServiceContext,
};

mod cmd {
    pub const GET_CECD_STATE: u16 = 0x000E;
    pub const GET_CEC_INFO_EVENT_HANDLE: u16 = 0x000F;
    pub const GET_CHANGE_STATE_EVENT_HANDLE: u16 = 0x0010;
}

/// State reported: idle (from 3dbrew's list of states; **unverified against a console**).
pub const STATE_IDLE: u32 = 1;

/// The StreetPass service.
#[derive(Debug, Default)]
pub struct Cecd {
    /// The "info" and "state changed" events, once asked for.
    events: [Option<u32>; 2],
}

impl Cecd {
    /// Service name.
    pub const NAME: &'static str = "cecd:u";
}

impl HleService for Cecd {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn save_state(
        &mut self,
        w: &mut kitsune_memory::state::Writer,
        _mem: &mut kitsune_memory::AddressSpace,
    ) -> Result<()> {
        w.put(&self.events);
        Ok(())
    }

    fn load_state(&mut self, r: &mut kitsune_memory::state::Reader<'_>) -> Result<()> {
        // A snapshot from when this port kept nothing has nothing for it.
        self.events = if r.is_empty() { [None; 2] } else { r.get()? };
        Ok(())
    }

    fn dispatch(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse> {
        let ok = ResultCode::SUCCESS.0;
        Ok(match request.command_id {
            cmd::GET_CECD_STATE if request.normal.is_empty() => {
                IpcResponse::new(request.command_id, &[ok, STATE_IDLE], &[])
            }
            // Get{CecInfo,ChangeState}EventHandle() -> "copy one handle" descriptor, event.
            id @ (cmd::GET_CEC_INFO_EVENT_HANDLE | cmd::GET_CHANGE_STATE_EVENT_HANDLE)
                if request.normal.is_empty() =>
            {
                let which = usize::from(id == cmd::GET_CHANGE_STATE_EVENT_HANDLE);
                let handle = *self.events[which].get_or_insert_with(|| {
                    ctx.handles.insert(Object::Event {
                        signaled: false,
                        reset: ResetType::OneShot,
                    })
                });
                IpcResponse::new(id, &[ok], &[0, handle])
            }
            // The rest (opening and reading message boxes, ...) is acknowledged with nothing.
            _ => {
                ctx.log(
                    Self::NAME,
                    format!(
                        "stubbed command {:#010x} {:x?} {:x?}",
                        request.header, request.normal, request.translate
                    ),
                );
                IpcResponse::result(request.command_id, ResultCode::SUCCESS)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testbed::TestBed;

    #[test]
    fn the_events_are_events_and_stay_the_same() {
        let (mut cecd, mut bed) = (Cecd::default(), TestBed::new());
        let a = bed.call(&mut cecd, 0x000F_0000, &[]).words().to_vec();
        assert_eq!(&a[..3], &[0x000F_0042, 0, 0]);
        assert!(matches!(bed.handles.get(a[3]), Some(Object::Event { .. })));
        let b = bed.call(&mut cecd, 0x0010_0000, &[]).words().to_vec();
        assert_ne!(a[3], b[3]);
        assert_eq!(bed.call(&mut cecd, 0x000F_0000, &[]).words()[3], a[3]);
        assert_eq!(
            bed.call(&mut cecd, 0x000E_0000, &[]).words(),
            &[0x000E_0080, 0, 1]
        );
    }
}
