//! High-level emulated Horizon services.
//!
//! IPC command layouts here come from public documentation recalled by the author and have **not**
//! been checked against hardware or another implementation. Each service handles the commands the
//! target software actually sends; anything else is reported through
//! [`ServiceContext::unsupported_command`](kitsune_kernel::ServiceContext::unsupported_command)
//! and answered with a failure, never a fabricated success.

/// Implements the snapshot methods of `HleService` by writing the listed fields in order.
macro_rules! service_state {
    ($($f:ident),* $(,)?) => {
        fn save_state(
            &mut self,
            w: &mut kitsune_memory::state::Writer,
            _mem: &mut kitsune_memory::AddressSpace,
        ) -> kitsune_errors::Result<()> {
            $(w.put(&self.$f);)*
            Ok(())
        }

        fn load_state(
            &mut self,
            r: &mut kitsune_memory::state::Reader<'_>,
        ) -> kitsune_errors::Result<()> {
            $(self.$f = r.get()?;)*
            Ok(())
        }
    };
}

pub mod apt;
pub mod audio;
pub mod cecd;
pub mod cfg;
pub mod cheats;
pub mod dsp;
pub mod errf;
pub mod fs;
pub mod gsp;
pub mod hid;
pub mod mic;
pub mod mii;
pub mod mods;
pub mod ndm;
pub mod ptm;
pub mod ro;
pub mod savedata;
pub mod stub;
pub mod y2r;

pub use apt::Apt;
pub use cfg::Cfg;
pub use dsp::Dsp;
pub use fs::{Fs, RomImage};
pub use gsp::Gsp;
pub use hid::Hid;
pub use ndm::Ndm;
pub use ptm::Ptm;
pub use ro::Ro;
pub use y2r::Y2r;

use kitsune_kernel::Kernel;

/// Registers the services implemented so far.
pub fn register_all(kernel: &mut Kernel, rom: Option<RomImage>, shared_font: Option<Vec<u8>>) {
    register_all_with_screens(kernel, rom, shared_font, None);
}

/// Like [`register_all`], and publishes the LCD contents into `screens` as the game updates them.
pub fn register_all_with_screens(
    kernel: &mut Kernel,
    rom: Option<RomImage>,
    shared_font: Option<Vec<u8>>,
    screens: Option<gsp::SharedFrames>,
) {
    register_all_with_io(kernel, rom, shared_font, screens, None);
}

/// Like [`register_all_with_screens`], and feeds `input` to the pad every frame.
pub fn register_all_with_io(
    kernel: &mut Kernel,
    rom: Option<RomImage>,
    shared_font: Option<Vec<u8>>,
    screens: Option<gsp::SharedFrames>,
    input: Option<hid::SharedInput>,
) {
    register_all_with_av(kernel, rom, shared_font, screens, input, None);
}

/// Like [`register_all_with_io`], and publishes the audio the DSP mixes into `audio`.
pub fn register_all_with_av(
    kernel: &mut Kernel,
    rom: Option<RomImage>,
    shared_font: Option<Vec<u8>>,
    screens: Option<gsp::SharedFrames>,
    input: Option<hid::SharedInput>,
    audio: Option<audio::SharedAudio>,
) {
    register_all_with_save(kernel, rom, shared_font, screens, input, audio, None);
}

/// Like [`register_all_with_av`], and keeps the title's save data in the host file `save_file`
/// (see [`Fs::with_save_file`]).
pub fn register_all_with_save(
    kernel: &mut Kernel,
    rom: Option<RomImage>,
    shared_font: Option<Vec<u8>>,
    screens: Option<gsp::SharedFrames>,
    input: Option<hid::SharedInput>,
    audio: Option<audio::SharedAudio>,
    save_file: Option<std::path::PathBuf>,
) {
    register_all_with_renderer(
        kernel,
        rom,
        shared_font,
        screens,
        input,
        audio,
        save_file,
        None,
        None,
    );
}

