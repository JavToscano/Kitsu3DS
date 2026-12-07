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
use kitsune_memory::Memory as _;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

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
    pub const GET_APPLET_INFO: u16 = 0x0006;
    pub const IS_REGISTERED: u16 = 0x0009;
    pub const SEND_PARAMETER: u16 = 0x000C;
    pub const PREPARE_TO_START_LIBRARY_APPLET: u16 = 0x0018;
    pub const START_LIBRARY_APPLET: u16 = 0x001E;
    pub const PRELOAD_LIBRARY_APPLET: u16 = 0x0016;
    pub const SEND_CAPTURE_BUFFER_INFO: u16 = 0x0040;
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
/// Message command meaning "request".
pub const COMMAND_REQUEST: u32 = 2;
/// Message command meaning "response".
pub const COMMAND_RESPONSE: u32 = 3;
/// Message command meaning "woken because the applet exited".
pub const COMMAND_WAKEUP_BY_EXIT: u32 = 0xA;
/// The largest buffer for captured screens made (both screens at four bytes a pixel, the
/// top one twice, fit in less).
const CAPTURE_MOST: u32 = 0x10_0000;
/// The Mii picker, as a system applet and as one an application starts.
const MII_SELECTOR: [u32; 2] = [0x202, 0x402];

/// What an applet gives back when it ends. The Mii picker's result is the only one known
/// here (3dbrew "Mii Selector": 0x84 bytes: a code, 0 for "one was picked"; whether it is a
/// guest and which; the Mii's data, two bytes of padding and the checksum of both, most
/// significant byte first; a guest's name): it says the stand-in Mii was picked, since
/// titles ask again until one is. The other applets give nothing back.
fn closed_applet(applet: u32) -> Vec<u8> {
    if MII_SELECTOR.contains(&applet) {
        let mut result = vec![0; 0x84];
        let end = 0x0C + crate::mii::MII_LEN;
        result[0x0C..end].copy_from_slice(&crate::mii::stand_in_mii());
        let sum = crate::mii::checksum(&result[0x0C..end + 2]);
        result[end + 2..end + 4].copy_from_slice(&sum.to_be_bytes());
        result
    } else {
        Vec::new()
    }
}

/// The software keyboard, as a library applet.
const KEYBOARD: u32 = 0x401;
/// Size of the keyboard's parameters.
const KEYBOARD_STATE: usize = 0x400;
/// Places in the keyboard's parameters, as the homebrew library's header lays them out
/// (libctru, `SwkbdState`; **not compared with a console here**).
mod swkbd {
    pub const TYPE: usize = 0x00;
    pub const BUTTONS_LESS_ONE: usize = 0x04;
    pub const VALID_INPUT: usize = 0x08;
    pub const MAX_TEXT: usize = 0x20;
    pub const HINT: usize = 0x90;
    pub const HINT_MOST: usize = 64;
    pub const MULTILINE: usize = 0x113;
    pub const INITIAL_TEXT_OFFSET: usize = 0x120;
    pub const RESULT: usize = 0x138;
    pub const TEXT_OFFSET: usize = 0x144;
    pub const TEXT_LENGTH: usize = 0x148;
}

/// What a title asks of the software keyboard.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyboardRequest {
    /// What the empty field shows.
    pub hint: String,
    /// The text the field starts with.
    pub initial: String,
    /// The most characters it takes (UTF-16 units).
    pub most: usize,
    /// Whether only digits are asked for.
    pub digits: bool,
    /// Whether the text may have several lines.
    pub lines: bool,
    /// Whether an empty text is taken.
    pub may_be_empty: bool,
    /// Whether there is a button to give up.
    pub may_cancel: bool,
}

impl KeyboardRequest {
    /// `text` as the keyboard would hand it over: cut to the most it takes, and `None` if
    /// the title would not take it (empty or blank where that is not allowed).
    pub fn accepted(&self, text: &str) -> Option<Vec<u16>> {
        let mut units: Vec<u16> = text.encode_utf16().collect();
        units.truncate(self.most.max(1));
        let blank = String::from_utf16_lossy(&units).trim().is_empty();
        (self.may_be_empty || !blank).then_some(units)
    }
}

