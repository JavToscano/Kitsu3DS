//! Binary serialisation for emulator snapshots (save states).
//!
//! A snapshot is a flat little-endian byte stream written field by field in a fixed order; there is
//! no self-description, so a snapshot is only readable by the build that wrote it (the snapshot
//! header carries a version that must be bumped when any layout changes). This is a development
//! aid for resuming at a point of interest, not a stable interchange format.

use kitsune_errors::{ErrorKind, KitsuneError, Result};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

/// Accumulates a snapshot.
#[derive(Debug, Default)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    /// Creates an empty writer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends raw bytes.
    pub fn bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Appends a length-prefixed block of raw bytes.
    pub fn blob(&mut self, bytes: &[u8]) {
        (bytes.len() as u64).save(self);
        self.bytes(bytes);
    }

    /// Appends a value.
    pub fn put<T: State>(&mut self, value: &T) {
        value.save(self);
    }

    /// The bytes written so far.
    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }
}

/// Reads a snapshot back.
#[derive(Debug)]
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

fn truncated() -> KitsuneError {
    KitsuneError::new(ErrorKind::InvalidArtifact, "snapshot is truncated")
}

/// The error for snapshot content that cannot be decoded.
pub fn invalid(what: &str) -> KitsuneError {
    KitsuneError::new(
        ErrorKind::InvalidArtifact,
        format!("invalid snapshot: {what}"),
    )
}

impl<'a> Reader<'a> {
    /// Reads from `data`.
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    /// Takes the next `len` raw bytes.
    pub fn bytes(&mut self, len: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(len).ok_or_else(truncated)?;
        let out = self.data.get(self.pos..end).ok_or_else(truncated)?;
        self.pos = end;
        Ok(out)
    }

    /// Takes a length-prefixed block written by [`Writer::blob`].
    pub fn blob(&mut self) -> Result<&'a [u8]> {
        let len = usize::try_from(u64::load(self)?).map_err(|_| truncated())?;
        self.bytes(len)
    }

    /// Reads a value.
    pub fn get<T: State>(&mut self) -> Result<T> {
        T::load(self)
    }

    /// Whether every byte has been consumed.
    pub fn is_empty(&self) -> bool {
        self.pos == self.data.len()
    }
}

/// A value that can be written to and read from a snapshot.
pub trait State: Sized {
    /// Writes the value.
    fn save(&self, w: &mut Writer);
    /// Reads a value written by [`State::save`].
    fn load(r: &mut Reader<'_>) -> Result<Self>;
}

macro_rules! int_state {
    ($($t:ty),*) => {$(
        impl State for $t {
            fn save(&self, w: &mut Writer) {
                w.bytes(&self.to_le_bytes());
            }
            fn load(r: &mut Reader<'_>) -> Result<Self> {
                let bytes = r.bytes(size_of::<$t>())?;
                Ok(<$t>::from_le_bytes(bytes.try_into().map_err(|_| truncated())?))
            }
        }
    )*};
}
int_state!(u8, u16, u32, u64, i8, i16, i32, i64);

impl State for usize {
    fn save(&self, w: &mut Writer) {
        (*self as u64).save(w);
    }
    fn load(r: &mut Reader<'_>) -> Result<Self> {
        usize::try_from(u64::load(r)?).map_err(|_| invalid("size does not fit"))
    }
}

impl State for bool {
    fn save(&self, w: &mut Writer) {
        w.bytes(&[u8::from(*self)]);
    }
    fn load(r: &mut Reader<'_>) -> Result<Self> {
        match u8::load(r)? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(invalid("boolean")),
        }
    }
}

impl State for f32 {
    fn save(&self, w: &mut Writer) {
        self.to_bits().save(w);
    }
    fn load(r: &mut Reader<'_>) -> Result<Self> {
        Ok(f32::from_bits(u32::load(r)?))
    }
}

impl State for String {
    fn save(&self, w: &mut Writer) {
        w.blob(self.as_bytes());
    }
    fn load(r: &mut Reader<'_>) -> Result<Self> {
        String::from_utf8(r.blob()?.to_vec()).map_err(|_| invalid("text"))
    }
}

impl<T: State> State for Option<T> {
    fn save(&self, w: &mut Writer) {
        self.is_some().save(w);
        if let Some(v) = self {
            v.save(w);
        }
    }
    fn load(r: &mut Reader<'_>) -> Result<Self> {
        Ok(if bool::load(r)? {
            Some(T::load(r)?)
        } else {
            None
        })
    }
}

impl<T: State> State for Vec<T> {
    fn save(&self, w: &mut Writer) {
        self.len().save(w);
        for v in self {
            v.save(w);
        }
    }
    fn load(r: &mut Reader<'_>) -> Result<Self> {
        let len = usize::load(r)?;
        // Every element takes at least one byte, so a corrupt length cannot over-allocate.
        let mut out = Vec::with_capacity(len.min(r.data.len() - r.pos));
        for _ in 0..len {
            out.push(T::load(r)?);
        }
        Ok(out)
    }
}

impl<T: State> State for VecDeque<T> {
    fn save(&self, w: &mut Writer) {
        self.len().save(w);
        for v in self {
            v.save(w);
        }
    }
    fn load(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Vec::<T>::load(r)?.into())
    }
}

