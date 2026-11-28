//! Kernel objects and the handle table.

use std::collections::HashMap;

/// Pseudo-handle meaning "the current thread".
pub const CURRENT_THREAD: u32 = 0xFFFF_8000;
/// Pseudo-handle meaning "the current process".
pub const CURRENT_PROCESS: u32 = 0xFFFF_8001;

/// Event reset behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetType {
    /// Cleared when a waiter is released.
    OneShot,
    /// Stays signalled until cleared.
    Sticky,
    /// Signals and clears immediately.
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
    /// Mutex (single-threaded for now).
    Mutex {
        /// Whether it is held.
        locked: bool,
    },
    /// Semaphore.
    Semaphore {
        /// Current count.
        count: i32,
        /// Maximum count.
        max: i32,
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
    objects: HashMap<u32, Object>,
    next: u32,
}

impl HandleTable {
    /// Creates an empty table. Handles start at 0x100 and increase.
    pub fn new() -> Self {
        Self {
            objects: HashMap::new(),
            next: 0x100,
        }
    }

    /// Inserts an object and returns its handle.
    pub fn insert(&mut self, object: Object) -> u32 {
        let h = self.next;
        self.next += 1;
        self.objects.insert(h, object);
        h
    }

    /// Looks up an object.
    pub fn get(&self, handle: u32) -> Option<&Object> {
        self.objects.get(&handle)
    }

    /// Looks up an object mutably.
    pub fn get_mut(&mut self, handle: u32) -> Option<&mut Object> {
        self.objects.get_mut(&handle)
    }

    /// Closes a handle, returning whether it existed.
    pub fn close(&mut self, handle: u32) -> bool {
        self.objects.remove(&handle).is_some()
    }

    /// Number of open objects matching `pred`.
    pub fn count(&self, pred: impl Fn(&Object) -> bool) -> usize {
        self.objects.values().filter(|o| pred(o)).count()
    }

    /// Number of open handles.
    pub fn len(&self) -> usize {
        self.objects.len()
    }

    /// Whether no handles are open.
    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }
}