/// Where whoever shows the keyboard and the service meet: the service leaves what is asked
/// in `request`; the answer is put in `answer`, the text or `None` for giving up.
#[derive(Debug, Default)]
pub struct Keyboard {
    /// What is being asked, until it is answered.
    pub request: Option<KeyboardRequest>,
    /// The answer, until the service takes it.
    pub answer: Option<Option<String>>,
}

/// Shared handle to a [`Keyboard`].
pub type SharedKeyboard = Arc<Mutex<Keyboard>>;

/// A keyboard the title is waiting for.
#[derive(Debug)]
struct Typing {
    request: KeyboardRequest,
    /// The parameters the title gave, which go back with the result in them.
    state: Vec<u8>,
    /// The memory the text goes to.
    shared: u32,
}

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
    /// The memory for the captured screens that goes with an applet's response still to be
    /// received. Not part of a saved state.
    capture: Option<u32>,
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
    /// Who shows the software keyboard, if anybody. Without, it answers by itself.
    keyboard: Option<SharedKeyboard>,
    /// The keyboard the title is waiting for. Not part of a saved state: a state saved
    /// while the keyboard is up resumes with the title still waiting.
    typing: Option<Typing>,
    /// When the keyboard's answer is next looked for.
    typing_poll: u64,
}

impl Apt {
    /// Creates the service.
    pub fn new() -> Self {
        Self::default()
    }

    /// Has the software keyboard shown through `keyboard` instead of answering by itself.
    pub fn set_keyboard(&mut self, keyboard: SharedKeyboard) {
        self.keyboard = Some(keyboard);
    }

    /// What the title's keyboard parameters ask for.
    fn keyboard_request(state: &[u8], initial: String) -> KeyboardRequest {
        let word = |at: usize| {
            u32::from_le_bytes([state[at], state[at + 1], state[at + 2], state[at + 3]])
        };
        let half = |at: usize| u16::from_le_bytes([state[at], state[at + 1]]);
        let hint: Vec<u16> = (0..swkbd::HINT_MOST)
            .map(|i| half(swkbd::HINT + 2 * i))
            .take_while(|&c| c != 0)
            .collect();
        KeyboardRequest {
            hint: String::from_utf16_lossy(&hint),
            initial,
            most: usize::from(half(swkbd::MAX_TEXT)),
            digits: word(swkbd::TYPE) == 2,
            lines: state[swkbd::MULTILINE] != 0,
            may_be_empty: word(swkbd::VALID_INPUT) == 0,
            may_cancel: word(swkbd::BUTTONS_LESS_ONE) > 0,
        }
    }

    /// Ends the keyboard the title waits for with `text`, or with its giving-up button.
    fn finish_typing(
        &mut self,
        ctx: &mut ServiceContext<'_>,
        text: Option<Vec<u16>>,
    ) -> Result<()> {
        let Some(mut typing) = self.typing.take() else {
            return Ok(());
        };
        let state = &mut typing.state;
        let buttons = u32::from_le_bytes([state[4], state[5], state[6], state[7]]).min(2);
        // The result names the button: of one, of two or of three, counted from the left;
        // the rightmost takes the text and the leftmost gives up.
        let result = match (&text, buttons) {
            (_, 0) => 0,
            (Some(_), 1) => 2,
            (None, 1) => 1,
            (Some(_), _) => 5,
            (None, _) => 3,
        };
        let units = text.unwrap_or_default();
        let mut bytes: Vec<u8> = units.iter().flat_map(|c| c.to_le_bytes()).collect();
        bytes.extend([0, 0]);
        // The text goes to the start of the memory the title shared.
        match ctx.shared_mapping(typing.shared) {
            Some(base) => ctx.mem.kernel_write(base, &bytes)?,
            None => {
                if let Some(Object::SharedMemory { data, .. }) = ctx.handles.get_mut(typing.shared)
                    && data.len() >= bytes.len()
                {
                    data[..bytes.len()].copy_from_slice(&bytes);
                }
            }
        }
        state[swkbd::RESULT..swkbd::RESULT + 4].copy_from_slice(&(result as u32).to_le_bytes());
        state[swkbd::TEXT_OFFSET..swkbd::TEXT_OFFSET + 4].copy_from_slice(&0u32.to_le_bytes());
        state[swkbd::TEXT_LENGTH..swkbd::TEXT_LENGTH + 2]
            .copy_from_slice(&(units.len() as u16).to_le_bytes());
        self.deliver(
            ctx,
            Parameter {
                sender: KEYBOARD,
                command: COMMAND_WAKEUP_BY_EXIT,
                data: typing.state,
            },
        );
        Ok(())
    }

