//! `err:f`, the error display port. It only reports: the `Throw` request software makes on a
//! fatal error is logged (raw words and a best-effort text view), and then acknowledged.
//!
//! Header values follow 3dbrew's "ErrDisp" page, which lists the two commands but not the
//! `ErrorInfo` layout, so the words are not decoded beyond printable ASCII.

use kitsune_errors::Result;
use kitsune_kernel::{HleService, IpcRequest, IpcResponse, ResultCode, ServiceContext};

/// The error display service.
#[derive(Debug, Default)]
pub struct ErrF;

impl ErrF {
    /// Service name.
    pub const NAME: &'static str = "err:f";
}

impl HleService for ErrF {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn dispatch(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse> {
        match request.command_id {
            // Throw(ErrorInfo): 0x20 normal words.
            0x0001 => {
                let text: String = request
                    .normal
                    .iter()
                    .flat_map(|w| w.to_le_bytes())
                    .map(|b| {
                        if (0x20..0x7F).contains(&b) {
                            b as char
                        } else {
                            '.'
                        }
                    })
                    .collect();
                ctx.log(
                    Self::NAME,
                    format!("Throw {:x?} text \"{text}\"", request.normal),
                );
                Ok(IpcResponse::result(0x0001, ResultCode::SUCCESS))
            }
            // SetUserString(size, buffer)
            0x0002 => Ok(IpcResponse::result(0x0002, ResultCode::SUCCESS)),
            _ => Ok(ctx.unsupported_command(Self::NAME, request)),
        }
    }
}
