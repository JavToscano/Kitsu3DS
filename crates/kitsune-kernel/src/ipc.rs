//! IPC command buffer encoding and the HLE service interface.

use crate::KernelEvent;
use crate::handles::HandleTable;
use crate::result::ResultCode;
use kitsune_errors::Result;

/// Words in a thread's IPC command buffer.
pub const COMMAND_WORDS: usize = 64;
/// Offset of the command buffer inside the thread-local storage.
pub const COMMAND_BUFFER_OFFSET: u32 = 0x80;

/// A decoded IPC request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpcRequest {
    /// The raw header word.
    pub header: u32,
    /// Command ID (header bits 16-31).
    pub command_id: u16,
    /// Normal parameter words.
    pub normal: Vec<u32>,
    /// Translate parameter words (descriptors and their data).
    pub translate: Vec<u32>,
}

impl IpcRequest {
    /// Decodes the command buffer, validating the declared parameter counts.
    pub fn parse(words: &[u32; COMMAND_WORDS]) -> Option<Self> {
        let header = words[0];
        let normal = ((header >> 6) & 0x3F) as usize;
        let translate = (header & 0x3F) as usize;
        if 1 + normal + translate > COMMAND_WORDS {
            return None;
        }
        Some(Self {
            header,
            command_id: (header >> 16) as u16,
            normal: words[1..1 + normal].to_vec(),
            translate: words[1 + normal..1 + normal + translate].to_vec(),
        })
    }
}

/// An IPC response: written back to the command buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpcResponse {
    words: Vec<u32>,
}

impl IpcResponse {
    /// Builds a response with `normal` parameters (the first is normally the result code) and
    /// `translate` words.
    pub fn new(command_id: u16, normal: &[u32], translate: &[u32]) -> Self {
        let header =
            (u32::from(command_id) << 16) | ((normal.len() as u32) << 6) | translate.len() as u32;
        let mut words = vec![header];
        words.extend_from_slice(normal);
        words.extend_from_slice(translate);
        Self { words }
    }

    /// A response carrying only a result code.
    pub fn result(command_id: u16, code: ResultCode) -> Self {
        Self::new(command_id, &[code.0], &[])
    }

    /// The words to write into the command buffer.
    pub fn words(&self) -> &[u32] {
        &self.words
    }
}

/// What services may use while handling a request.
pub struct ServiceContext<'a> {
    /// The process handle table.
    pub handles: &'a mut HandleTable,
    /// Kernel diagnostics.
    pub events: &'a mut Vec<KernelEvent>,
}

impl ServiceContext<'_> {
    /// Records that `service` received a command it does not implement and returns the failure
    /// response to send back. Use this instead of inventing a successful reply.
    pub fn unsupported_command(&mut self, service: &str, request: &IpcRequest) -> IpcResponse {
        self.events.push(KernelEvent::UnsupportedCommand {
            service: service.to_string(),
            header: request.header,
        });
        IpcResponse::result(request.command_id, ResultCode::INVALID_COMMAND_HEADER)
    }
}

/// A high-level-emulated service.
pub trait HleService {
    /// The service name, for example `fs:USER`.
    fn name(&self) -> &str;

    /// Handles one request. Unknown commands must return a failure response (never a fabricated
    /// success); the kernel records them as diagnostics.
    fn dispatch(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse>;
}
