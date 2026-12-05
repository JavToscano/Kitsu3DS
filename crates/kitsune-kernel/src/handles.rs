//! Kernel objects and the handle table.
//!
//! Handles refer to objects by id so duplicated handles share state (a duplicated event handle
//! signals the same event). An object lives until its last handle is closed.

use std::collections::HashMap;

/// Pseudo-handle meaning "the current thread".
pub const CURRENT_THREAD: u32 = 0xFFFF_8000;
/// Pseudo-handle meaning "the current process".
pub const CURRENT_PROCESS: u32 = 0xFFFF_8001;

/// Identifies a kernel object independently of the handles that refer to it.
pub type ObjId = u32;

/// Event reset behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetType {
    /// Cleared when a waiter is released.
    OneShot,
    /// Stays signalled until cleared.
    Sticky,
    /// Signals, releases every current waiter and clears.
    Pulse,
}

/// A kernel object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Object {
    /// Address arbiter (used for futex-like waits).
    AddressArbiter,
    /// Event.
    Event {
        /// Whether it is currently signalled.
        signaled: bool,
        /// Reset behaviour.
        reset: ResetType,
    },
    /// Mutex, recursive, owned by a thread.
    Mutex {
        /// Owning thread id, if held.
        owner: Option<u32>,
        /// Recursion depth.
        count: u32,
    },
    /// Semaphore.
    Semaphore {
        /// Current count.
        count: i32,
        /// Maximum count.
        max: i32,
    },
    /// A thread; signalled once the thread has exited.
    Thread {
        /// Thread id.
        id: u32,
    },
    /// The process (a handle to it can be duplicated; waiting on it is not implemented).
    Process,
    /// A block of memory shared with the guest. `data` is the block's content; each entry of
    /// `mappings` is a guest address where it is currently mapped.
    SharedMemory {
        /// Content of the block.
        data: Vec<u8>,
        /// Guest addresses the block is mapped at.
        mappings: Vec<u32>,
        /// Address used when the guest maps the block with address 0 (0 if it has none). Software
        /// does this for blocks the system created (inferred from observed behaviour).
        default_address: u32,
    },
    /// Resource limit of the process.
    ResourceLimit,
    /// A client session to a named service.
    Session {
        /// Service name, for example `srv:`.
        service: String,
    },
}

/// Maps handle values to objects.
#[derive(Debug, Default)]
pub struct HandleTable {
    objects: HashMap<ObjId, Object>,
    refs: HashMap<ObjId, u32>,
    handles: HashMap<u32, ObjId>,
    next_handle: u32,
    next_object: ObjId,
}

impl HandleTable {
    /// Creates an empty table. Handles start at 0x100 and increase.
    pub fn new() -> Self {
        Self {
            next_handle: 0x100,
            next_object: 1,
            ..Self::default()
        }
    }

    /// Creates an object and a handle to it.
    pub fn insert(&mut self, object: Object) -> u32 {
        let id = self.next_object;
        self.next_object += 1;
        if std::env::var_os("KITSUNE_EVENT_TRACE").is_some() {
            let kind = format!("{object:?}");
            eprintln!(
                "[obj] id={id} {}",
                kind.chars().take(60).collect::<String>()
            );
        }
        self.objects.insert(id, object);
        self.refs.insert(id, 1);
        self.new_handle(id)
    }

    fn new_handle(&mut self, id: ObjId) -> u32 {
        let h = self.next_handle;
        self.next_handle += 1;
        self.handles.insert(h, id);
        h
    }

    /// Creates another handle to the object `handle` refers to.
    pub fn duplicate(&mut self, handle: u32) -> Option<u32> {
        let id = *self.handles.get(&handle)?;
        *self.refs.get_mut(&id)? += 1;
        Some(self.new_handle(id))
    }

    /// The object id behind a handle.
    pub fn obj_id(&self, handle: u32) -> Option<ObjId> {
        self.handles.get(&handle).copied()
    }

    /// Looks up an object by handle.
    pub fn get(&self, handle: u32) -> Option<&Object> {
        self.objects.get(self.handles.get(&handle)?)
    }

    /// Looks up an object mutably by handle.
    pub fn get_mut(&mut self, handle: u32) -> Option<&mut Object> {
        let id = *self.handles.get(&handle)?;
        self.objects.get_mut(&id)
    }

    /// Looks up an object by id.
    pub fn object(&self, id: ObjId) -> Option<&Object> {
        self.objects.get(&id)
    }

    /// Looks up an object mutably by id.
    pub fn object_mut(&mut self, id: ObjId) -> Option<&mut Object> {
        self.objects.get_mut(&id)
    }

    /// Mutable access to every object (used for bulk updates such as releasing mutexes).
    pub fn objects_mut(&mut self) -> impl Iterator<Item = &mut Object> {
        self.objects.values_mut()
    }

    /// Closes a handle, returning whether it existed. The object is dropped with its last handle.
    pub fn close(&mut self, handle: u32) -> bool {
        let Some(id) = self.handles.remove(&handle) else {
            return false;
        };
        if let Some(r) = self.refs.get_mut(&id) {
            *r -= 1;
            if *r == 0 {
                self.refs.remove(&id);
                self.objects.remove(&id);
            }
        }
        true
    }

    /// Number of open handles to objects matching `pred`.
    pub fn count(&self, pred: impl Fn(&Object) -> bool) -> usize {
        self.handles
            .values()
            .filter(|id| self.objects.get(id).is_some_and(&pred))
            .count()
    }

    /// Number of open handles.
    pub fn len(&self) -> usize {
        self.handles.len()
    }

    /// Whether no handles are open.
    pub fn is_empty(&self) -> bool {
        self.handles.is_empty()
    }
}

kitsune_memory::impl_state!(HandleTable {
    objects,
    refs,
    handles,
    next_handle,
    next_object
});