    /// Starts the software keyboard with the title's parameters at `at` and the memory
    /// `shared` for the text. Returns whether the parameters were a keyboard's.
    fn start_typing(
        &mut self,
        ctx: &mut ServiceContext<'_>,
        at: u32,
        size: u32,
        shared: u32,
    ) -> Result<bool> {
        if size as usize != KEYBOARD_STATE {
            return Ok(false);
        }
        let Ok(state) = ctx.mem.read_bytes(at, KEYBOARD_STATE) else {
            return Ok(false);
        };
        // The text the field starts with is in the shared memory, where the parameters say.
        let from = u32::from_le_bytes([
            state[swkbd::INITIAL_TEXT_OFFSET],
            state[swkbd::INITIAL_TEXT_OFFSET + 1],
            state[swkbd::INITIAL_TEXT_OFFSET + 2],
            state[swkbd::INITIAL_TEXT_OFFSET + 3],
        ]);
        let mut initial = Vec::new();
        if let Some(base) = ctx.shared_mapping(shared) {
            for i in 0..256u32 {
                match ctx
                    .mem
                    .read_u16(base.wrapping_add(from).wrapping_add(2 * i))
                {
                    Ok(0) | Err(_) => break,
                    Ok(unit) => initial.push(unit),
                }
            }
        }
        let request = Self::keyboard_request(&state, String::from_utf16_lossy(&initial));
        self.typing = Some(Typing {
            request: request.clone(),
            state,
            shared,
        });
        if let Some(keyboard) = &self.keyboard {
            if let Ok(mut keyboard) = keyboard.lock() {
                keyboard.answer = None;
                keyboard.request = Some(request);
            }
        } else {
            // Nobody to show it: what the field started with, or a name, is typed.
            let text = if request.initial.trim().is_empty() {
                if request.digits { "1" } else { "Kitsu" }
            } else {
                &request.initial
            };
            let text = request.accepted(text);
            self.finish_typing(ctx, text)?;
        }
        Ok(true)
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

    /// Queues a parameter and signals the event that says one is waiting.
    fn deliver(&mut self, ctx: &mut ServiceContext<'_>, parameter: Parameter) {
        self.push_parameter(parameter);
        if let Some((_, resume)) = self.events {
            ctx.signal_event(resume);
        }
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
        // An applet's response comes with the memory for the captured screens. A glance
        // gets a handle of its own: the title closes what it is given each time.
        let handle = if message.command == COMMAND_RESPONSE {
            if consume {
                self.capture.take()
            } else {
                self.capture.and_then(|h| ctx.handles.duplicate(h))
            }
            .unwrap_or(0)
        } else {
            0
        };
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
            &[if consume { 0x10 } else { 0 }, handle, desc, ptr],
        ))
    }
}

impl HleService for Apt {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn save_state(
        &mut self,
        w: &mut kitsune_memory::state::Writer,
        _mem: &mut kitsune_memory::AddressSpace,
    ) -> Result<()> {
        w.put(&self.lock);
        w.put(&self.events);
        w.put(&self.parameters);
        w.put(&self.shared_font_handle);
        w.put(&self.locked_transition);
        w.put(&self.initialized);
        w.put(&self.enabled);
        w.put(&self.notified_to_wait);
        w.put(&self.screen_capture_post_permission);
        Ok(())
    }

