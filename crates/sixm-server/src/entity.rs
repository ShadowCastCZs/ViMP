//! Entity registry with `index + generation` ids (ARCHITECTURE.md §4).
//!
//! A removed slot is reused only with a higher generation, so a stale id can
//! never address the new occupant. A slot whose generation would overflow is
//! retired instead of reused. Capacity is fixed at construction.

use std::fmt;

/// Entity handle. Equal only if both index and generation match.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EntityId {
    pub index: u32,
    pub generation: u32,
}

impl fmt::Display for EntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}v{}", self.index, self.generation)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegistryFull;

#[derive(Debug)]
struct Slot<T> {
    generation: u32,
    value: Option<T>,
}

/// Fixed-capacity generational arena.
#[derive(Debug)]
pub struct EntityRegistry<T> {
    slots: Vec<Slot<T>>,
    free: Vec<u32>,
    capacity: u32,
    len: u32,
}

impl<T> EntityRegistry<T> {
    pub fn with_capacity(capacity: u32) -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
            capacity,
            len: 0,
        }
    }

    pub fn len(&self) -> usize {
        usize::try_from(self.len).unwrap_or(usize::MAX)
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn capacity(&self) -> u32 {
        self.capacity
    }

    /// Inserts a value; fails when `capacity` live entities exist.
    pub fn insert(&mut self, value: T) -> Result<EntityId, RegistryFull> {
        if self.len >= self.capacity {
            return Err(RegistryFull);
        }
        let id = if let Some(index) = self.free.pop() {
            let slot = self.slot_mut(index).ok_or(RegistryFull)?;
            slot.value = Some(value);
            EntityId {
                index,
                generation: slot.generation,
            }
        } else {
            let index = u32::try_from(self.slots.len()).map_err(|_| RegistryFull)?;
            if index >= self.capacity {
                // Only retired slots left below capacity.
                return Err(RegistryFull);
            }
            self.slots.push(Slot {
                generation: 0,
                value: Some(value),
            });
            EntityId {
                index,
                generation: 0,
            }
        };
        self.len = self.len.saturating_add(1);
        Ok(id)
    }

    pub fn get(&self, id: EntityId) -> Option<&T> {
        let slot = self.slots.get(usize::try_from(id.index).ok()?)?;
        if slot.generation != id.generation {
            return None;
        }
        slot.value.as_ref()
    }

    pub fn get_mut(&mut self, id: EntityId) -> Option<&mut T> {
        let slot = self.slot_mut(id.index)?;
        if slot.generation != id.generation {
            return None;
        }
        slot.value.as_mut()
    }

    pub fn contains(&self, id: EntityId) -> bool {
        self.get(id).is_some()
    }

    /// Removes and returns the value; a stale or unknown id returns `None`.
    pub fn remove(&mut self, id: EntityId) -> Option<T> {
        let slot = self.slot_mut(id.index)?;
        if slot.generation != id.generation {
            return None;
        }
        let value = slot.value.take()?;
        // On generation overflow the slot is retired forever (not freed).
        if let Some(next) = slot.generation.checked_add(1) {
            slot.generation = next;
            self.free.push(id.index);
        }
        self.len = self.len.saturating_sub(1);
        Some(value)
    }

    /// Live entities in index order.
    pub fn iter(&self) -> impl Iterator<Item = (EntityId, &T)> {
        self.slots.iter().enumerate().filter_map(|(i, slot)| {
            let value = slot.value.as_ref()?;
            let index = u32::try_from(i).ok()?;
            Some((
                EntityId {
                    index,
                    generation: slot.generation,
                },
                value,
            ))
        })
    }

    fn slot_mut(&mut self, index: u32) -> Option<&mut Slot<T>> {
        self.slots.get_mut(usize::try_from(index).ok()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_get_remove() {
        let mut r = EntityRegistry::with_capacity(4);
        let a = r.insert("a").unwrap();
        let b = r.insert("b").unwrap();
        assert_eq!(r.get(a), Some(&"a"));
        assert_eq!(r.len(), 2);
        assert_eq!(r.remove(a), Some("a"));
        assert_eq!(r.get(a), None);
        assert_eq!(r.get(b), Some(&"b"));
        assert_eq!(r.len(), 1);
    }

    #[test]
    fn stale_id_cannot_address_reused_slot() {
        let mut r = EntityRegistry::with_capacity(1);
        let old = r.insert(1).unwrap();
        r.remove(old).unwrap();
        let new = r.insert(2).unwrap();
        assert_eq!(new.index, old.index);
        assert_ne!(new.generation, old.generation);
        assert_eq!(r.get(old), None);
        assert_eq!(r.get_mut(old), None);
        assert_eq!(r.remove(old), None);
        assert_eq!(r.get(new), Some(&2));
    }

    #[test]
    fn capacity_is_enforced() {
        let mut r = EntityRegistry::with_capacity(2);
        r.insert(()).unwrap();
        r.insert(()).unwrap();
        assert_eq!(r.insert(()), Err(RegistryFull));
        assert_eq!(
            EntityRegistry::<()>::with_capacity(0).insert(()),
            Err(RegistryFull)
        );
    }

    #[test]
    fn forged_ids_are_rejected() {
        let mut r = EntityRegistry::with_capacity(4);
        let a = r.insert(1).unwrap();
        for forged in [
            EntityId {
                index: a.index,
                generation: a.generation + 1,
            },
            EntityId {
                index: 3,
                generation: 0,
            },
            EntityId {
                index: u32::MAX,
                generation: u32::MAX,
            },
        ] {
            assert_eq!(r.get(forged), None);
            assert_eq!(r.remove(forged), None);
        }
        assert_eq!(r.len(), 1);
    }

    #[test]
    fn exhausted_generation_retires_slot() {
        let mut r = EntityRegistry::with_capacity(1);
        let id = r.insert(()).unwrap();
        r.slots[0].generation = u32::MAX;
        let id = EntityId {
            generation: u32::MAX,
            ..id
        };
        r.remove(id).unwrap();
        assert!(r.free.is_empty());
        assert_eq!(r.insert(()), Err(RegistryFull));
    }

    #[test]
    fn iter_lists_live_entities() {
        let mut r = EntityRegistry::with_capacity(3);
        let a = r.insert('a').unwrap();
        let b = r.insert('b').unwrap();
        r.remove(a);
        let live: Vec<_> = r.iter().collect();
        assert_eq!(live, vec![(b, &'b')]);
    }
}
