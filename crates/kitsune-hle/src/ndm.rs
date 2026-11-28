//! `ndm:u`, the network daemon manager.
//!
//! No network daemons exist in this emulator, so the daemon-control commands software sends at
//! start-up have nothing to act on: they are accepted and their argument recorded. Any other
//! command is refused and reported.
//!
//! `0x0006` is believed to be `SuspendDaemons` and `0x0014` a daemon-override command; the names
//! are from memory and **unverified** (the documentation page could not be fetched). Both take one
//! parameter and reply with only a result code, which follows from their headers.

use kitsune_errors::Result;
use kitsune_kernel::{HleService, IpcRequest, IpcResponse, ResultCode, ServiceContext};

mod cmd {
    pub const SUSPEND_DAEMONS: u16 = 0x0006;
    pub const OVERRIDE_DAEMONS: u16 = 0x0014;
}

/// The network daemon manager service.
#[derive(Debug, Default)]
pub struct Ndm {
    /// Argument of the last `0x0006` command.
    pub suspend_mask: Option<u32>,
    /// Argument of the last `0x0014` command.
    pub override_mask: Option<u32>,
}

impl Ndm {
    /// Service name.
    pub const NAME: &'static str = "ndm:u";

    /// Creates the service.
    pub fn new() -> Self {
        Self::default()
    }
}

impl HleService for Ndm {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn dispatch(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse> {
        Ok(match request.command_id {
            cmd::SUSPEND_DAEMONS if request.normal.len() == 1 => {
                self.suspend_mask = Some(request.normal[0]);
                IpcResponse::result(cmd::SUSPEND_DAEMONS, ResultCode::SUCCESS)
            }
            cmd::OVERRIDE_DAEMONS if request.normal.len() == 1 => {
                self.override_mask = Some(request.normal[0]);
                IpcResponse::result(cmd::OVERRIDE_DAEMONS, ResultCode::SUCCESS)
            }
            _ => ctx.unsupported_command(Self::NAME, request),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kitsune_kernel::{HandleTable, KernelEvent};

    fn call(
        ndm: &mut Ndm,
        events: &mut Vec<KernelEvent>,
        header: u32,
        normal: &[u32],
    ) -> IpcResponse {
        let mut handles = HandleTable::new();
        let mut words = [0u32; 64];
        words[0] = header;
        words[1..1 + normal.len()].copy_from_slice(normal);
        let request = IpcRequest::parse(&words).unwrap();
        ndm.dispatch(
            &request,
            &mut ServiceContext {
                handles: &mut handles,
                events,
            },
        )
        .unwrap()
    }

    #[test]
    fn daemon_commands_are_accepted_and_recorded() {
        let (mut ndm, mut events) = (Ndm::new(), Vec::new());
        assert_eq!(
            call(&mut ndm, &mut events, 0x0014_0040, &[1]).words(),
            &[0x0014_0040, 0]
        );
        assert_eq!(
            call(&mut ndm, &mut events, 0x0006_0040, &[1]).words(),
            &[0x0006_0040, 0]
        );
        assert_eq!((ndm.override_mask, ndm.suspend_mask), (Some(1), Some(1)));
        assert!(events.is_empty());
    }

    #[test]
    fn other_commands_are_refused_and_reported() {
        let (mut ndm, mut events) = (Ndm::new(), Vec::new());
        let r = call(&mut ndm, &mut events, 0x0001_0000, &[]);
        assert_eq!(r.words()[1], ResultCode::INVALID_COMMAND_HEADER.0);
        assert_eq!(
            events,
            [KernelEvent::UnsupportedCommand {
                service: "ndm:u".into(),
                header: 0x0001_0000
            }]
        );
    }
}
