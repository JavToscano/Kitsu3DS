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
use kitsune_memory::Memory;
use std::sync::{Arc, Mutex};

mod cmd {
    pub const GET_IPC_HANDLES: u16 = 0x000A;
    pub const ENABLE_ACCELEROMETER: u16 = 0x0011;
    pub const DISABLE_ACCELEROMETER: u16 = 0x0012;
    pub const ENABLE_GYROSCOPE_LOW: u16 = 0x0013;
    pub const DISABLE_GYROSCOPE_LOW: u16 = 0x0014;
    pub const GET_GYROSCOPE_LOW_RAW_TO_DPS_COEFFICIENT: u16 = 0x0015;
    pub const GET_GYROSCOPE_LOW_CALIBRATE_PARAM: u16 = 0x0016;
    pub const GET_SOUND_VOLUME: u16 = 0x0017;
}

/// Address the shared block is mapped at when the process asks for the default.
pub const SHARED_MEMORY_ADDRESS: u32 = 0x1000_0000;
/// Size of the shared memory block (system versions 4.4 to 9.0).
pub const SHARED_MEMORY_SIZE: usize = 0x2B0;
/// Virtual ticks between pad samples: the HID module updates the pad ring at 234 Hz.
pub const PAD_UPDATE_TICKS: u64 = 268_111_856 / 234;
/// Raw gyroscope units per degree per second (the sensitivity in the sensor's datasheet).
pub const GYROSCOPE_RAW_PER_DPS: f32 = 14.375;
/// Raw reading the calibration reports for its positive reference on each axis (and, negated,
/// for the negative one), with zero at rest. The reference rate is not documented: the value
/// is assumed (**unverified against a console**); the emulated gyroscope reads zero anyway.
pub const GYROSCOPE_CALIBRATION: i16 = 6700;
/// What the volume slider reports: the top of its 0..=0x3F range.
pub const SOUND_VOLUME: u32 = 0x3F;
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

/// Button bits of the pad state words (3dbrew "HID Shared Memory").
pub mod button {
    /// A.
    pub const A: u32 = 1 << 0;
    /// B.
    pub const B: u32 = 1 << 1;
    /// Select.
    pub const SELECT: u32 = 1 << 2;
    /// Start.
    pub const START: u32 = 1 << 3;
    /// D-pad right.
    pub const RIGHT: u32 = 1 << 4;
    /// D-pad left.
    pub const LEFT: u32 = 1 << 5;
    /// D-pad up.
    pub const UP: u32 = 1 << 6;
    /// D-pad down.
    pub const DOWN: u32 = 1 << 7;
    /// R.
    pub const R: u32 = 1 << 8;
    /// L.
    pub const L: u32 = 1 << 9;
    /// X.
    pub const X: u32 = 1 << 10;
    /// Y.
    pub const Y: u32 = 1 << 11;

    /// Parses a button name (`a`, `b`, `start`, `up`, ...), case-insensitively.
    pub fn from_name(name: &str) -> Option<u32> {
        Some(match name.to_ascii_lowercase().as_str() {
            "a" => A,
            "b" => B,
            "select" => SELECT,
            "start" => START,
            "right" => RIGHT,
            "left" => LEFT,
            "up" => UP,
            "down" => DOWN,
            "r" => R,
            "l" => L,
            "x" => X,
            "y" => Y,
            _ => return None,
        })
    }
}

/// The farthest the circle pad reads on either axis (3dbrew, "HID Shared Memory").
pub const CIRCLE_MOST: i16 = 0x9C;
/// From how far along an axis the circle pad also counts as a direction held (bits 28 to 31
/// of the pad state: right, left, up, down).
const CIRCLE_HELD: i16 = 41;

/// Raw accelerometer units per g. (The figure homebrew libraries give; **not compared with a
/// console here**.)
pub const ACCELEROMETER_RAW_PER_G: f32 = 512.0;
/// Times a second the accelerometer's and the gyroscope's rings get an entry. (About what
/// homebrew measures; the pad's ring gets 234.)
const SENSOR_HZ: [u32; 2] = [104, 101];
/// Times a second the service is polled.
const POLL_HZ: u32 = 234;

