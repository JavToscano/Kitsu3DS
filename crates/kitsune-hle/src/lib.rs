//! High-level emulated Horizon services.
//!
//! IPC command layouts here come from public documentation recalled by the author and have **not**
//! been checked against hardware or another implementation. Each service handles the commands the
//! target software actually sends; anything else is reported through
//! [`ServiceContext::unsupported_command`](kitsune_kernel::ServiceContext::unsupported_command)
//! and answered with a failure, never a fabricated success.

pub mod apt;
pub mod ndm;

pub use apt::Apt;
pub use ndm::Ndm;

use kitsune_kernel::Kernel;

/// Registers the services implemented so far.
pub fn register_all(kernel: &mut Kernel) {
    kernel.register_service(Box::new(Apt::new()));
    kernel.register_alias("APT:S", Apt::NAME);
    kernel.register_alias("APT:U", Apt::NAME);
    kernel.register_service(Box::new(Ndm::new()));
}
