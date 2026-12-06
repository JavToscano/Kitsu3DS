//! `APT:A`/`APT:S`/`APT:U`, the applet manager.
//!
//! Implemented: the start-up handshake (`GetLockHandle`, `Initialize`, `Enable`,
//! `SetScreenCapturePostPermission`, `NotifyToWait`) and the parameter queue
//! (`GlanceParameter`, `ReceiveParameter`). The applet state machine (home menu, sleep, library
//! applets) is not modelled.
//!
//! Layouts follow the public 3dbrew pages for each command (checked against them, not against
//! hardware). Result codes marked "assumed" are not documented there and are placeholders.

use kitsune_errors::Result;
use kitsune_kernel::{
    HleService, IpcRequest, IpcResponse, Object, ResetType, ResultCode, ServiceContext,
};
use std::collections::VecDeque;

/// Command IDs (the high half of the IPC header).
mod cmd {
    pub const GET_LOCK_HANDLE: u16 = 0x0001;
    pub const INITIALIZE: u16 = 0x0002;
    pub const ENABLE: u16 = 0x0003;
    pub const RECEIVE_PARAMETER: u16 = 0x000D;
    pub const GLANCE_PARAMETER: u16 = 0x000E;
    pub const REPLY_SLEEP_QUERY: u16 = 0x003E;
    pub const REPLY_SLEEP_NOTIFICATION_COMPLETE: u16 = 0x003F;
    pub const NOTIFY_TO_WAIT: u16 = 0x0043;
    pub const GET_SHARED_FONT: u16 = 0x0044;
    pub const APPLET_UTILITY: u16 = 0x004B;
    pub const SET_APP_CPU_TIME_LIMIT: u16 = 0x004F;
    pub const GET_APP_CPU_TIME_LIMIT: u16 = 0x0050;
    pub const SET_SCREEN_CAPTURE_POST_PERMISSION: u16 = 0x0055;
}

/// Application id of the HOME menu, the sender of the start-up parameter.
pub const HOME_MENU_APP_ID: u32 = 0x101;
/// Message command meaning "wake up" (`COMMAND_WAKEUP`).
pub const COMMAND_WAKEUP: u32 = 1;
/// Returned by `ReceiveParameter`/`GlanceParameter` when no parameter is pending. The pages say an
/// error is returned but not its value, so this number is an **assumed placeholder**.
pub const NO_PARAMETER: ResultCode = ResultCode(0xC880_CFFA);
/// Address the shared font block is to be mapped at (the "map address" of `GetSharedFont`).
/// The font's internal pointers are absolute and built for this base (e.g. the FINF glyph-info
/// pointer reads 0x1BC000BC for the data at file offset 0xBC), and software dereferences them as is.
pub const SHARED_FONT_ADDRESS: u32 = 0x1BC0_0000;
/// Largest parameter the interface carries.
const MAX_PARAMETER: u32 = 0x1000;

/// A message waiting to be delivered to the application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parameter {
    /// Sending applet id.
    pub sender: u32,
    /// Message command (`COMMAND_*`).
    pub command: u32,
    /// Payload.
    pub data: Vec<u8>,
}

/// The applet manager service.
#[derive(Debug, Default)]
pub struct Apt {
    lock: Option<u32>,
    events: Option<(u32, u32)>,
    parameters: VecDeque<Parameter>,
    shared_font: Option<Vec<u8>>,
    shared_font_handle: Option<u32>,
    /// Transition currently locked through `LockTransition`/`TryLockTransition`.
    pub locked_transition: Option<u32>,
    /// Application id and attributes given to `Initialize`.
    pub initialized: Option<(u32, u32)>,
    /// Attributes given to `Enable`.
    pub enabled: Option<u32>,
    /// Application id given to the last `NotifyToWait`.
    pub notified_to_wait: Option<u32>,
    /// Percent given to the last `SetAppCpuTimeLimit` (0 before any). Not part of a saved
    /// state: nothing depends on it but the answer to `GetAppCpuTimeLimit`.
    pub cpu_time_limit: u32,
    /// Value given to `SetScreenCapturePostPermission`.
    pub screen_capture_post_permission: Option<u32>,
}

