//! Generation-checked object handles.
//!
//! The C++ engine stores `iTJSDispatch2*` raw pointers and relies on manual
//! `AddRef` / `Release`. Here every script-visible object lives in an `Arena`
//! and is referenced by a `Copy` `ObjId` carrying a generation counter. A slot
//! that has been removed and reused gets a new generation, so a stale handle
//! can never alias a different object (no use-after-free, no ABA).
//!
//! `Arena` itself is safe Rust: every accessor is bounds-checked and
//! generation-checked, and the free list is a plain `Vec<u32>`.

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

struct Slot<T> {
    generation: u32,
    value: Option<T>,
}

/// A generational arena.
pub struct Arena<T> {
    slots: Vec<Slot<T>>,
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
            free: Vec::new(),
            live: 0,
        }
    }

    /// Insert a value and return its handle. Reuses a free slot if one exists;
    /// the slot keeps its bumped generation so old handles stay invalid.
    pub fn alloc(&mut self, value: T) -> ObjId {
        self.live += 1;
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            debug_assert!(slot.value.is_none());
            slot.value = Some(value);
            ObjId {
                index,
                generation: slot.generation,
            }
        } else {
            let index = self.slots.len() as u32;
            self.slots.push(Slot {
                generation: 1,
                value: Some(value),
            });
            ObjId {
                index,
                generation: 1,
            }
        }
    }

    pub fn get(&self, id: ObjId) -> Option<&T> {
        let slot = self.slots.get(id.index as usize)?;
        if slot.generation != id.generation {
            return None;
        }
        slot.value.as_ref()
    }

    pub fn get_mut(&mut self, id: ObjId) -> Option<&mut T> {
        let slot = self.slots.get_mut(id.index as usize)?;
        if slot.generation != id.generation {
            return None;
        }
        slot.value.as_mut()
    }

    /// Remove a value. The slot generation is bumped so every existing handle
    /// to it becomes stale.
    pub fn remove(&mut self, id: ObjId) -> Option<T> {
        let slot = self.slots.get_mut(id.index as usize)?;
        if slot.generation != id.generation {
            return None;
        }
        let value = slot.value.take()?;
        slot.generation = slot.generation.wrapping_add(1);
        if slot.generation == 0 {
            slot.generation = 1;
        }
        self.free.push(id.index);
        self.live -= 1;
        Some(value)
    }

    pub fn len(&self) -> usize {
        self.live
    }

    pub fn is_empty(&self) -> bool {
        self.live == 0
    }

    pub fn contains(&self, id: ObjId) -> bool {
        self.get(id).is_some()
    }

    /// Iterate over live slots as `(id, &T)`.
    pub fn iter(&self) -> impl Iterator<Item = (ObjId, &T)> {
        self.slots.iter().enumerate().filter_map(|(i, slot)| {
            slot.value.as_ref().map(|v| {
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
}
