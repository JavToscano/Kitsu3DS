//! Minimal stubs for ports a title probes at start-up that the emulator does not need to do
//! anything useful for: SpotPass (`boss:U`), friends (`frd:u`), the title manager (`am:app`) and
//! add-on content purchases (`nim:aoc`), among others. Registering a port lets the
//! title obtain a session and issue commands (each answered with success) instead of failing to
//! find the port.

use kitsune_errors::Result;
use kitsune_kernel::{HleService, IpcRequest, IpcResponse, ResultCode, ServiceContext};

/// A port that answers every command with success and no data.
#[derive(Debug)]
pub struct Stub {
    name: &'static str,
}

impl Stub {
    /// Creates a stub answering as `name`.
    pub fn new(name: &'static str) -> Self {
        Self { name }
    }
}

impl HleService for Stub {
    fn name(&self) -> &str {
        self.name
    }

    fn dispatch(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse> {
        ctx.log(
            self.name,
            format!(
                "stubbed command {:#010x} {:x?} {:x?}",
                request.header, request.normal, request.translate
            ),
        );
        Ok(IpcResponse::result(request.command_id, ResultCode::SUCCESS))
    }
}