impl Apt {
    /// Creates the service.
    pub fn new() -> Self {
        Self::default()
    }

    /// Canonical name; `APT:S` and `APT:U` are registered as aliases of it.
    pub const NAME: &'static str = "APT:A";

    /// Supplies the system shared font as the complete shared memory image (0x80-byte header
    /// followed by the font data), taken from the user's own console. It is copyrighted and is
    /// never shipped with Kitsu3DS; without it `GetSharedFont` fails.
    pub fn set_shared_font(&mut self, image: Vec<u8>) {
        self.shared_font = Some(image);
        self.shared_font_handle = None;
    }

    /// Queues a parameter for the application.
    pub fn push_parameter(&mut self, parameter: Parameter) {
        self.parameters.push_back(parameter);
    }

    /// Replies to `ReceiveParameter` (`consume`) or `GlanceParameter`. With nothing queued the
    /// reply is an error (the value is an assumed placeholder, see [`NO_PARAMETER`]).
    fn parameter_reply(
        &mut self,
        id: u16,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
        consume: bool,
    ) -> Result<IpcResponse> {
        let capacity = request.normal[1].min(MAX_PARAMETER);
        let pending = if consume {
            self.parameters.pop_front()
        } else {
            self.parameters.front().cloned()
        };
        let Some(message) = pending else {
            return Ok(IpcResponse::result(id, NO_PARAMETER));
        };
        let size = message.data.len() as u32;
        let (desc, ptr) = match ctx.static_buffer(0)? {
            Some(buffer) => {
                if size > capacity {
                    return Ok(IpcResponse::result(id, ResultCode::OUT_OF_RANGE));
                }
                ctx.write_buffer(buffer, &message.data)?;
                (buffer.descriptor(), buffer.address)
            }
            None => (0, 0),
        };
        Ok(IpcResponse::new(
            id,
            &[ResultCode::SUCCESS.0, message.sender, message.command, size],
            // Word 5 is the handle descriptor: "move handle" (0x10) for Receive, 0 for Glance.
            &[if consume { 0x10 } else { 0 }, 0, desc, ptr],
        ))
    }
}

impl HleService for Apt {
    fn name(&self) -> &str {
        Self::NAME
    }

    service_state!(
        lock,
        events,
        parameters,
        shared_font_handle,
        locked_transition,
        initialized,
        enabled,
        notified_to_wait,
        screen_capture_post_permission,
    );

