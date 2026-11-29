//! PICA200 GPU emulation, written from public documentation (3dbrew "GPU/External Registers" and
//! "GSP Shared Memory").
//!
//! This stage covers what the GX command queue asks of the memory side of the GPU: memory fills,
//! DMA, texture copies, display transfers (tiling and pixel format conversion) and decoding the
//! LCD framebuffers into RGBA images. 3D rendering is not implemented yet.

pub mod format;
pub mod pica;
pub mod screen;
pub mod shader;
pub mod texture;
pub mod transfer;

pub use format::PixelFormat;
