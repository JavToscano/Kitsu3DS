//! What the Android app calls into: [`port`] turns a game dump into a port kept in the app's
//! library, and [`session`] runs one. Both are plain Rust that also builds and is tested on a
//! desktop; `jni` (Android only) exposes them to Kotlin.
//!
//! A port, today, is the game's data prepared for this runtime: the dump checked and trimmed,
//! its title and icon, and a manifest. The game's code still runs on the interpreter; compiling
//! it ahead of time on the device (ADR-005) is not implemented.

pub mod icon;
#[cfg(target_os = "android")]
mod jni;
pub mod loader;
pub mod port;
pub mod session;