    fn dispatch(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse> {
        let ok = ResultCode::SUCCESS.0;
        Ok(match request.command_id {
            // GetLockHandle(flags) -> attributes, state, lock mutex handle.
            cmd::GET_LOCK_HANDLE if request.normal.len() == 1 => {
                let lock = *self.lock.get_or_insert_with(|| {
                    ctx.handles.insert(Object::Mutex {
                        owner: None,
                        count: 0,
                    })
                });
                IpcResponse::new(cmd::GET_LOCK_HANDLE, &[ok, 0, 0], &[0, lock])
            }
            // Initialize(app id, attributes) -> notification event, resume event.
            cmd::INITIALIZE if request.normal.len() == 2 => {
                let (notification, resume) = *self.events.get_or_insert_with(|| {
                    let mut event = || {
                        ctx.handles.insert(Object::Event {
                            signaled: false,
                            reset: ResetType::OneShot,
                        })
                    };
                    (event(), event())
                });
                self.initialized = Some((request.normal[0], request.normal[1]));
                // The resume event fires at the start of execution (and when control returns from
                // the HOME menu); a one-shot event stays signalled until the application waits.
                if let Some(Object::Event { signaled, .. }) = ctx.handles.get_mut(resume) {
                    *signaled = true;
                }
                // The HOME menu hands a freshly started application a wake-up message.
                if self.parameters.is_empty() {
                    self.push_parameter(Parameter {
                        sender: HOME_MENU_APP_ID,
                        command: COMMAND_WAKEUP,
                        data: Vec::new(),
                    });
                }
                // Translate: copy-handles descriptor for two handles, then the handles.
                IpcResponse::new(cmd::INITIALIZE, &[ok], &[0x0400_0000, notification, resume])
            }
            // Enable(attributes)
            cmd::ENABLE if request.normal.len() == 1 => {
                self.enabled = Some(request.normal[0]);
                IpcResponse::result(cmd::ENABLE, ResultCode::SUCCESS)
            }
            // ReceiveParameter(app id, max size) / GlanceParameter: same reply; glance keeps the message.
            cmd::RECEIVE_PARAMETER if request.normal.len() == 2 => {
                self.parameter_reply(cmd::RECEIVE_PARAMETER, request, ctx, true)?
            }
            cmd::GLANCE_PARAMETER if request.normal.len() == 2 => {
                self.parameter_reply(cmd::GLANCE_PARAMETER, request, ctx, false)?
            }
            // GetSharedFont() -> map address, shared memory handle.
            cmd::GET_SHARED_FONT if request.normal.is_empty() => match &self.shared_font {
                Some(image) => {
                    let handle = *self.shared_font_handle.get_or_insert_with(|| {
                        ctx.handles.insert(Object::SharedMemory {
                            data: image.clone(),
                            mappings: Vec::new(),
                            default_address: SHARED_FONT_ADDRESS,
                        })
                    });
                    IpcResponse::new(
                        cmd::GET_SHARED_FONT,
                        &[ok, SHARED_FONT_ADDRESS],
                        &[0, handle],
                    )
                }
                // No font was provided: refuse (and say so) instead of handing out an empty block.
                None => ctx.unsupported_command(Self::NAME, request),
            },
            // NotifyToWait(app id): one parameter, result only (from the header).
            cmd::NOTIFY_TO_WAIT if request.normal.len() == 1 => {
                self.notified_to_wait = Some(request.normal[0]);
                IpcResponse::result(cmd::NOTIFY_TO_WAIT, ResultCode::SUCCESS)
            }
            // ReplySleepQuery(app id, reply): the answer to "may the system sleep?". Software also
            // sends it unprompted to refuse sleep while it is busy. The emulated system never
            // sleeps, so the answer is only acknowledged.
            cmd::REPLY_SLEEP_QUERY if request.normal.len() == 2 => {
                IpcResponse::result(cmd::REPLY_SLEEP_QUERY, ResultCode::SUCCESS)
            }
            // ReplySleepNotificationComplete(app id).
            cmd::REPLY_SLEEP_NOTIFICATION_COMPLETE if request.normal.len() == 1 => {
                IpcResponse::result(cmd::REPLY_SLEEP_NOTIFICATION_COMPLETE, ResultCode::SUCCESS)
            }
            // SetScreenCapturePostPermission(permission): one parameter, result only.
            cmd::SET_SCREEN_CAPTURE_POST_PERMISSION if request.normal.len() == 1 => {
                self.screen_capture_post_permission = Some(request.normal[0]);
                IpcResponse::result(cmd::SET_SCREEN_CAPTURE_POST_PERMISSION, ResultCode::SUCCESS)
            }
            // SetAppCpuTimeLimit(1, percent): the share of the second core the application
            // may use. Threads are scheduled the same whatever it is; it is only remembered.
            cmd::SET_APP_CPU_TIME_LIMIT if request.normal.len() == 2 && request.normal[0] == 1 => {
                self.cpu_time_limit = request.normal[1];
                IpcResponse::result(cmd::SET_APP_CPU_TIME_LIMIT, ResultCode::SUCCESS)
            }
            // GetAppCpuTimeLimit(1) -> percent.
            cmd::GET_APP_CPU_TIME_LIMIT if request.normal.len() == 1 && request.normal[0] == 1 => {
                IpcResponse::new(cmd::GET_APP_CPU_TIME_LIMIT, &[ok, self.cpu_time_limit], &[])
            }
            // AppletUtility(utility, input size, output size) + input buffer descriptor and pointer;
            // the output goes to the caller's static buffer.
            cmd::APPLET_UTILITY if request.normal.len() == 3 && request.translate.len() == 2 => {
                self.applet_utility(request, ctx)?
            }
            _ => ctx.unsupported_command(Self::NAME, request),
        })
    }
}

impl Apt {
    /// `AppletUtility`. The utility ids come from the 3dbrew page; ids it lists as unknown are
    /// refused and reported.
    fn applet_utility(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse> {
        let (utility, input_size, output_size) =
            (request.normal[0], request.normal[1], request.normal[2]);
        let (desc, input_ptr) = (request.translate[0], request.translate[1]);
        if desc != (input_size << 14) | 0x402
            || input_size > MAX_PARAMETER
            || output_size > MAX_PARAMETER
        {
            return Ok(IpcResponse::result(
                cmd::APPLET_UTILITY,
                ResultCode::INVALID_ENUM_VALUE,
            ));
        }
        let input = ctx.mem.read_bytes(input_ptr, input_size as usize)?;
        let arg = (input.len() >= 4)
            .then(|| u32::from_le_bytes([input[0], input[1], input[2], input[3]]));
        // The byte to write to the output buffer, if the utility produces one.
        let output: Option<u8> = match (utility, arg) {
            // ClearPowerButtonState, ClearExclusiveControl, SleepIfShellClosed, StartExitTask,
            // SetPowerButtonClick: nothing to do without a home menu or power button.
            (0 | 3 | 4 | 10 | 12, _) => None,
            // LockTransition(transition)
            (5, Some(t)) => {
                self.locked_transition = Some(t);
                None
            }
            // TryLockTransition(transition) -> bool
            (6, Some(t)) => {
                let free = self.locked_transition.is_none();
                if free {
                    self.locked_transition = Some(t);
                }
                Some(u8::from(free))
            }
            // UnlockTransition(transition)
            (7, Some(t)) => {
                if self.locked_transition == Some(t) {
                    self.locked_transition = None;
                }
                None
            }
            // SetInitialSenderId(id), UnlockCartAndSdSlot(unlocked): recorded nowhere yet.
            (11 | 16, Some(_)) => None,
            _ => return Ok(ctx.unsupported_command(Self::NAME, request)),
        };
        if let (Some(byte), Some(buffer)) = (output, ctx.static_buffer(0)?)
            && output_size >= 1
        {
            ctx.write_buffer(buffer, &[byte])?;
        }
        // Reply: result code and the applet's own result code (0).
        Ok(IpcResponse::new(
            cmd::APPLET_UTILITY,
            &[ResultCode::SUCCESS.0, 0],
            &[],
        ))
    }
}

kitsune_memory::impl_state!(Parameter {
    sender,
    command,
    data
});

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testbed::TestBed;
    use kitsune_kernel::KernelEvent;
    use kitsune_memory::Memory;

