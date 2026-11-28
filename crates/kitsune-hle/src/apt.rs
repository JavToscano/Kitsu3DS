//! `APT:A`/`APT:S`/`APT:U`, the applet manager.
//!
//! Only the start-up handshake is implemented so far: `GetLockHandle`, `Initialize` and `Enable`.
//! The applet state machine (parameters, home menu, sleep) is not modelled.

use kitsune_errors::Result;
use kitsune_kernel::{
    HleService, IpcRequest, IpcResponse, Object, ResetType, ResultCode, ServiceContext,
};

/// Command IDs (the high half of the IPC header).
mod cmd {
    pub const GET_LOCK_HANDLE: u16 = 0x0001;
    pub const INITIALIZE: u16 = 0x0002;
    pub const ENABLE: u16 = 0x0003;
    pub const SET_SCREEN_CAPTURE_POST_PERMISSION: u16 = 0x0055;
}

/// The applet manager service.
#[derive(Debug, Default)]
pub struct Apt {
    lock: Option<u32>,
    events: Option<(u32, u32)>,
    /// Application id and attributes given to `Initialize`.
    pub initialized: Option<(u32, u32)>,
    /// Attributes given to `Enable`.
    pub enabled: Option<u32>,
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
}

impl HleService for Apt {
    fn name(&self) -> &str {
        Self::NAME
    }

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
                // Translate: copy-handles descriptor for two handles, then the handles.
                IpcResponse::new(cmd::INITIALIZE, &[ok], &[0x0400_0000, notification, resume])
            }
            // Enable(attributes)
            cmd::ENABLE if request.normal.len() == 1 => {
                self.enabled = Some(request.normal[0]);
                IpcResponse::result(cmd::ENABLE, ResultCode::SUCCESS)
            }
            // SetScreenCapturePostPermission(permission): the layout follows from the header
            // (one normal parameter, result only in the reply).
            cmd::SET_SCREEN_CAPTURE_POST_PERMISSION if request.normal.len() == 1 => {
                self.screen_capture_post_permission = Some(request.normal[0]);
                IpcResponse::result(cmd::SET_SCREEN_CAPTURE_POST_PERMISSION, ResultCode::SUCCESS)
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
        apt: &mut Apt,
        handles: &mut HandleTable,
        events: &mut Vec<KernelEvent>,
        header: u32,
        normal: &[u32],
    ) -> IpcResponse {
        let mut words = [0u32; 64];
        words[0] = header;
        words[1..1 + normal.len()].copy_from_slice(normal);
        let request = IpcRequest::parse(&words).unwrap();
        apt.dispatch(&request, &mut ServiceContext { handles, events })
            .unwrap()
    }

    #[test]
    fn start_up_handshake() {
        let (mut apt, mut handles, mut events) = (Apt::new(), HandleTable::new(), Vec::new());
        let r = call(&mut apt, &mut handles, &mut events, 0x0001_0040, &[0]);
        assert_eq!(
            &r.words()[..3],
            &[0x0001_00C2, 0, 0],
            "header: 3 normal + 2 translate words"
        );
        let lock = r.words()[5];
        assert!(matches!(
            handles.get(lock),
            Some(Object::Mutex { owner: None, .. })
        ));
        let again = call(&mut apt, &mut handles, &mut events, 0x0001_0040, &[0]);
        assert_eq!(
            again.words()[5],
            lock,
            "the same lock handle is returned each time"
        );

        let r = call(
            &mut apt,
            &mut handles,
            &mut events,
            0x0002_0080,
            &[0x300, 0],
        );
        assert_eq!(&r.words()[..3], &[0x0002_0043, 0, 0x0400_0000]);
        let (notification, resume) = (r.words()[3], r.words()[4]);
        assert_ne!(notification, resume);
        for h in [notification, resume] {
            assert!(matches!(
                handles.get(h),
                Some(Object::Event {
                    signaled: false,
                    reset: ResetType::OneShot
                })
            ));
        }
        assert_eq!(apt.initialized, Some((0x300, 0)));

        let r = call(&mut apt, &mut handles, &mut events, 0x0003_0040, &[0]);
        assert_eq!(r.words(), &[0x0003_0040, 0]);
        assert_eq!(apt.enabled, Some(0));

        let r = call(&mut apt, &mut handles, &mut events, 0x0055_0040, &[2]);
        assert_eq!(r.words(), &[0x0055_0040, 0]);
        assert_eq!(apt.screen_capture_post_permission, Some(2));
        assert!(events.is_empty(), "no diagnostics for handled commands");
    }

    #[test]
    fn unknown_commands_fail_loudly() {
        let (mut apt, mut handles, mut events) = (Apt::new(), HandleTable::new(), Vec::new());
        let r = call(&mut apt, &mut handles, &mut events, 0x0099_0000, &[]);
        assert_eq!(r.words()[1], ResultCode::INVALID_COMMAND_HEADER.0);
        assert_eq!(
            events,
            [KernelEvent::UnsupportedCommand {
                service: "APT:A".into(),
                header: 0x0099_0000
            }]
        );
        // A known command with the wrong parameter count is also refused.
        let r = call(&mut apt, &mut handles, &mut events, 0x0003_0000, &[]);
        assert_eq!(r.words()[1], ResultCode::INVALID_COMMAND_HEADER.0);
    }
}