/// What the motion sensors read, in the console's raw units.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Motion {
    /// The accelerometer's three axes ([`ACCELEROMETER_RAW_PER_G`] units per g).
    pub accelerometer: [i16; 3],
    /// The gyroscope's roll, pitch and yaw rates ([`GYROSCOPE_RAW_PER_DPS`] units per degree
    /// per second).
    pub gyroscope: [i16; 3],
}

impl Motion {
    /// The console's readings for a device that reads `acceleration` (m/s², what holds it up
    /// included, as a phone reports it) and `turning` (radians per second), both along the
    /// screen's right, the screen's top and out of the screen towards whoever looks at it.
    ///
    /// **Which way each of the console's axes points is not documented where this project
    /// may look, and has not been compared with a console**: lying flat the console is taken
    /// to read minus one g on its second axis, the other two are taken as the screen's left
    /// and bottom, and roll, pitch and yaw as turning about the screen's top, right and
    /// front. A game that tilts the wrong way says which of these to turn round.
    pub fn from_device(acceleration: [f32; 3], turning: [f32; 3]) -> Self {
        let raw = |v: f32| v.round().clamp(-32768.0, 32767.0) as i16;
        let g = ACCELEROMETER_RAW_PER_G / 9.806_65;
        let dps = GYROSCOPE_RAW_PER_DPS * 180.0 / std::f32::consts::PI;
        let [ax, ay, az] = acceleration;
        let [gx, gy, gz] = turning;
        Self {
            accelerometer: [raw(-ax * g), raw(-az * g), raw(ay * g)],
            gyroscope: [raw(gy * dps), raw(gx * dps), raw(gz * dps)],
        }
    }
}

/// Scripted button presses: `(first frame, number of frames, button mask)`, in 60 Hz frames.
#[derive(Debug, Default, Clone)]
pub struct InputScript {
    /// The presses.
    pub presses: Vec<(u64, u64, u32)>,
    /// Touch-screen taps.
    pub touches: Vec<TouchPress>,
    /// Pushes of the circle pad: `(first frame, number of frames, x, y)`, each axis from
    /// -[`CIRCLE_MOST`] to [`CIRCLE_MOST`] with up and right positive.
    pub sticks: Vec<(u64, u64, i16, i16)>,
    /// What the motion sensors read now (nothing, without any).
    pub motion: Motion,
}

impl InputScript {
    /// The touch held during `frame`, if any.
    pub fn touch(&self, frame: u64) -> Option<(u16, u16)> {
        self.touches
            .iter()
            .find(|(start, len, _, _)| frame >= *start && frame < start + len)
            .map(|&(_, _, x, y)| (x, y))
    }

    /// Where the circle pad is pushed during `frame` (the centre when it is not).
    pub fn stick(&self, frame: u64) -> (i16, i16) {
        self.sticks
            .iter()
            .find(|(start, len, _, _)| frame >= *start && frame < start + len)
            .map_or((0, 0), |&(_, _, x, y)| {
                (
                    x.clamp(-CIRCLE_MOST, CIRCLE_MOST),
                    y.clamp(-CIRCLE_MOST, CIRCLE_MOST),
                )
            })
    }

    /// Buttons held during `frame`.
    pub fn held(&self, frame: u64) -> u32 {
        self.presses
            .iter()
            .filter(|(start, len, _)| frame >= *start && frame < start + len)
            .fold(0, |m, (_, _, b)| m | b)
    }
}

/// A scripted touch: `(first frame, number of frames, x, y)` in bottom-screen pixels.
pub type TouchPress = (u64, u64, u16, u16);

/// Shared handle to an [`InputScript`].
pub type SharedInput = Arc<Mutex<InputScript>>;

/// The input service.
#[derive(Debug, Default)]
pub struct Hid {
    input: Option<SharedInput>,
    next_update: u64,
    last_pad: u32,
    index: u32,
    touch_index: u32,
    started: bool,
    handles: Option<IpcHandles>,
    /// For the accelerometer and the gyroscope: how far along each is towards its next entry
    /// (in [`SENSOR_HZ`] per poll, out of [`POLL_HZ`]) and its ring's last entry, if any. Not
    /// part of a snapshot: after one is loaded the rings start again at their first entry.
    sensor_due: [u32; 2],
    sensor_index: [Option<u32>; 2],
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