impl<T: State, const N: usize> State for [T; N] {
    fn save(&self, w: &mut Writer) {
        for v in self {
            v.save(w);
        }
    }
    fn load(r: &mut Reader<'_>) -> Result<Self> {
        let mut out = Vec::with_capacity(N);
        for _ in 0..N {
            out.push(T::load(r)?);
        }
        out.try_into().map_err(|_| invalid("array"))
    }
}

impl<T: State> State for Box<T> {
    fn save(&self, w: &mut Writer) {
        (**self).save(w);
    }
    fn load(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Box::new(T::load(r)?))
    }
}

impl<T: State> State for std::ops::Range<T> {
    fn save(&self, w: &mut Writer) {
        self.start.save(w);
        self.end.save(w);
    }
    fn load(r: &mut Reader<'_>) -> Result<Self> {
        Ok(T::load(r)?..T::load(r)?)
    }
}

macro_rules! tuple_state {
    ($($n:ident),+) => {
        impl<$($n: State),+> State for ($($n,)+) {
            #[allow(non_snake_case)]
            fn save(&self, w: &mut Writer) {
                let ($($n,)+) = self;
                $($n.save(w);)+
            }
            fn load(r: &mut Reader<'_>) -> Result<Self> {
                Ok(($($n::load(r)?,)+))
            }
        }
    };
}
tuple_state!(A, B);
tuple_state!(A, B, C);
tuple_state!(A, B, C, D);

// Hash containers are written in key order so the same state always gives the same bytes.
impl<K: State + Ord + std::hash::Hash, V: State> State for HashMap<K, V> {
    fn save(&self, w: &mut Writer) {
        let mut entries: Vec<_> = self.iter().collect();
        entries.sort_by(|a, b| a.0.cmp(b.0));
        entries.len().save(w);
        for (k, v) in entries {
            k.save(w);
            v.save(w);
        }
    }
    fn load(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Vec::<(K, V)>::load(r)?.into_iter().collect())
    }
}

impl<K: State + Ord + std::hash::Hash> State for HashSet<K> {
    fn save(&self, w: &mut Writer) {
        let mut entries: Vec<_> = self.iter().collect();
        entries.sort();
        entries.len().save(w);
        for k in entries {
            k.save(w);
        }
    }
    fn load(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Vec::<K>::load(r)?.into_iter().collect())
    }
}

impl<K: State + Ord, V: State> State for BTreeMap<K, V> {
    fn save(&self, w: &mut Writer) {
        self.len().save(w);
        for (k, v) in self {
            k.save(w);
            v.save(w);
        }
    }
    fn load(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Vec::<(K, V)>::load(r)?.into_iter().collect())
    }
}

impl<K: State + Ord> State for BTreeSet<K> {
    fn save(&self, w: &mut Writer) {
        self.len().save(w);
        for k in self {
            k.save(w);
        }
    }
    fn load(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Vec::<K>::load(r)?.into_iter().collect())
    }
}

/// Implements [`State`] for a struct by writing the listed fields in order. Every field of the
/// struct must be listed.
#[macro_export]
macro_rules! impl_state {
    ($t:ty { $($f:ident),* $(,)? }) => {
        impl $crate::state::State for $t {
            fn save(&self, w: &mut $crate::state::Writer) {
                $($crate::state::State::save(&self.$f, w);)*
            }
            fn load(r: &mut $crate::state::Reader<'_>) -> ::kitsune_errors::Result<Self> {
                Ok(Self {
                    $($f: $crate::state::State::load(r)?,)*
                })
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    struct Sample {
        a: u32,
        b: Option<(u16, bool)>,
        c: Vec<String>,
        d: HashMap<u32, [u8; 3]>,
        e: f32,
    }
    impl_state!(Sample { a, b, c, d, e });

    #[test]
    fn values_round_trip() {
        let sample = Sample {
            a: 0xDEAD_BEEF,
            b: Some((7, true)),
            c: vec!["x".into(), String::new()],
            d: HashMap::from([(2, [1, 2, 3]), (1, [4, 5, 6])]),
            e: f32::NAN,
        };
        let mut w = Writer::new();
        w.put(&sample);
        let bytes = w.into_bytes();
        let mut r = Reader::new(&bytes);
        let back: Sample = r.get().unwrap();
        assert!(r.is_empty());
        assert_eq!(back.e.to_bits(), sample.e.to_bits());
        assert_eq!(
            (back.a, &back.b, &back.c, &back.d),
            (sample.a, &sample.b, &sample.c, &sample.d)
        );
    }

    #[test]
    fn hash_maps_serialise_in_key_order() {
        let mut one = Writer::new();
        one.put(&HashMap::from([(1u32, 1u8), (2, 2), (3, 3)]));
        let mut two = Writer::new();
        two.put(&HashMap::from([(3u32, 3u8), (1, 1), (2, 2)]));
        assert_eq!(one.into_bytes(), two.into_bytes());
    }

    #[test]
    fn truncated_input_is_an_error() {
        let mut w = Writer::new();
        w.put(&vec![1u32, 2, 3]);
        let bytes = w.into_bytes();
        assert!(
            Reader::new(&bytes[..bytes.len() - 1])
                .get::<Vec<u32>>()
                .is_err()
        );
        assert!(Reader::new(&[2]).get::<bool>().is_err());
    }
}
