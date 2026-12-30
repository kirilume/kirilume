//!
//! The C++ engine stores `iTJSDispatch2*` raw pointers and relies on manual
//! `AddRef` / `Release`. Here every script-visible object lives in an `Arena`
//! and is referenced by a `Copy` `ObjId` carrying a generation counter. A slot
//! that has been removed and reused gets a new generation, so a stale handle
//! can never alias a different object (no use-after-free, no ABA).
//!
//! Storage is split into a compact slot table (generation + dense index) and a
//! dense value vector. Freeing an object swap-removes it from the dense vector,
//! so memory scales with the live object count while handles stay stable.
//!
//! `Arena` itself is safe Rust: every accessor is bounds-checked and
//! generation-checked, and the free list is a plain `Vec<u32>`.

const NO_DENSE: u32 = u32::MAX;

/// A stable, copyable handle to an arena slot.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ObjId {
    pub(crate) index: u32,
    pub(crate) generation: u32,
}

impl ObjId {
    pub fn index(self) -> u32 {
        self.index
    }

    pub fn generation(self) -> u32 {
        self.generation
    }
}

struct Slot {
    generation: u32,
    dense: u32,
}

/// A generational arena with a dense value store.
pub struct Arena<T> {
    slots: Vec<Slot>,
    dense: Vec<T>,
    dense_slots: Vec<u32>,
    free: Vec<u32>,
    live: usize,
}

impl<T> Default for Arena<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Arena<T> {
    pub fn new() -> Self {
        Arena {
            slots: Vec::new(),
            dense: Vec::new(),
            dense_slots: Vec::new(),
            free: Vec::new(),
            live: 0,
        }
    }

    /// Insert a value and return its handle. Reuses a free slot if one exists;
    /// the slot keeps its bumped generation so old handles stay invalid.
    pub fn alloc(&mut self, value: T) -> ObjId {
        self.live += 1;
        let dense_idx = self.dense.len() as u32;
        self.dense.push(value);
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            debug_assert!(slot.dense == NO_DENSE);
            slot.dense = dense_idx;
            self.dense_slots.push(index);
            ObjId {
                index,
                generation: slot.generation,
            }
        } else {
            let index = self.slots.len() as u32;
            self.slots.push(Slot {
                generation: 1,
                dense: dense_idx,
            });
            self.dense_slots.push(index);
            ObjId {
                index,
                generation: 1,
            }
        }
    }

    pub fn get(&self, id: ObjId) -> Option<&T> {
        let slot = self.slots.get(id.index as usize)?;
        if slot.generation != id.generation || slot.dense == NO_DENSE {
            return None;
        }
        self.dense.get(slot.dense as usize)
    }

    pub fn get_mut(&mut self, id: ObjId) -> Option<&mut T> {
        let slot = self.slots.get(id.index as usize)?;
        if slot.generation != id.generation || slot.dense == NO_DENSE {
            return None;
        }
        self.dense.get_mut(slot.dense as usize)
    }

    /// Remove a value. The slot generation is bumped so every existing handle
    /// to it becomes stale.
    pub fn remove(&mut self, id: ObjId) -> Option<T> {
        let slot = self.slots.get_mut(id.index as usize)?;
        if slot.generation != id.generation || slot.dense == NO_DENSE {
            return None;
        }
        let dense_idx = slot.dense as usize;
        slot.dense = NO_DENSE;
        slot.generation = slot.generation.wrapping_add(1);
        if slot.generation == 0 {
            slot.generation = 1;
        }
        self.free.push(id.index);
        self.live -= 1;
        let value = self.dense.swap_remove(dense_idx);
        let last = self.dense.len();
        if dense_idx < last {
            let moved_slot = self.dense_slots[last];
            self.dense_slots[dense_idx] = moved_slot;
            self.slots[moved_slot as usize].dense = dense_idx as u32;
        }
        self.dense_slots.pop();
        Some(value)
    }

    pub fn len(&self) -> usize {
        self.live
    }

    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    pub fn free_count(&self) -> usize {
        self.free.len()
    }

    pub fn slots_bytes(&self) -> usize {
        self.slots.len() * std::mem::size_of::<Slot>()
            + self.dense.len() * std::mem::size_of::<T>()
            + self.dense_slots.len() * std::mem::size_of::<u32>()
    }

    /// Trim trailing dead slots and release excess capacity after a sweep.
    pub fn compact(&mut self) {
        while let Some(last) = self.slots.last() {
            if last.dense != NO_DENSE {
                break;
            }
            self.slots.pop();
        }
        self.free.retain(|&i| (i as usize) < self.slots.len());
        if self.slots.capacity() > self.slots.len().saturating_mul(2).max(1024) {
            self.slots.shrink_to_fit();
        }
        if self.free.capacity() > self.free.len().saturating_mul(2).max(1024) {
            self.free.shrink_to_fit();
        }
        if self.dense.capacity() > self.dense.len().saturating_mul(2).max(1024) {
            self.dense.shrink_to_fit();
        }
        if self.dense_slots.capacity() > self.dense_slots.len().saturating_mul(2).max(1024) {
            self.dense_slots.shrink_to_fit();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.live == 0
    }

    pub fn contains(&self, id: ObjId) -> bool {
        self.get(id).is_some()
    }

    /// Iterate over live slots as `(id, &T)`.
    pub fn iter(&self) -> impl Iterator<Item = (ObjId, &T)> {
        self.slots.iter().enumerate().filter_map(move |(i, slot)| {
            if slot.dense == NO_DENSE {
                return None;
            }
            self.dense.get(slot.dense as usize).map(|v| {
                (
                    ObjId {
                        index: i as u32,
                        generation: slot.generation,
                    },
                    v,
                )
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_handle_is_rejected_after_reuse() {
        let mut arena = Arena::new();
        let first = arena.alloc(10);
        assert_eq!(arena.get(first), Some(&10));
        assert_eq!(arena.remove(first), Some(10));
        assert!(arena.get(first).is_none());

        let second = arena.alloc(20);
        assert_eq!(first.index(), second.index(), "slot must be reused");
        assert_ne!(first.generation(), second.generation());
        assert!(arena.get(first).is_none(), "old handle must stay stale");
        assert_eq!(arena.get(second), Some(&20));
        assert_eq!(arena.len(), 1);
    }

    #[test]
    fn dense_store_swap_remove_and_iter() {
        let mut arena = Arena::new();
        let a = arena.alloc(1);
        let b = arena.alloc(2);
        let c = arena.alloc(3);
        assert_eq!(arena.remove(a), Some(1));
        assert_eq!(arena.get(b), Some(&2));
        assert_eq!(arena.get(c), Some(&3));
        *arena.get_mut(b).unwrap() = 20;
        assert_eq!(arena.get(b), Some(&20));
        let all: Vec<(u32, i32)> = arena.iter().map(|(id, v)| (id.index(), *v)).collect();
        assert_eq!(all, vec![(1, 20), (2, 3)]);
        let d = arena.alloc(4);
        assert_eq!(d.index(), a.index());
        assert_eq!(arena.get(d), Some(&4));
        assert_eq!(arena.len(), 3);
        arena.remove(b);
        arena.remove(c);
        arena.remove(d);
        arena.compact();
        assert_eq!(arena.slot_count(), 0);
    }
}
