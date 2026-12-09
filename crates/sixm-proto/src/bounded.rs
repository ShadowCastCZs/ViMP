//! Collection types with a compile-time upper bound.
//!
//! Plain `Vec`/`String` must not appear in message types: a peer could
//! declare a huge length and make us allocate. These types check the declared
//! length against `N` *before* allocating and reject longer input.

use core::fmt;
use core::marker::PhantomData;

use serde::de::{self, Deserialize, Deserializer, SeqAccess, Visitor};
use serde::ser::{Serialize, Serializer};

use crate::error::ProtoError;

/// `Vec<T>` holding at most `N` elements.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BoundedVec<T, const N: usize>(Vec<T>);

impl<T, const N: usize> BoundedVec<T, N> {
    /// Maximum number of elements.
    pub const MAX: usize = N;

    /// Empty vector (does not allocate).
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    /// Appends an element, failing if the bound would be exceeded.
    pub fn try_push(&mut self, value: T) -> Result<(), ProtoError> {
        if self.0.len() >= N {
            return Err(ProtoError::TooLong { max: N });
        }
        self.0.push(value);
        Ok(())
    }

    pub fn as_slice(&self) -> &[T] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn into_inner(self) -> Vec<T> {
        self.0
    }
}

impl<T, const N: usize> Default for BoundedVec<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, const N: usize> TryFrom<Vec<T>> for BoundedVec<T, N> {
    type Error = ProtoError;

    fn try_from(value: Vec<T>) -> Result<Self, Self::Error> {
        if value.len() > N {
            return Err(ProtoError::TooLong { max: N });
        }
        Ok(Self(value))
    }
}

impl<T: Serialize, const N: usize> Serialize for BoundedVec<T, N> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(&self.0)
    }
}

struct BoundedVecVisitor<T, const N: usize>(PhantomData<T>);

impl<'de, T: Deserialize<'de>, const N: usize> Visitor<'de> for BoundedVecVisitor<T, N> {
    type Value = BoundedVec<T, N>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a sequence of at most {N} elements")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        // postcard reports the declared length here; reject before allocating.
        let declared = seq.size_hint().unwrap_or(0);
        if declared > N {
            return Err(de::Error::invalid_length(declared, &self));
        }
        let mut items = Vec::with_capacity(declared);
        while let Some(item) = seq.next_element()? {
            if items.len() >= N {
                return Err(de::Error::invalid_length(N.saturating_add(1), &self));
            }
            items.push(item);
        }
        Ok(BoundedVec(items))
    }
}

impl<'de, T: Deserialize<'de>, const N: usize> Deserialize<'de> for BoundedVec<T, N> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_seq(BoundedVecVisitor::<T, N>(PhantomData))
    }
}

/// UTF-8 string of at most `N` bytes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct BoundedString<const N: usize>(String);

impl<const N: usize> BoundedString<N> {
    /// Maximum length in bytes.
    pub const MAX: usize = N;

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl<const N: usize> TryFrom<&str> for BoundedString<N> {
    type Error = ProtoError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        if value.len() > N {
            return Err(ProtoError::TooLong { max: N });
        }
        Ok(Self(value.to_owned()))
    }
}

impl<const N: usize> Serialize for BoundedString<N> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

struct BoundedStringVisitor<const N: usize>;

impl<const N: usize> Visitor<'_> for BoundedStringVisitor<N> {
    type Value = BoundedString<N>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a string of at most {N} bytes")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        if v.len() > N {
            return Err(E::invalid_length(v.len(), &self));
        }
        Ok(BoundedString(v.to_owned()))
    }
}

impl<'de, const N: usize> Deserialize<'de> for BoundedString<N> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(BoundedStringVisitor::<N>)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type V4 = BoundedVec<u8, 4>;
    type S4 = BoundedString<4>;

    #[test]
    fn vec_round_trip_at_bound() {
        let v = V4::try_from(vec![1, 2, 3, 4]).unwrap();
        let bytes = postcard::to_allocvec(&v).unwrap();
        assert_eq!(postcard::from_bytes::<V4>(&bytes).unwrap(), v);
    }

    #[test]
    fn vec_rejects_over_bound_on_construct_and_push() {
        assert!(V4::try_from(vec![0; 5]).is_err());
        let mut v = V4::try_from(vec![0; 4]).unwrap();
        assert_eq!(v.try_push(1), Err(ProtoError::TooLong { max: 4 }));
    }

    #[test]
    fn vec_rejects_over_bound_on_decode() {
        // A peer encodes 5 elements; decoding as a 4-bound vector must fail.
        let bytes = postcard::to_allocvec(&vec![0u8; 5]).unwrap();
        assert!(postcard::from_bytes::<V4>(&bytes).is_err());
    }

    #[test]
    fn vec_huge_declared_length_does_not_allocate() {
        // varint for u32::MAX elements, no element bytes follow.
        let bytes = [0xFF, 0xFF, 0xFF, 0xFF, 0x0F];
        assert!(postcard::from_bytes::<BoundedVec<u64, 16>>(&bytes).is_err());
    }

    #[test]
    fn string_round_trip_and_bound() {
        let s = S4::try_from("abcd").unwrap();
        let bytes = postcard::to_allocvec(&s).unwrap();
        assert_eq!(postcard::from_bytes::<S4>(&bytes).unwrap(), s);
        assert!(S4::try_from("abcde").is_err());
        let long = postcard::to_allocvec("abcde").unwrap();
        assert!(postcard::from_bytes::<S4>(&long).is_err());
    }

    #[test]
    fn string_rejects_invalid_utf8_and_truncation() {
        assert!(postcard::from_bytes::<S4>(&[2, 0xC3, 0x28]).is_err());
        assert!(postcard::from_bytes::<S4>(&[4, b'a']).is_err());
    }
}
