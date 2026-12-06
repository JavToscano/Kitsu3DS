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
    pub const ENTER_EXCLUSIVE_STATE: u16 = 0x0001;
    pub const LEAVE_EXCLUSIVE_STATE: u16 = 0x0002;
    pub const SUSPEND_DAEMONS: u16 = 0x0006;
    pub const RESUME_DAEMONS: u16 = 0x0007;
    pub const SUSPEND_SCHEDULER: u16 = 0x0008;
    pub const RESUME_SCHEDULER: u16 = 0x0009;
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

    service_state!(suspend_mask, override_mask);

    fn dispatch(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse> {
        Ok(match request.command_id {
            // EnterExclusiveState(state) + process-id descriptor (3dbrew "NDM Services"): the
            // caller claims the network for itself (state 2 is local communication). With no
            // daemons to stop there is nothing to do; the state is logged, not kept.
            cmd::ENTER_EXCLUSIVE_STATE
                if request.normal.len() == 1 && request.translate.len() == 2 =>
            {
                ctx.log(
                    Self::NAME,
                    format!("EnterExclusiveState {}", request.normal[0]),
                );
                IpcResponse::result(cmd::ENTER_EXCLUSIVE_STATE, ResultCode::SUCCESS)
            }
            // LeaveExclusiveState() + process-id descriptor.
            cmd::LEAVE_EXCLUSIVE_STATE
                if request.normal.is_empty() && request.translate.len() == 2 =>
            {
                IpcResponse::result(cmd::LEAVE_EXCLUSIVE_STATE, ResultCode::SUCCESS)
            }
            // SuspendScheduler(asynchronous) and ResumeScheduler(): there is no scheduler of
            // network tasks to stop.
            id @ (cmd::SUSPEND_SCHEDULER | cmd::RESUME_SCHEDULER) if request.normal.len() <= 1 => {
                IpcResponse::result(id, ResultCode::SUCCESS)
            }
            cmd::SUSPEND_DAEMONS if request.normal.len() == 1 => {
                self.suspend_mask = Some(request.normal[0]);
                IpcResponse::result(cmd::SUSPEND_DAEMONS, ResultCode::SUCCESS)
            }
            // ResumeDaemons(mask): the daemons named by the mask are no longer suspended.
            cmd::RESUME_DAEMONS if request.normal.len() == 1 => {
                if let Some(mask) = self.suspend_mask.as_mut() {
                    *mask &= !request.normal[0];
                }
                IpcResponse::result(cmd::RESUME_DAEMONS, ResultCode::SUCCESS)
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
    use crate::testbed::TestBed;
    use kitsune_kernel::KernelEvent;

    #[test]
    fn daemon_commands_are_accepted_and_recorded() {
        let (mut ndm, mut bed) = (Ndm::new(), TestBed::new());
        assert_eq!(
            bed.call(&mut ndm, 0x0014_0040, &[1]).words(),
            &[0x0014_0040, 0]
        );
        assert_eq!(
            bed.call(&mut ndm, 0x0006_0040, &[1]).words(),
            &[0x0006_0040, 0]
        );
        assert_eq!((ndm.override_mask, ndm.suspend_mask), (Some(1), Some(1)));
        // ResumeDaemons clears the suspended daemons it names.
        assert_eq!(
            bed.call(&mut ndm, 0x0007_0040, &[1]).words(),
            &[0x0007_0040, 0]
        );
        assert_eq!(ndm.suspend_mask, Some(0));
        assert!(bed.events.is_empty());
    }

    #[test]
    fn the_exclusive_network_state_can_be_entered_and_left() {
        let (mut ndm, mut bed) = (Ndm::new(), TestBed::new());
        assert_eq!(
            bed.call_words(&mut ndm, &[0x0001_0042, 2, 0x20, 0]).words(),
            &[0x0001_0040, 0]
        );
        assert_eq!(
            bed.call_words(&mut ndm, &[0x0002_0002, 0x20, 0]).words(),
            &[0x0002_0040, 0]
        );
    }

    #[test]
    fn other_commands_are_refused_and_reported() {
        let (mut ndm, mut bed) = (Ndm::new(), TestBed::new());
        let r = bed.call(&mut ndm, 0x0001_0000, &[]);
        assert_eq!(r.words()[1], ResultCode::INVALID_COMMAND_HEADER.0);
        assert_eq!(
            bed.events,
            [KernelEvent::UnsupportedCommand {
                service: "ndm:u".into(),
                header: 0x0001_0000,
                params: vec![]
            }]
        );
    }
}