    /// Creates the service, taking button states from `input` once per frame.
    pub fn with_input(input: SharedInput) -> Self {
        Self {
            input: Some(input),
            ..Self::default()
        }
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

    service_state!(
        next_update,
        last_pad,
        index,
        touch_index,
        started,
        handles,
        accelerometer,
        gyroscope,
    );

    fn next_poll(&self) -> Option<u64> {
        self.handles.map(|_| self.next_update)
    }

    /// Once per frame: appends a pad entry to the ring in shared memory and signals the pad
    /// events. The pad section (buttons and circle pad) and the touch section are maintained,
    /// and those of the motion sensors that are enabled.
    fn poll(&mut self, now: u64, ctx: &mut ServiceContext<'_>) -> Result<()> {
        self.next_update = kitsune_kernel::next_period(self.next_update, now, PAD_UPDATE_TICKS);
        let Some(h) = self.handles else {
            return Ok(());
        };
        let Some(base) = ctx.shared_mapping(h.shared_memory) else {
            return Ok(());
        };
        let frame = now / crate::gsp::TICKS_PER_FRAME;
        let pad = self
            .input
            .as_ref()
            .and_then(|i| i.lock().ok().map(|s| s.held(frame)))
            .unwrap_or(0);
        let (stick_x, stick_y) = self
            .input
            .as_ref()
            .and_then(|i| i.lock().ok().map(|s| s.stick(frame)))
            .unwrap_or((0, 0));
        // The circle pad also reads as four buttons, in the ring's entries only.
        let buttons = pad;
        let pad = pad
            | u32::from(stick_x >= CIRCLE_HELD) << 28
            | u32::from(stick_x <= -CIRCLE_HELD) << 29
            | u32::from(stick_y >= CIRCLE_HELD) << 30
            | u32::from(stick_y <= -CIRCLE_HELD) << 31;
        let (pressed, released) = (pad & !self.last_pad, self.last_pad & !pad);
        self.index = if self.started {
            (self.index + 1) % 8
        } else {
            0
        };
        self.started = true;
        // The header's two times are those of the last two times the ring went back to its
        // first entry: a reader that knows when it last read tells from them, and from the
        // index, how many entries are new.
        if self.index == 0 {
            let (lo, hi) = (ctx.mem.read_u32(base)?, ctx.mem.read_u32(base + 4)?);
            ctx.mem.kernel_write(base + 8, &lo.to_le_bytes())?;
            ctx.mem.kernel_write(base + 12, &hi.to_le_bytes())?;
            ctx.mem.kernel_write(base, &(now as u32).to_le_bytes())?;
            ctx.mem
                .kernel_write(base + 4, &((now >> 32) as u32).to_le_bytes())?;
        }
        ctx.mem
            .kernel_write(base + 0x10, &self.index.to_le_bytes())?;
        ctx.mem.kernel_write(base + 0x1C, &buttons.to_le_bytes())?;
        let entry = base + 0x28 + self.index * 0x10;
        // The entry ends with the circle pad: x, then y, 16 bits each.
        let circle = u32::from(stick_x as u16) | u32::from(stick_y as u16) << 16;
        for (i, v) in [pad, pressed, released, circle].iter().enumerate() {
            ctx.mem
                .kernel_write(entry + i as u32 * 4, &v.to_le_bytes())?;
        }
        self.last_pad = pad;
        // Touch section (0xA8): header like the pad's, then the raw entry and eight entries.
        let touch = self
            .input
            .as_ref()
            .and_then(|i| i.lock().ok().and_then(|s| s.touch(frame)));
        let t = base + 0xA8;
        self.touch_index = (self.touch_index + 1) % 8;
        ctx.mem
            .kernel_write(t + 0x10, &self.touch_index.to_le_bytes())?;
        let (x, y, valid) = touch.map_or((0, 0, 0u32), |(x, y)| (x, y, 1));
        let mut entry = [0u8; 8];
        entry[0..2].copy_from_slice(&x.to_le_bytes());
        entry[2..4].copy_from_slice(&y.to_le_bytes());
        entry[4..8].copy_from_slice(&valid.to_le_bytes());
        ctx.mem
            .kernel_write(t + 0x20 + self.touch_index * 8, &entry)?;
        if std::env::var_os("KITSUNE_HID_TRACE").is_some() {
            if let Some((x, y)) = touch {
                eprintln!(
                    "hid touch {x},{y} idx {} entry {:#x}",
                    self.touch_index,
                    t + 0x20 + self.touch_index * 8
                );
            }
            if pressed != 0 {
                eprintln!("hid pad {pad:#x} pressed {pressed:#x}");
            }
        }
        ctx.signal_event(h.events[0]);
        ctx.signal_event(h.events[1]);
        let motion = self
            .input
            .as_ref()
            .and_then(|i| i.lock().ok().map(|s| s.motion))
            .unwrap_or_default();
        let [roll, pitch, yaw] = motion.gyroscope;
        // (section, entries in its ring, the raw entry, a ring entry, its event)
        let sensors = [
            (
                layout::ACCELEROMETER,
                8,
                motion.accelerometer,
                motion.accelerometer,
                h.events[2],
            ),
            // The gyroscope's ring entries hold yaw before pitch; its raw entry does not.
            (
                layout::GYROSCOPE,
                32,
                motion.gyroscope,
                [roll, yaw, pitch],
                h.events[3],
            ),
        ];
        for (k, (section, entries, raw, entry, event)) in sensors.into_iter().enumerate() {
            if ![self.accelerometer, self.gyroscope][k] {
                (self.sensor_due[k], self.sensor_index[k]) = (0, None);
                continue;
            }
            self.sensor_due[k] += SENSOR_HZ[k];
            if self.sensor_due[k] < POLL_HZ {
                continue;
            }
            self.sensor_due[k] -= POLL_HZ;
            let index = self.sensor_index[k].map_or(0, |i| (i + 1) % entries);
            self.sensor_index[k] = Some(index);
            let at = base + section as u32;
            if index == 0 {
                let (lo, hi) = (ctx.mem.read_u32(at)?, ctx.mem.read_u32(at + 4)?);
                ctx.mem.kernel_write(at + 8, &lo.to_le_bytes())?;
                ctx.mem.kernel_write(at + 12, &hi.to_le_bytes())?;
                ctx.mem.kernel_write(at, &now.to_le_bytes())?;
            }
            ctx.mem.kernel_write(at + 0x10, &index.to_le_bytes())?;
            let bytes =
                |v: [i16; 3]| -> Vec<u8> { v.iter().flat_map(|c| c.to_le_bytes()).collect() };
            ctx.mem.kernel_write(at + 0x18, &bytes(raw))?;
            ctx.mem.kernel_write(at + 0x20 + index * 6, &bytes(entry))?;
            ctx.signal_event(event);
        }
        Ok(())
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
            // GetGyroscopeLowRawToDpsCoefficient() -> float: raw units per degree per second.
            cmd::GET_GYROSCOPE_LOW_RAW_TO_DPS_COEFFICIENT if request.normal.is_empty() => {
                IpcResponse::new(
                    request.command_id,
                    &[ResultCode::SUCCESS.0, GYROSCOPE_RAW_PER_DPS.to_bits()],
                    &[],
                )
            }
            // GetGyroscopeLowCalibrateParam() -> nine s16 (zero, plus and minus of each axis),
            // packed in five words.
            cmd::GET_GYROSCOPE_LOW_CALIBRATE_PARAM if request.normal.is_empty() => {
                let mut bytes = [0u8; 20];
                for axis in 0..3 {
                    let values = [0, GYROSCOPE_CALIBRATION, -GYROSCOPE_CALIBRATION];
                    for (k, v) in values.iter().enumerate() {
                        let at = (axis * 3 + k) * 2;
                        bytes[at..at + 2].copy_from_slice(&v.to_le_bytes());
                    }
                }
                let mut words = [ResultCode::SUCCESS.0, 0, 0, 0, 0, 0];
                for (i, word) in words[1..].iter_mut().enumerate() {
                    let at = i * 4;
                    *word = u32::from_le_bytes([
                        bytes[at],
                        bytes[at + 1],
                        bytes[at + 2],
                        bytes[at + 3],
                    ]);
                }
                IpcResponse::new(request.command_id, &words, &[])
            }
            // GetSoundVolume() -> u8: the volume slider, 0 to 0x3F.
            cmd::GET_SOUND_VOLUME if request.normal.is_empty() => IpcResponse::new(
                request.command_id,
                &[ResultCode::SUCCESS.0, SOUND_VOLUME],
                &[],
            ),
            _ => ctx.unsupported_command(Self::NAME, request),
        })
    }
}