    #[test]
    fn the_cpu_time_limit_is_remembered() {
        let (mut apt, mut bed) = (Apt::new(), TestBed::new());
        assert_eq!(
            bed.call(&mut apt, 0x004F_0080, &[1, 30]).words(),
            &[0x004F_0040, 0]
        );
        assert_eq!(
            bed.call(&mut apt, 0x0050_0040, &[1]).words(),
            &[0x0050_0080, 0, 30]
        );
    }

    #[test]
    fn start_up_handshake() {
        let (mut apt, mut bed) = (Apt::new(), TestBed::new());
        let r = bed.call(&mut apt, 0x0001_0040, &[0]);
        assert_eq!(
            &r.words()[..3],
            &[0x0001_00C2, 0, 0],
            "header: 3 normal + 2 translate words"
        );
        let lock = r.words()[5];
        assert!(matches!(
            bed.handles.get(lock),
            Some(Object::Mutex { owner: None, .. })
        ));
        assert_eq!(
            bed.call(&mut apt, 0x0001_0040, &[0]).words()[5],
            lock,
            "same lock handle each time"
        );

        let r = bed.call(&mut apt, 0x0002_0080, &[0x300, 0]);
        assert_eq!(&r.words()[..3], &[0x0002_0043, 0, 0x0400_0000]);
        let (notification, resume) = (r.words()[3], r.words()[4]);
        assert_ne!(notification, resume);
        assert!(matches!(
            bed.handles.get(notification),
            Some(Object::Event {
                signaled: false,
                reset: ResetType::OneShot
            })
        ));
        assert!(matches!(
            bed.handles.get(resume),
            Some(Object::Event {
                signaled: true,
                reset: ResetType::OneShot
            })
        ));
        assert_eq!(apt.initialized, Some((0x300, 0)));

        assert_eq!(
            bed.call(&mut apt, 0x0003_0040, &[0]).words(),
            &[0x0003_0040, 0]
        );
        assert_eq!(apt.enabled, Some(0));
        assert_eq!(
            bed.call(&mut apt, 0x0055_0040, &[2]).words(),
            &[0x0055_0040, 0]
        );
        assert_eq!(apt.screen_capture_post_permission, Some(2));
        assert_eq!(
            bed.call(&mut apt, 0x0043_0040, &[0x300]).words(),
            &[0x0043_0040, 0]
        );
        assert_eq!(apt.notified_to_wait, Some(0x300));
        assert_eq!(
            bed.call(&mut apt, 0x003E_0080, &[0x300, 0]).words(),
            &[0x003E_0040, 0]
        );
        assert_eq!(
            bed.call(&mut apt, 0x003F_0040, &[0x300]).words(),
            &[0x003F_0040, 0]
        );
        assert!(bed.events.is_empty(), "no diagnostics for handled commands");
    }

