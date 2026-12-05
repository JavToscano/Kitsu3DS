//! Snapshots (save states) of the kernel, its services and the process memory.
//!
//! A snapshot can only be loaded into a kernel set up the same way as the one that wrote it (same
//! title, same registered services): static services read their state back in place, and sessions
//! created at run time (open files, for example) are recreated by the service that owns them.

use crate::handles::{Object, ResetType};
use crate::sched::{Thread, ThreadState, Wait};
use crate::{HleService, Kernel};
use kitsune_errors::Result;
use kitsune_memory::AddressSpace;
use kitsune_memory::state::{Reader, State, Writer, invalid};

const MAGIC: &[u8; 8] = b"KITSUSS\0";
/// Bump whenever the layout of anything written to a snapshot changes.
const VERSION: u32 = 1;

impl State for ResetType {
    fn save(&self, w: &mut Writer) {
        w.put(&match self {
            ResetType::OneShot => 0u8,
            ResetType::Sticky => 1,
            ResetType::Pulse => 2,
        });
    }
    fn load(r: &mut Reader<'_>) -> Result<Self> {
        Ok(match r.get::<u8>()? {
            0 => ResetType::OneShot,
            1 => ResetType::Sticky,
            2 => ResetType::Pulse,
            _ => return Err(invalid("event reset type")),
        })
    }
}

impl State for Object {
    fn save(&self, w: &mut Writer) {
        match self {
            Object::AddressArbiter => w.put(&0u8),
            Object::Event { signaled, reset } => {
                w.put(&1u8);
                w.put(signaled);
                w.put(reset);
            }
            Object::Mutex { owner, count } => {
                w.put(&2u8);
                w.put(owner);
                w.put(count);
            }
            Object::Semaphore { count, max } => {
                w.put(&3u8);
                w.put(count);
                w.put(max);
            }
            Object::Thread { id } => {
                w.put(&4u8);
                w.put(id);
            }
            Object::Process => w.put(&5u8),
            Object::SharedMemory {
                data,
                mappings,
                default_address,
            } => {
                w.put(&6u8);
                w.blob(data);
                w.put(mappings);
                w.put(default_address);
            }
            Object::ResourceLimit => w.put(&7u8),
            Object::Session { service } => {
                w.put(&8u8);
                w.put(service);
            }
        }
    }
    fn load(r: &mut Reader<'_>) -> Result<Self> {
        Ok(match r.get::<u8>()? {
            0 => Object::AddressArbiter,
            1 => Object::Event {
                signaled: r.get()?,
                reset: r.get()?,
            },
            2 => Object::Mutex {
                owner: r.get()?,
                count: r.get()?,
            },
            3 => Object::Semaphore {
                count: r.get()?,
                max: r.get()?,
            },
            4 => Object::Thread { id: r.get()? },
            5 => Object::Process,
            6 => Object::SharedMemory {
                data: r.blob()?.to_vec(),
                mappings: r.get()?,
                default_address: r.get()?,
            },
            7 => Object::ResourceLimit,
            8 => Object::Session { service: r.get()? },
            _ => return Err(invalid("kernel object")),
        })
    }
}

impl State for Wait {
    fn save(&self, w: &mut Writer) {
        match self {
            Wait::Sync {
                objects,
                all,
                with_index,
                deadline,
            } => {
                w.put(&0u8);
                w.put(objects);
                w.put(all);
                w.put(with_index);
                w.put(deadline);
            }
            Wait::Sleep { deadline } => {
                w.put(&1u8);
                w.put(deadline);
            }
            Wait::Arbiter { addr, deadline } => {
                w.put(&2u8);
                w.put(addr);
                w.put(deadline);
            }
        }
    }
    fn load(r: &mut Reader<'_>) -> Result<Self> {
        Ok(match r.get::<u8>()? {
            0 => Wait::Sync {
                objects: r.get()?,
                all: r.get()?,
                with_index: r.get()?,
                deadline: r.get()?,
            },
            1 => Wait::Sleep { deadline: r.get()? },
            2 => Wait::Arbiter {
                addr: r.get()?,
                deadline: r.get()?,
            },
            _ => return Err(invalid("thread wait")),
        })
    }
}

impl State for ThreadState {
    fn save(&self, w: &mut Writer) {
        match self {
            ThreadState::Ready => w.put(&0u8),
            ThreadState::Waiting(wait) => {
                w.put(&1u8);
                w.put(wait);
            }
            ThreadState::Exited => w.put(&2u8),
        }
    }
    fn load(r: &mut Reader<'_>) -> Result<Self> {
        Ok(match r.get::<u8>()? {
            0 => ThreadState::Ready,
            1 => ThreadState::Waiting(r.get()?),
            2 => ThreadState::Exited,
            _ => return Err(invalid("thread state")),
        })
    }
}

