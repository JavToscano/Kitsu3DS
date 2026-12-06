//! IPC command buffer encoding and the HLE service interface.

use crate::KernelEvent;
use crate::handles::HandleTable;
use crate::result::ResultCode;
use kitsune_errors::Result;
use kitsune_memory::{AddressSpace, Memory};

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
    /// The calling process's memory, for buffers named in the request.
    pub mem: &'a mut AddressSpace,
    /// Thread-local storage address of the calling thread (where the command buffer lives).
    pub tls: u32,
    /// Services created during this request, registered by the kernel afterwards.
    pub new_services: &'a mut Vec<(String, Box<dyn HleService>)>,
    /// Counter used to name dynamically created sessions.
    pub next_session: &'a mut u32,
}

/// Offset of the static buffer descriptors inside the thread-local storage.
const STATIC_BUFFERS_OFFSET: u32 = 0x180;

/// A buffer in guest memory named by an IPC descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuestBuffer {
    /// Guest address.
    pub address: u32,
    /// Size in bytes.
    pub size: u32,
}

impl GuestBuffer {
    /// The static-buffer descriptor word for slot 0 (`size << 14 | id << 10 | 2`).
    pub fn descriptor(self) -> u32 {
        (self.size << 14) | 0x2
    }
}

impl ServiceContext<'_> {
    /// The receive buffer the caller registered in static-buffer slot `index` (descriptor type 2),
    /// or `None` if the slot holds no static buffer descriptor.
    pub fn static_buffer(&self, index: u32) -> Result<Option<GuestBuffer>> {
        let at = self.tls.wrapping_add(STATIC_BUFFERS_OFFSET + index * 8);
        let (desc, address) = (
            self.mem.read_u32(at)?,
            self.mem.read_u32(at.wrapping_add(4))?,
        );
        Ok((desc & 0xF == 0x2).then_some(GuestBuffer {
            address,
            size: desc >> 14,
        }))
    }

    /// The first guest address a shared memory block is mapped at, if it is mapped.
    pub fn shared_mapping(&self, handle: u32) -> Option<u32> {
        match self.handles.get(handle) {
            Some(crate::Object::SharedMemory { mappings, .. }) => mappings.first().copied(),
            _ => None,
        }
    }

    /// Signals the event behind `handle` (ignored if it is not an event).
    pub fn signal_event(&mut self, handle: u32) {
        if let Some(crate::Object::Event { signaled, .. }) = self.handles.get_mut(handle) {
            *signaled = true;
        }
    }

    /// Writes `data` at the start of `buffer`, failing if it does not fit.
    pub fn write_buffer(&mut self, buffer: GuestBuffer, data: &[u8]) -> Result<()> {
        if data.len() as u64 > u64::from(buffer.size) {
            return Err(kitsune_errors::KitsuneError::new(
                kitsune_errors::ErrorKind::InvalidMemoryAccess,
                "reply does not fit in the caller's buffer",
            )
            .with_context("size", data.len().to_string())
            .with_context("capacity", buffer.size.to_string()));
        }
        self.mem.write_bytes(buffer.address, data)
    }

    /// Reads a mapped buffer from the translate parameters: a read-only (`size << 4 | 0xA`),
    /// write-only (`| 0xC`) or read-write (`| 0xE`) descriptor followed by the address. Returns the
    /// buffer described at translate word `at` and the descriptor's low nibble.
    pub fn mapped_buffer(request: &IpcRequest, at: usize) -> Option<(GuestBuffer, u32)> {
        let desc = *request.translate.get(at)?;
        let address = *request.translate.get(at + 1)?;
        matches!(desc & 0xF, 0xA | 0xC | 0xE).then_some((
            GuestBuffer {
                address,
                size: desc >> 4,
            },
            desc & 0xF,
        ))
    }
}

impl ServiceContext<'_> {
    /// Records a message from `service` in the kernel's diagnostic log.
    pub fn log(&mut self, service: &str, message: String) {
        self.events.push(KernelEvent::ServiceLog {
            service: service.to_string(),
            message,
        });
    }

    /// Creates a new client session served by `service` (for example an open file) and returns
    /// its handle. The service lives as long as the kernel.
    pub fn open_session(&mut self, service: Box<dyn HleService>) -> u32 {
        let name = format!("#session{}", *self.next_session);
        *self.next_session += 1;
        self.new_services.push((name.clone(), service));
        self.handles
            .insert(crate::Object::Session { service: name })
    }

    /// Records that `service` received a command it does not implement and returns the failure
    /// response to send back. Use this instead of inventing a successful reply.
    pub fn unsupported_command(&mut self, service: &str, request: &IpcRequest) -> IpcResponse {
        self.events.push(KernelEvent::UnsupportedCommand {
            service: service.to_string(),
            header: request.header,
            params: request
                .normal
                .iter()
                .chain(&request.translate)
                .copied()
                .collect(),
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

    /// The virtual tick at which [`poll`](Self::poll) should next run (`None` for services that
    /// only react to requests). The kernel never lets time pass beyond this tick without polling.
    fn next_poll(&self) -> Option<u64> {
        None
    }

    /// Called when virtual time reaches [`next_poll`](Self::next_poll): the place for work that
    /// happens on its own, such as the display's vertical blank.
    fn poll(&mut self, _now: u64, _ctx: &mut ServiceContext<'_>) -> Result<()> {
        Ok(())
    }

    /// Called when the host has time to spare before the next stretch of emulation: the place
    /// to finish work that was left running on other threads. It must not change what the
    /// guest can observe.
    fn idle(&mut self) {}

    /// Told before a stretch of emulation whether the host is running behind the console's
    /// pace. A service may then leave out work whose only result is what the user sees (a
    /// picture drawn and never missed); it must not change what the guest can observe.
    fn hurry(&mut self, _behind: bool) {}

    /// Writes the service's state to a snapshot. `mem` is there for services that must first
    /// settle work held outside guest memory. Stateless services write nothing.
    fn save_state(
        &mut self,
        _w: &mut kitsune_memory::state::Writer,
        _mem: &mut AddressSpace,
    ) -> Result<()> {
        Ok(())
    }

    /// Restores what [`save_state`](Self::save_state) wrote. Host-side connections (the game
    /// image, input, screen sinks) are kept as they are.
    fn load_state(&mut self, _r: &mut kitsune_memory::state::Reader<'_>) -> Result<()> {
        Ok(())
    }

    /// For a session created at run time through [`ServiceContext::open_session`]: the name of
    /// the registered service that can recreate it and the kind it should be asked for.
    fn session_owner(&self) -> Option<(&str, &str)> {
        None
    }

    /// Recreates a session of `kind` that named this service as its owner, from the state its
    /// [`save_state`](Self::save_state) wrote. `None` if the kind is not known.
    fn restore_session(
        &mut self,
        _kind: &str,
        _r: &mut kitsune_memory::state::Reader<'_>,
    ) -> Result<Option<Box<dyn HleService>>> {
        Ok(None)
    }
}

/// When a periodic service that was due at `due` and got polled at `now` is due next: one
/// `period` after `due`, so that being polled late (services are polled between scheduling
/// turns) does not stretch its period. After missing a whole period it starts over from `now`
/// instead of catching up.
pub fn next_period(due: u64, now: u64, period: u64) -> u64 {
    let next = due.saturating_add(period);
    if next > now {
        next
    } else {
        now.saturating_add(period)
    }
}