    #[test]
    fn glance_keeps_the_wakeup_message_and_receive_consumes_it() {
        let (mut apt, mut bed) = (Apt::new(), TestBed::new());
        bed.static_buffer(0, 0x0030_0000, 0x1000);
        bed.call(&mut apt, 0x0002_0080, &[0x300, 0]);

        let glance = bed.call(&mut apt, 0x000E_0080, &[0x300, 0x1000]);
        let w = glance.words();
        assert_eq!(
            &w[..5],
            &[0x000E_0104, 0, HOME_MENU_APP_ID, COMMAND_WAKEUP, 0]
        );
        assert_eq!(w.len(), 9, "4 normal + 4 translate words");
        assert_eq!(
            (w[7], w[8]),
            ((0x1000 << 14) | 0x2, 0x0030_0000),
            "the static buffer descriptor is echoed"
        );
        let again = bed.call(&mut apt, 0x000E_0080, &[0x300, 0x1000]);
        assert_eq!(
            again.words()[3],
            COMMAND_WAKEUP,
            "glancing does not consume"
        );

        let received = bed.call(&mut apt, 0x000D_0080, &[0x300, 0x1000]);
        assert_eq!(
            &received.words()[..5],
            &[0x000D_0104, 0, HOME_MENU_APP_ID, COMMAND_WAKEUP, 0]
        );
        assert_eq!(
            received.words()[5],
            0x10,
            "ReceiveParameter returns a move-handle descriptor"
        );
        assert_eq!(glance.words()[5], 0, "GlanceParameter returns a plain 0");
        let empty = bed.call(&mut apt, 0x000D_0080, &[0x300, 0x1000]);
        assert_eq!(
            empty.words()[1],
            NO_PARAMETER.0,
            "nothing pending is an error"
        );
        assert_eq!(
            bed.call(&mut apt, 0x000E_0080, &[0x300, 0x1000]).words()[1],
            NO_PARAMETER.0
        );
    }

    #[test]
    fn parameter_data_is_written_to_the_callers_buffer() {
        let (mut apt, mut bed) = (Apt::new(), TestBed::new());
        bed.static_buffer(0, 0x0030_0000, 0x100);
        apt.push_parameter(Parameter {
            sender: 0x200,
            command: 5,
            data: b"hello".to_vec(),
        });
        let r = bed.call(&mut apt, 0x000D_0080, &[0x300, 0x100]);
        assert_eq!(&r.words()[1..5], &[0, 0x200, 5, 5]);
        assert_eq!(bed.mem.read_bytes(0x0030_0000, 5).unwrap(), b"hello");

        // A parameter larger than the size the caller allows is refused and stays queued.
        apt.push_parameter(Parameter {
            sender: 1,
            command: 5,
            data: vec![7; 64],
        });
        let r = bed.call(&mut apt, 0x000D_0080, &[0x300, 16]);
        assert_eq!(r.words()[1], ResultCode::OUT_OF_RANGE.0);
    }

