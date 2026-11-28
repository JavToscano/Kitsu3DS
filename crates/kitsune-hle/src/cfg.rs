//! `cfg:u`, the system configuration service (skeleton while commands are being discovered).

use kitsune_errors::Result;
use kitsune_kernel::{HleService, IpcRequest, IpcResponse, ServiceContext};

/// The configuration service.
#[derive(Debug, Default)]
pub struct Cfg;

impl Cfg {
    /// Service name.
    pub const NAME: &'static str = "cfg:u";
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
        Ok(ctx.unsupported_command(Self::NAME, request))
    }
}