/// Like [`register_all_with_save`], and renders 3D with `renderer` (the host's graphics
/// hardware) instead of the software rasteriser when one is given; `keyboard` is where the
/// system's keyboard asks for its text (see [`apt::Keyboard`]), and without one it types a
/// name itself.
#[allow(clippy::too_many_arguments)]
pub fn register_all_with_renderer(
    kernel: &mut Kernel,
    rom: Option<RomImage>,
    shared_font: Option<Vec<u8>>,
    screens: Option<gsp::SharedFrames>,
    input: Option<hid::SharedInput>,
    audio: Option<audio::SharedAudio>,
    save_file: Option<std::path::PathBuf>,
    renderer: Option<Box<dyn kitsune_gpu::pica::hw::Backend>>,
    keyboard: Option<apt::SharedKeyboard>,
) {
    let mut apt = Apt::new();
    if let Some(keyboard) = keyboard {
        apt.set_keyboard(keyboard);
    }
    if let Some(font) = shared_font {
        apt.set_shared_font(font);
    }
    kernel.register_service(Box::new(apt));
    kernel.register_alias("APT:S", Apt::NAME);
    kernel.register_alias("APT:U", Apt::NAME);
    kernel.register_service(Box::new(Ndm::new()));
    kernel.register_service(Box::new(Cfg::new()));
    kernel.register_service(Box::new(Ptm));
    kernel.register_service(Box::new(match save_file {
        Some(path) => Fs::new(rom).with_save_file(path),
        None => Fs::new(rom),
    }));
    kernel.register_service(Box::new(match input {
        Some(i) => Hid::with_input(i),
        None => Hid::new(),
    }));
    let mut gsp = match screens {
        Some(sink) => Gsp::with_sink(sink),
        None => Gsp::new(),
    };
    if let Some(renderer) = renderer {
        gsp.set_backend(renderer);
    }
    kernel.register_service(Box::new(gsp));
    kernel.register_service(Box::new(match audio {
        Some(sink) => Dsp::with_audio(sink),
        None => Dsp::new(),
    }));
    kernel.register_service(Box::new(errf::ErrF));
    kernel.register_service(Box::new(Ro::new()));
    kernel.register_service(Box::new(Y2r::new()));
    kernel.register_service(Box::new(stub::Stub::new("frd:u")));
    kernel.register_service(Box::new(stub::Stub::new("boss:U")));
    kernel.register_service(Box::new(stub::Stub::new("nwm::UDS")));
    kernel.register_service(Box::new(cecd::Cecd::default()));
    kernel.register_service(Box::new(mic::Mic::default()));
    kernel.register_service(Box::new(stub::Stub::new("ssl:C")));
    kernel.register_service(Box::new(stub::Stub::new("am:app")));
    kernel.register_service(Box::new(stub::Stub::new("nim:aoc")));
}

/// Shared harness for service unit tests: a handle table, diagnostics, and an address space with
/// the calling thread's TLS mapped so static buffers can be registered.
#[cfg(test)]
pub(crate) mod testbed {
    use kitsune_kernel::{
        HandleTable, HleService, IpcRequest, IpcResponse, KernelEvent, ServiceContext,
    };
    use kitsune_memory::{AddressSpace, Memory, Perm};

    pub const TLS: u32 = 0x1FF8_2000;

    pub struct TestBed {
        pub handles: HandleTable,
        pub events: Vec<KernelEvent>,
        pub mem: AddressSpace,
        pub new_services: Vec<(String, Box<dyn HleService>)>,
        next_session: u32,
    }

    impl TestBed {
        pub fn new() -> Self {
            let mut mem = AddressSpace::new();
            mem.map_zeroed(TLS, 0x1000, Perm::RW).unwrap();
            Self {
                handles: HandleTable::new(),
                events: Vec::new(),
                mem,
                new_services: Vec::new(),
                next_session: 0,
            }
        }

        /// Registers a static receive buffer of `size` bytes at `address` in slot `index`.
        pub fn static_buffer(&mut self, index: u32, address: u32, size: u32) {
            if self.mem.query(address).2.is_none() {
                self.mem
                    .map_zeroed(address & !0xFFF, (size + 0xFFF) & !0xFFF, Perm::RW)
                    .unwrap();
            }
            let at = TLS + 0x180 + index * 8;
            self.mem
                .write_u32(at, (size << 14) | (index << 10) | 0x2)
                .unwrap();
            self.mem.write_u32(at + 4, address).unwrap();
        }

        pub fn call(
            &mut self,
            service: &mut dyn HleService,
            header: u32,
            normal: &[u32],
        ) -> IpcResponse {
            let mut words = vec![header];
            words.extend_from_slice(normal);
            self.call_words(service, &words)
        }

        /// Polls a service as the kernel would at virtual tick `now`.
        pub fn poll(&mut self, service: &mut dyn HleService, now: u64) {
            let mut ctx = ServiceContext {
                handles: &mut self.handles,
                events: &mut self.events,
                mem: &mut self.mem,
                tls: TLS,
                new_services: &mut self.new_services,
                next_session: &mut self.next_session,
            };
            service.poll(now, &mut ctx).unwrap();
        }

        /// Sends a complete command buffer (header first).
        pub fn call_words(&mut self, service: &mut dyn HleService, words: &[u32]) -> IpcResponse {
            let mut buf = [0u32; 64];
            buf[..words.len()].copy_from_slice(words);
            let request = IpcRequest::parse(&buf).unwrap();
            let mut ctx = ServiceContext {
                handles: &mut self.handles,
                events: &mut self.events,
                mem: &mut self.mem,
                tls: TLS,
                new_services: &mut self.new_services,
                next_session: &mut self.next_session,
            };
            service.dispatch(&request, &mut ctx).unwrap()
        }
    }
}
