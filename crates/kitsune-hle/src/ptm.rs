//! `ptm:u`, power and pedometer (skeleton while commands are being discovered).

use kitsune_errors::Result;
use kitsune_kernel::{HleService, IpcRequest, IpcResponse, ServiceContext};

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
        Ok(ctx.unsupported_command(Self::NAME, request))
    }
}