    /// A keyboard being shown is not part of a snapshot: the state loaded is of a moment in
    /// which the title was not waiting for this one, so it is put away.
    fn load_state(&mut self, r: &mut kitsune_memory::state::Reader<'_>) -> Result<()> {
        self.lock = r.get()?;
        self.events = r.get()?;
        self.parameters = r.get()?;
        self.shared_font_handle = r.get()?;
        self.locked_transition = r.get()?;
        self.initialized = r.get()?;
        self.enabled = r.get()?;
        self.notified_to_wait = r.get()?;
        self.screen_capture_post_permission = r.get()?;
        self.typing = None;
        if let Some(Ok(mut keyboard)) = self.keyboard.as_ref().map(|k| k.lock()) {
            keyboard.request = None;
            keyboard.answer = None;
        }
        Ok(())
    }

    fn next_poll(&self) -> Option<u64> {
        self.typing.as_ref().map(|_| self.typing_poll)
    }

    /// While the title waits for the keyboard: once a frame, whether it has been answered.
    /// An answer the title would not take (empty where a text is needed, giving up where
    /// there is no button for it) is asked for again.
    fn poll(&mut self, now: u64, ctx: &mut ServiceContext<'_>) -> Result<()> {
        self.typing_poll = now + crate::gsp::TICKS_PER_FRAME;
        let Some(typing) = &self.typing else {
            return Ok(());
        };
        let Some(keyboard) = self.keyboard.clone() else {
            return Ok(());
        };
        let Ok(mut keyboard) = keyboard.lock() else {
            return Ok(());
        };
        let Some(answer) = keyboard.answer.take() else {
            return Ok(());
        };
        let text = match answer {
            Some(text) => typing.request.accepted(&text).map(Some),
            None => typing.request.may_cancel.then_some(None),
        };
        match text {
            Some(text) => {
                keyboard.request = None;
                drop(keyboard);
                self.finish_typing(ctx, text)
            }
            None => {
                keyboard.request = Some(typing.request.clone());
                Ok(())
            }
        }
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
            // PreloadLibraryApplet(applet id): there are no applets here to load, and none is
            // ever started; a title that loads one ahead of time (Super Mario 3D Land, the
            // Mii picker) is told it went well.
            cmd::PRELOAD_LIBRARY_APPLET if request.normal.len() == 1 => {
                ctx.log(
                    Self::NAME,
                    format!("PreloadLibraryApplet {:#x}", request.normal[0]),
                );
                IpcResponse::result(cmd::PRELOAD_LIBRARY_APPLET, ResultCode::SUCCESS)
            }
            // GetAppletInfo(applet id) -> title id, media type, registered, loaded, attributes.
            // Every applet asked about is said to be registered and loaded, which is what a
            // title that preloaded one waits for; the title id and attributes are zero
            // (**not what a console says**).
            cmd::GET_APPLET_INFO if request.normal.len() == 1 => {
                IpcResponse::new(cmd::GET_APPLET_INFO, &[ok, 0, 0, 0, 1, 1, 0], &[])
            }
            // SendParameter(sender, receiver, command, size) + handle and buffer. The only
            // one there is anybody to answer is a request to an applet (before starting
            // it, a title hands it the buffer the screens are captured into): the applet's
            // response is queued as if it had come.
            cmd::SEND_PARAMETER if request.normal.len() == 4 => {
                let (receiver, command) = (request.normal[1], request.normal[2]);
                ctx.log(
                    Self::NAME,
                    format!(
                        "SendParameter to {receiver:#x}, command {command}, data {:x?}",
                        request.translate.get(3).and_then(|&at| ctx
                            .mem
                            .read_bytes(at, request.normal[3] as usize)
                            .ok())
                    ),
                );
                if command == COMMAND_REQUEST {
                    // The request says how large the buffer for the captured screens has
                    // to be (its first word); the applet answers with the memory for it.
                    let size = request
                        .translate
                        .get(3)
                        .filter(|_| request.normal[3] >= 4)
                        .and_then(|&at| ctx.mem.read_bytes(at, 4).ok())
                        .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                        .min(CAPTURE_MOST) as usize;
                    self.capture = Some(ctx.handles.insert(Object::SharedMemory {
                        data: vec![0; size],
                        mappings: Vec::new(),
                        default_address: 0,
                    }));
                    self.deliver(
                        ctx,
                        Parameter {
                            sender: receiver,
                            command: COMMAND_RESPONSE,
                            data: Vec::new(),
                        },
                    );
                }
                IpcResponse::result(cmd::SEND_PARAMETER, ResultCode::SUCCESS)
            }
            // SendCaptureBufferInfo(size) + buffer: where the captured screens are, for
            // an applet that would show them behind itself.
            cmd::SEND_CAPTURE_BUFFER_INFO if request.normal.len() == 1 => {
                IpcResponse::result(cmd::SEND_CAPTURE_BUFFER_INFO, ResultCode::SUCCESS)
            }
            cmd::PREPARE_TO_START_LIBRARY_APPLET if request.normal.len() == 1 => {
                IpcResponse::result(cmd::PREPARE_TO_START_LIBRARY_APPLET, ResultCode::SUCCESS)
            }
            // StartLibraryApplet(applet id, size) + handle and the applet's parameters. No
            // applet runs here: it is over at once, and the title is woken with what the
            // applet gives back (see `closed_applet`).
            cmd::START_LIBRARY_APPLET
                if request.normal.len() == 2
                    && request.normal[0] == KEYBOARD
                    && request.translate.len() >= 4
                    && self.start_typing(
                        ctx,
                        request.translate[3],
                        request.normal[1],
                        request.translate[1],
                    )? =>
            {
                ctx.log(
                    Self::NAME,
                    "StartLibraryApplet: the software keyboard".to_string(),
                );
                IpcResponse::result(cmd::START_LIBRARY_APPLET, ResultCode::SUCCESS)
            }
            cmd::START_LIBRARY_APPLET if request.normal.len() == 2 => {
                let applet = request.normal[0];
                ctx.log(
                    Self::NAME,
                    format!("StartLibraryApplet {applet:#x}: closed at once"),
                );
                self.deliver(
                    ctx,
                    Parameter {
                        sender: applet,
                        command: COMMAND_WAKEUP_BY_EXIT,
                        data: closed_applet(applet),
                    },
                );
                IpcResponse::result(cmd::START_LIBRARY_APPLET, ResultCode::SUCCESS)
            }
            // IsRegistered(applet id) -> bool: as above.
            cmd::IS_REGISTERED if request.normal.len() == 1 => {
                IpcResponse::new(cmd::IS_REGISTERED, &[ok, 1], &[])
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
    fn the_software_keyboard_waits_for_its_answer_and_hands_the_text_over() {
        let (mut apt, mut bed) = (Apt::new(), TestBed::new());
        let keyboard = SharedKeyboard::default();
        apt.set_keyboard(keyboard.clone());
        // The title's parameters: two buttons, a text of at most 4 that may not be empty,
        // the hint "Hi"; and the memory for the text, mapped.
        let (state, text) = (0x0800_0000, 0x0900_0000);
        bed.mem
            .map_zeroed(state, 0x1000, kitsune_memory::Perm::RW)
            .unwrap();
        bed.mem
            .map_zeroed(text, 0x1000, kitsune_memory::Perm::RW)
            .unwrap();
        bed.mem.write_bytes(state + 4, &[1]).unwrap();
        bed.mem.write_bytes(state + 8, &[1]).unwrap();
        bed.mem.write_bytes(state + 0x20, &[4, 0]).unwrap();
        bed.mem
            .write_bytes(state + 0x90, &[b'H', 0, b'i', 0])
            .unwrap();
        let shared = bed.handles.insert(Object::SharedMemory {
            data: Vec::new(),
            mappings: vec![text],
            default_address: 0,
        });
        let start = [
            0x001E_0084,
            0x401,
            0x400,
            0,
            shared,
            (0x400 << 14) | 2,
            state,
        ];
        assert_eq!(bed.call_words(&mut apt, &start).words()[1], 0);
        let asked = keyboard.lock().unwrap().request.clone().unwrap();
        assert_eq!((asked.hint.as_str(), asked.most), ("Hi", 4));
        assert!(asked.may_cancel && !asked.may_be_empty && apt.parameters.is_empty());
        // An empty answer is not taken: the keyboard stays up.
        keyboard.lock().unwrap().answer = Some(Some(" ".to_string()));
        bed.poll(&mut apt, 1);
        assert!(apt.parameters.is_empty() && keyboard.lock().unwrap().request.is_some());
        // A text is cut to the most asked for and handed over with the right button.
        keyboard.lock().unwrap().answer = Some(Some("Kitsune".to_string()));
        bed.poll(&mut apt, 2);
        assert!(keyboard.lock().unwrap().request.is_none());
        let back = apt.parameters.pop_front().unwrap();
        assert_eq!((back.sender, back.command), (0x401, COMMAND_WAKEUP_BY_EXIT));
        assert_eq!(back.data[swkbd::RESULT], 2);
        assert_eq!(back.data[swkbd::TEXT_LENGTH], 4);
        assert_eq!(
            bed.mem.read_bytes(text, 10).unwrap(),
            [b'K', 0, b'i', 0, b't', 0, b's', 0, 0, 0]
        );
    }

    #[test]
    fn without_anybody_to_show_it_the_keyboard_types_a_name_itself() {
        let (mut apt, mut bed) = (Apt::new(), TestBed::new());
        let state = 0x0800_0000;
        bed.mem
            .map_zeroed(state, 0x1000, kitsune_memory::Perm::RW)
            .unwrap();
        bed.mem.write_bytes(state + 0x20, &[16, 0]).unwrap();
        let shared = bed.handles.insert(Object::SharedMemory {
            data: vec![0; 64],
            mappings: Vec::new(),
            default_address: 0,
        });
        let start = [
            0x001E_0084,
            0x401,
            0x400,
            0,
            shared,
            (0x400 << 14) | 2,
            state,
        ];
        assert_eq!(bed.call_words(&mut apt, &start).words()[1], 0);
        let back = apt.parameters.pop_front().unwrap();
        assert_eq!(
            (back.data[swkbd::RESULT], back.data[swkbd::TEXT_LENGTH]),
            (0, 5)
        );
        match bed.handles.get(shared) {
            Some(Object::SharedMemory { data, .. }) => assert_eq!(&data[..4], [b'K', 0, b'i', 0]),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_applet_started_is_over_at_once_and_the_mii_picker_gives_a_mii() {
        let (mut apt, mut bed) = (Apt::new(), TestBed::new());
        assert_eq!(bed.call(&mut apt, 0x0016_0040, &[0x402]).words()[1], 0);
        assert_eq!(
            bed.call(&mut apt, 0x0009_0040, &[0x402]).words(),
            &[0x0009_0080, 0, 1]
        );
        assert_eq!(bed.call(&mut apt, 0x0018_0040, &[0x402]).words()[1], 0);
        assert_eq!(bed.call(&mut apt, 0x001E_0084, &[0x402, 0]).words()[1], 0);
        let woken = apt.parameters.pop_front().expect("the title is woken");
        assert_eq!(
            (woken.sender, woken.command),
            (0x402, COMMAND_WAKEUP_BY_EXIT)
        );
        // A Mii was picked, and its checksum is that of its data and the padding after it.
        assert_eq!(woken.data.len(), 0x84);
        assert_eq!(woken.data[..4], [0; 4]);
        assert_eq!(
            woken.data[0x6A..0x6C],
            crate::mii::checksum(&woken.data[0x0C..0x6A]).to_be_bytes()
        );
        assert!(closed_applet(0x401).is_empty());
    }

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