    #[test]
    fn unknown_commands_and_wrong_parameter_counts_fail_loudly() {
        let (mut apt, mut bed) = (Apt::new(), TestBed::new());
        let r = bed.call(&mut apt, 0x0099_0000, &[]);
        assert_eq!(r.words()[1], ResultCode::INVALID_COMMAND_HEADER.0);
        assert_eq!(
            bed.events,
            [KernelEvent::UnsupportedCommand {
                service: "APT:A".into(),
                header: 0x0099_0000,
                params: vec![]
            }]
        );
        assert_eq!(
            bed.call(&mut apt, 0x0003_0000, &[]).words()[1],
            ResultCode::INVALID_COMMAND_HEADER.0
        );
    }

    fn utility(
        bed: &mut TestBed,
        apt: &mut Apt,
        id: u32,
        input: &[u8],
        output_size: u32,
    ) -> IpcResponse {
        bed.mem.write_bytes(0x0030_1800, input).unwrap();
        let n = input.len() as u32;
        bed.call_words(
            apt,
            &[
                0x004B_00C2,
                id,
                n,
                output_size,
                (n << 14) | 0x402,
                0x0030_1800,
            ],
        )
    }

    #[test]
    fn applet_utility_transition_locking() {
        let (mut apt, mut bed) = (Apt::new(), TestBed::new());
        bed.static_buffer(0, 0x0030_1000, 0x10);
        let r = utility(&mut bed, &mut apt, 7, &4u32.to_le_bytes(), 1);
        assert_eq!(
            r.words(),
            &[0x004B_0080, 0, 0],
            "UnlockTransition: result and applet result only"
        );

        // TryLockTransition returns whether it got the lock, written to the output buffer.
        let r = utility(&mut bed, &mut apt, 6, &4u32.to_le_bytes(), 1);
        assert_eq!(r.words()[1], 0);
        assert_eq!(
            bed.mem.read_u8(0x0030_1000).unwrap(),
            1,
            "first try succeeds"
        );
        utility(&mut bed, &mut apt, 6, &4u32.to_le_bytes(), 1);
        assert_eq!(bed.mem.read_u8(0x0030_1000).unwrap(), 0, "already locked");
        assert_eq!(apt.locked_transition, Some(4));
        utility(&mut bed, &mut apt, 7, &4u32.to_le_bytes(), 1);
        assert_eq!(apt.locked_transition, None);
        utility(&mut bed, &mut apt, 5, &9u32.to_le_bytes(), 0);
        assert_eq!(apt.locked_transition, Some(9), "LockTransition");
        assert!(bed.events.is_empty());
    }

    #[test]
    fn applet_utility_rejects_unknown_ids_and_bad_descriptors() {
        let (mut apt, mut bed) = (Apt::new(), TestBed::new());
        bed.static_buffer(0, 0x0030_1000, 0x10);
        // Utility 1 is documented only as unknown.
        let r = utility(&mut bed, &mut apt, 1, &[0; 4], 1);
        assert_eq!(r.words()[1], ResultCode::INVALID_COMMAND_HEADER.0);
        assert_eq!(bed.events.len(), 1);
        // A known utility without its 4-byte argument is also refused.
        let r = utility(&mut bed, &mut apt, 7, &[], 1);
        assert_eq!(r.words()[1], ResultCode::INVALID_COMMAND_HEADER.0);
    }

    #[test]
    fn shared_font_needs_a_user_supplied_image() {
        let (mut apt, mut bed) = (Apt::new(), TestBed::new());
        let r = bed.call_words(&mut apt, &[0x0044_0000]);
        assert_eq!(
            r.words()[1],
            ResultCode::INVALID_COMMAND_HEADER.0,
            "no font was provided"
        );
        assert_eq!(bed.events.len(), 1);

        apt.set_shared_font(vec![2, 0, 0, 0, 1, 0, 0, 0]);
        let r = bed.call_words(&mut apt, &[0x0044_0000]);
        assert_eq!(&r.words()[..4], &[0x0044_0082, 0, SHARED_FONT_ADDRESS, 0]);
        let handle = r.words()[4];
        assert!(
            matches!(bed.handles.get(handle), Some(Object::SharedMemory { data, .. }) if data.len() == 8)
        );
        assert_eq!(
            bed.call_words(&mut apt, &[0x0044_0000]).words()[4],
            handle,
            "one block per font"
        );
    }
}
