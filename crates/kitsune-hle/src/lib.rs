//! High-level emulated Horizon services.
//!
//! IPC command layouts here come from public documentation recalled by the author and have **not**
//! been checked against hardware or another implementation. Each service handles the commands the
//! target software actually sends; anything else is reported through
//! [`ServiceContext::unsupported_command`](kitsune_kernel::ServiceContext::unsupported_command)
//! and answered with a failure, never a fabricated success.

pub mod apt;
pub mod cfg;
pub mod ndm;
pub mod ptm;

pub use apt::Apt;
pub use cfg::Cfg;
pub use ndm::Ndm;
pub use ptm::Ptm;

use kitsune_kernel::Kernel;

/// Registers the services implemented so far.
pub fn register_all(kernel: &mut Kernel) {
    kernel.register_service(Box::new(Apt::new()));
    kernel.register_alias("APT:S", Apt::NAME);
    kernel.register_alias("APT:U", Apt::NAME);
    kernel.register_service(Box::new(Ndm::new()));
    kernel.register_service(Box::new(Cfg));
    kernel.register_service(Box::new(Ptm));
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
    }

    impl TestBed {
        pub fn new() -> Self {
            let mut mem = AddressSpace::new();
            mem.map_zeroed(TLS, 0x1000, Perm::RW).unwrap();
            Self {
                handles: HandleTable::new(),
                events: Vec::new(),
                mem,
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
            let mut words = [0u32; 64];
            words[0] = header;
            words[1..1 + normal.len()].copy_from_slice(normal);
            let request = IpcRequest::parse(&words).unwrap();
            let mut ctx = ServiceContext {
                handles: &mut self.handles,
                events: &mut self.events,
                mem: &mut self.mem,
                tls: TLS,
            };
            service.dispatch(&request, &mut ctx).unwrap()
        }
    }
}
