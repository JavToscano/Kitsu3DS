//! PICA200 GPU emulation, written from public documentation (3dbrew "GPU/External Registers" and
//! "GSP Shared Memory").
//!
//! This stage covers what the GX command queue asks of the memory side of the GPU: memory fills,
//! DMA, texture copies, display transfers (tiling and pixel format conversion) and decoding the
//! LCD framebuffers into RGBA images. [`pica`] runs the 3D command lists, with a software
//! rasteriser or, through [`pica::hw`], a renderer on the host's graphics hardware.

/// The value of a debugging environment variable, read once per call site: these are consulted on
/// hot paths (every register write, draw or transfer), where a real lookup each time is measurable.
#[macro_export]
macro_rules! debug_env {
    ($name:literal) => {{
        static VALUE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        VALUE.get_or_init(|| std::env::var($name).ok()).as_deref()
    }};
}

pub mod format;
mod lanes;
pub mod lighting;
pub mod pica;
pub mod screen;
pub mod shader;
pub mod texture;
pub mod transfer;

pub use format::PixelFormat;