kitsune_memory::impl_state!(Thread {
    id,
    priority,
    cpu,
    state,
    tls,
    last_ran
});

impl Kernel {
    /// Writes a snapshot of the kernel, every service and the process memory.
    ///
    /// Takes the kernel and memory mutably because services may first settle pending work (the
    /// GPU writes its cached render targets back to memory). Diagnostics and debugging settings
    /// (events, traces, watches) are not part of a snapshot.
    pub fn save_state(&mut self, mem: &mut AddressSpace) -> Result<Vec<u8>> {
        let mut w = Writer::new();
        w.bytes(MAGIC);
        w.put(&VERSION);
        w.put(&self.handles);
        w.put(&self.threads);
        w.put(&self.committed);
        w.put(&self.linear_next);
        w.put(&self.ticks);
        w.put(&self.current);
        w.put(&self.next_thread_id);
        w.put(&self.stamp);
        w.put(&self.tls_slots);
        w.put(&self.next_session);

        // Services, in name order. Sessions created at run time name the service that owns them.
        let mut names: Vec<String> = self.services.keys().cloned().collect();
        names.sort();
        let mut fixed = Vec::new();
        let mut sessions = Vec::new();
        for name in names {
            let Some(service) = self.services.get_mut(&name) else {
                continue;
            };
            let mut blob = Writer::new();
            service.save_state(&mut blob, mem)?;
            match service.session_owner() {
                Some((owner, kind)) => {
                    sessions.push((name, owner.to_string(), kind.to_string(), blob.into_bytes()));
                }
                None => fixed.push((name, blob.into_bytes())),
            }
        }
        w.put(&fixed.len());
        for (name, blob) in &fixed {
            w.put(name);
            w.blob(blob);
        }
        w.put(&sessions.len());
        for (name, owner, kind, blob) in &sessions {
            w.put(name);
            w.put(owner);
            w.put(kind);
            w.blob(blob);
        }
        mem.save_state(&mut w);
        Ok(w.into_bytes())
    }

    /// Restores a snapshot written by [`Kernel::save_state`] into this kernel and `mem`.
    ///
    /// The kernel must already have the same services registered as when the snapshot was taken.
    /// On error the kernel and memory are left in an unspecified state and must not be run.
    pub fn load_state(&mut self, mem: &mut AddressSpace, data: &[u8]) -> Result<()> {
        let mut r = Reader::new(data);
        if r.bytes(MAGIC.len())? != MAGIC {
            return Err(invalid("not a Kitsu3DS snapshot"));
        }
        let version: u32 = r.get()?;
        if version != VERSION {
            return Err(invalid("written by an incompatible version")
                .with_context("found", version.to_string())
                .with_context("expected", VERSION.to_string()));
        }
        self.handles = r.get()?;
        self.threads = r.get()?;
        self.committed = r.get()?;
        self.linear_next = r.get()?;
        self.ticks = r.get()?;
        self.current = r.get()?;
        self.next_thread_id = r.get()?;
        self.stamp = r.get()?;
        self.tls_slots = r.get()?;
        self.next_session = r.get()?;
        self.decode_cache = None;
        if let Some(jit) = &mut self.jit {
            jit.clear();
        }

        // Sessions from the previous run of this kernel are replaced by the snapshot's.
        self.services.retain(|_, s| s.session_owner().is_none());
        let fixed: usize = r.get()?;
        for _ in 0..fixed {
            let name: String = r.get()?;
            let blob = r.blob()?;
            let service = self.services.get_mut(&name).ok_or_else(|| {
                invalid("service is not registered").with_context("service", name.clone())
            })?;
            let mut sr = Reader::new(blob);
            service.load_state(&mut sr)?;
            if !sr.is_empty() {
                return Err(invalid("service left state unread").with_context("service", name));
            }
        }
        let sessions: usize = r.get()?;
        for _ in 0..sessions {
            let (name, owner, kind): (String, String, String) = r.get()?;
            let blob = r.blob()?;
            let parent = self.services.get_mut(&owner).ok_or_else(|| {
                invalid("session owner is not registered").with_context("service", owner.clone())
            })?;
            let mut sr = Reader::new(blob);
            let session: Box<dyn HleService> =
                parent.restore_session(&kind, &mut sr)?.ok_or_else(|| {
                    invalid("service cannot restore session")
                        .with_context("service", owner.clone())
                        .with_context("kind", kind.clone())
                })?;
            if !sr.is_empty() {
                return Err(invalid("session left state unread").with_context("kind", kind));
            }
            self.services.insert(name, session);
        }
        mem.load_state(&mut r)?;
        if !r.is_empty() {
            return Err(invalid("trailing data"));
        }
        // The clock in the shared page is part of the snapshot's memory and is left as it was:
        // moving it under running software (by a century, for snapshots from before the clock
        // existed) leaves the game unresponsive.
        Ok(())
    }
}
