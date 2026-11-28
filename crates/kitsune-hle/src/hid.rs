//! `hid:USER`, the input service.
//!
//! The command layouts and the shared memory format follow the public 3dbrew pages ("HID
//! Services", "HID Shared Memory", `HID:GetIPCHandles`). The shared block starts zeroed (no
//! buttons pressed, nothing touching the screen); nothing updates it yet, so the events returned
//! by `GetIPCHandles` are never signalled.

use kitsune_errors::Result;
use kitsune_kernel::{
    HleService, IpcRequest, IpcResponse, Object, ResetType, ResultCode, ServiceContext,
};

mod cmd {
    pub const GET_IPC_HANDLES: u16 = 0x000A;
    pub const ENABLE_ACCELEROMETER: u16 = 0x0011;
    pub const DISABLE_ACCELEROMETER: u16 = 0x0012;
    pub const ENABLE_GYROSCOPE_LOW: u16 = 0x0013;
    pub const DISABLE_GYROSCOPE_LOW: u16 = 0x0014;
}

/// Address the shared block is mapped at when the process asks for the default.
pub const SHARED_MEMORY_ADDRESS: u32 = 0x1000_0000;
/// Size of the shared memory block (system versions 4.4 to 9.0).
pub const SHARED_MEMORY_SIZE: usize = 0x2B0;
/// Offsets of the sections inside the shared block.
pub mod layout {
    /// Pad (buttons and circle pad) section.
    pub const PAD: usize = 0x0;
    /// Touch screen section.
    pub const TOUCH: usize = 0xA8;
    /// Accelerometer section.
    pub const ACCELEROMETER: usize = 0x108;
    /// Gyroscope section.
    pub const GYROSCOPE: usize = 0x158;
    /// DebugPad section.
    pub const DEBUG_PAD: usize = 0x238;
}

/// Handles returned by `GetIPCHandles`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpcHandles {
    /// The shared memory block.
    pub shared_memory: u32,
    /// Pad updated (twice, as documented), accelerometer, gyroscope and debug pad events.
    pub events: [u32; 5],
}

/// The input service.
#[derive(Debug, Default)]
pub struct Hid {
    handles: Option<IpcHandles>,
    /// Whether the accelerometer is enabled.
    pub accelerometer: bool,
    /// Whether the low-rate gyroscope is enabled.
    pub gyroscope: bool,
}

impl Hid {
    /// Service name.
    pub const NAME: &'static str = "hid:USER";

    /// Creates the service.
    pub fn new() -> Self {
        Self::default()
    }

    /// The handles given to the process, once it has asked for them.
    pub fn ipc_handles(&self) -> Option<IpcHandles> {
        self.handles
    }
}

impl HleService for Hid {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn dispatch(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse> {
        Ok(match request.command_id {
            // GetIPCHandles() -> descriptor for 7 handles, shared memory handle, 5 event handles.
            cmd::GET_IPC_HANDLES if request.normal.is_empty() => {
                let h = *self.handles.get_or_insert_with(|| {
                    let shared_memory = ctx.handles.insert(Object::SharedMemory {
                        data: vec![0; SHARED_MEMORY_SIZE],
                        mappings: Vec::new(),
                        default_address: SHARED_MEMORY_ADDRESS,
                    });
                    let mut event = || {
                        ctx.handles.insert(Object::Event {
                            signaled: false,
                            reset: ResetType::OneShot,
                        })
                    };
                    IpcHandles {
                        shared_memory,
                        events: [event(), event(), event(), event(), event()],
                    }
                });
                let e = h.events;
                IpcResponse::new(
                    cmd::GET_IPC_HANDLES,
                    &[ResultCode::SUCCESS.0],
                    &[0x1400_0000, h.shared_memory, e[0], e[1], e[2], e[3], e[4]],
                )
            }
            // Enable/Disable{Accelerometer,GyroscopeLow}(): result only.
            id @ (cmd::ENABLE_ACCELEROMETER
            | cmd::DISABLE_ACCELEROMETER
            | cmd::ENABLE_GYROSCOPE_LOW
            | cmd::DISABLE_GYROSCOPE_LOW)
                if request.normal.is_empty() =>
            {
                let on = id == cmd::ENABLE_ACCELEROMETER || id == cmd::ENABLE_GYROSCOPE_LOW;
                if id <= cmd::DISABLE_ACCELEROMETER {
                    self.accelerometer = on;
                } else {
                    self.gyroscope = on;
                }
                IpcResponse::result(id, ResultCode::SUCCESS)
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
    fn get_ipc_handles_returns_a_shared_block_and_five_events() {
        let (mut hid, mut bed) = (Hid::new(), TestBed::new());
        let r = bed.call_words(&mut hid, &[0x000A_0000]);
        let w = r.words();
        assert_eq!(
            &w[..3],
            &[0x000A_0047, 0, 0x1400_0000],
            "1 normal + 7 translate words"
        );
        assert_eq!(w.len(), 9);
        match bed.handles.get(w[3]) {
            Some(Object::SharedMemory { data, mappings, .. }) => {
                assert_eq!(data.len(), SHARED_MEMORY_SIZE);
                assert!(data.iter().all(|&b| b == 0) && mappings.is_empty());
            }
            other => panic!("expected shared memory, got {other:?}"),
        }
        for &e in &w[4..9] {
            assert!(matches!(
                bed.handles.get(e),
                Some(Object::Event {
                    signaled: false,
                    ..
                })
            ));
        }
        let again = bed.call_words(&mut hid, &[0x000A_0000]);
        assert_eq!(
            again.words(),
            r.words(),
            "the same handles are returned each time"
        );
        assert_eq!(hid.ipc_handles().unwrap().shared_memory, w[3]);
    }

    #[test]
    fn sensors_can_be_enabled_and_disabled() {
        let (mut hid, mut bed) = (Hid::new(), TestBed::new());
        assert_eq!(
            bed.call_words(&mut hid, &[0x0011_0000]).words(),
            &[0x0011_0040, 0]
        );
        assert!(hid.accelerometer && !hid.gyroscope);
        assert_eq!(
            bed.call_words(&mut hid, &[0x0013_0000]).words(),
            &[0x0013_0040, 0]
        );
        assert!(hid.gyroscope);
        bed.call_words(&mut hid, &[0x0012_0000]);
        bed.call_words(&mut hid, &[0x0014_0000]);
        assert!(!hid.accelerometer && !hid.gyroscope);
        assert!(bed.events.is_empty());
    }

    #[test]
    fn unlisted_commands_are_reported() {
        let (mut hid, mut bed) = (Hid::new(), TestBed::new());
        // GetSoundVolume is documented but not implemented here yet.
        let r = bed.call_words(&mut hid, &[0x0017_0000]);
        assert_eq!(r.words()[1], ResultCode::INVALID_COMMAND_HEADER.0);
        assert!(matches!(
            bed.events[0],
            KernelEvent::UnsupportedCommand {
                header: 0x0017_0000,
                ..
            }
        ));
    }
}
