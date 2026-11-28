//! Horizon result codes.
//!
//! **Only values marked "assumed" below could not be checked against a reference in this
//! repository**; they are recorded from memory of public documentation and must be verified before
//! anything depends on their exact numbers.

/// A 32-bit Horizon result code. Bit 31 set means failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResultCode(pub u32);

impl ResultCode {
    /// Success.
    pub const SUCCESS: Self = Self(0);
    /// Invalid handle (assumed value).
    pub const INVALID_HANDLE: Self = Self(0xD8E0_07F7);
    /// Invalid address (assumed value).
    pub const INVALID_ADDRESS: Self = Self(0xE0E0_1BF5);
    /// Out of memory (assumed value).
    pub const OUT_OF_MEMORY: Self = Self(0xD860_07F3);
    /// Invalid enum value (assumed value).
    pub const INVALID_ENUM_VALUE: Self = Self(0xD8E0_07ED);
    /// A value is out of range, for example releasing a semaphore past its maximum (assumed value).
    pub const OUT_OF_RANGE: Self = Self(0xE0E0_1BFD);
    /// The calling thread does not own the mutex (assumed value).
    pub const NOT_OWNER: Self = Self(0xD640_03F7);
    /// Wait timed out (assumed value).
    pub const TIMEOUT: Self = Self(0x0940_1BFE);
    /// Malformed or unknown IPC command header (assumed value).
    pub const INVALID_COMMAND_HEADER: Self = Self(0xD900_182F);
    /// The service manager has no service with the requested name (assumed value).
    pub const SERVICE_NOT_FOUND: Self = Self(0xD8E0_6406);

    /// Whether the code indicates failure.
    pub fn is_error(self) -> bool {
        self.0 >> 31 != 0
    }
}