kitsune_memory::impl_state!(IpcHandles {
    shared_memory,
    events
});

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testbed::TestBed;
    use kitsune_kernel::KernelEvent;

    #[test]
    fn gyroscope_constants_and_volume_are_reported() {
        let (mut hid, mut bed) = (Hid::new(), TestBed::new());
        assert_eq!(
            bed.call(&mut hid, 0x0015_0000, &[]).words(),
            &[0x0015_0080, 0, 14.375f32.to_bits()]
        );
        // zero, plus, minus of X in the first three halves; the last half of word five is padding.
        assert_eq!(
            bed.call(&mut hid, 0x0016_0000, &[]).words(),
            &[
                0x0016_0180,
                0,
                0x1A2C_0000,
                0x0000_E5D4,
                0xE5D4_1A2C,
                0x1A2C_0000,
                0x0000_E5D4
            ]
        );
        assert_eq!(
            bed.call(&mut hid, 0x0017_0000, &[]).words(),
            &[0x0017_0080, 0, 0x3F]
        );
    }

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
    fn an_enabled_sensor_fills_its_ring_and_a_disabled_one_does_not() {
        let input: SharedInput = Arc::default();
        input.lock().unwrap().motion = Motion::from_device([0.0, 0.0, 9.806_65], [0.0, 0.0, 1.0]);
        let (mut hid, mut bed) = (Hid::with_input(input), TestBed::new());
        let shared = bed.call_words(&mut hid, &[0x000A_0000]).words()[3];
        let base = 0x1000_0000;
        bed.mem
            .map_zeroed(base, 0x1000, kitsune_memory::Perm::RW)
            .unwrap();
        if let Some(Object::SharedMemory { mappings, .. }) = bed.handles.get_mut(shared) {
            mappings.push(base);
        }
        bed.call_words(&mut hid, &[0x0013_0000]);
        for tick in 0..POLL_HZ as u64 {
            bed.poll(&mut hid, tick * PAD_UPDATE_TICKS);
        }
        // Lying flat and turning one radian a second about the screen's front: no entry for
        // the accelerometer, which is off, and 101 for the gyroscope, the last one the
        // 101st of a ring of 32 (yaw is the second number of a ring entry).
        let accelerometer = base + layout::ACCELEROMETER as u32;
        assert_eq!(
            bed.mem.read_bytes(accelerometer, 0x50).unwrap(),
            vec![0; 0x50]
        );
        let gyroscope = base + layout::GYROSCOPE as u32;
        let index = bed.mem.read_u32(gyroscope + 0x10).unwrap();
        assert_eq!(index, 100 % 32);
        let yaw = (GYROSCOPE_RAW_PER_DPS * 180.0 / std::f32::consts::PI).round() as u16;
        assert_eq!(
            bed.mem.read_u16(gyroscope + 0x20 + index * 6 + 2).unwrap(),
            yaw
        );
        assert_eq!(bed.mem.read_u16(gyroscope + 0x18 + 4).unwrap(), yaw);
        // The accelerometer, once on, reads minus one g on its second axis.
        bed.call_words(&mut hid, &[0x0011_0000]);
        for tick in POLL_HZ as u64..POLL_HZ as u64 + 3 {
            bed.poll(&mut hid, tick * PAD_UPDATE_TICKS);
        }
        assert_eq!(
            bed.mem.read_u16(accelerometer + 0x20 + 2).unwrap() as i16,
            -512
        );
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
        // GetGyroscopeHighRawToDpsCoefficient is documented but not implemented here yet.
        let r = bed.call_words(&mut hid, &[0x0018_0000]);
        assert_eq!(r.words()[1], ResultCode::INVALID_COMMAND_HEADER.0);
        assert!(matches!(
            bed.events[0],
            KernelEvent::UnsupportedCommand {
                header: 0x0018_0000,
                ..
            }
        ));
    }
}
