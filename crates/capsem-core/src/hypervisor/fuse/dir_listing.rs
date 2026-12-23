//! Compact directory snapshot held by an open VirtioFS directory handle.
//!
//! Names share one buffer instead of one allocation each, so a listing costs
//! what its checkpoint encoding costs and one budget covers both.

/// Fixed bytes per entry: inode, type and name end, which is also the fixed
/// part of its checkpoint encoding.
const ENTRY_BYTES: usize = std::mem::size_of::<DirSlot>();

/// All directory snapshots of one share together. Matches the checkpoint size
/// limit: holding more than a checkpoint can carry only costs host memory. It
/// is about 1.8 million entries with 20-byte names.
pub(crate) const MAX_DIR_LISTING_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DirSlot {
    ino: u64,
    type_: u32,
    name_end: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirEntryRef<'a> {
    pub name: &'a [u8],
    pub ino: u64,
    pub type_: u32,
}

/// Adding the entry would exceed the share's directory-snapshot budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirBudgetExceeded;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct DirListing {
    slots: Vec<DirSlot>,
    names: Vec<u8>,
}

impl DirListing {
    /// Append an entry, refusing before allocating once `budget` is reached.
    pub fn push(&mut self, name: &[u8], ino: u64, type_: u32, budget: usize) -> Result<(), DirBudgetExceeded> {
        let charged = self.charged_bytes() + ENTRY_BYTES + name.len();
        if charged > budget.min(MAX_DIR_LISTING_BYTES) {
            return Err(DirBudgetExceeded);
        }
        self.names.extend_from_slice(name);
        self.slots.push(DirSlot {
            ino,
            type_,
            name_end: self.names.len() as u32,
        });
        Ok(())
    }

    /// Release growth slack before the listing is kept for a handle's life.
    pub fn shrink(&mut self) {
        self.slots.shrink_to_fit();
        self.names.shrink_to_fit();
    }

    pub fn charged_bytes(&self) -> usize {
        self.slots.len() * ENTRY_BYTES + self.names.len()
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Entries from `start` on, without walking the ones before it.
    pub fn iter_from(&self, start: usize) -> impl Iterator<Item = DirEntryRef<'_>> {
        let start = start.min(self.slots.len());
        let mut name_start = start
            .checked_sub(1)
            .map_or(0, |previous| self.slots[previous].name_end as usize);
        self.slots[start..].iter().map(move |slot| {
            let name_end = slot.name_end as usize;
            let name = &self.names[name_start..name_end];
            name_start = name_end;
            DirEntryRef {
                name,
                ino: slot.ino,
                type_: slot.type_,
            }
        })
    }
}

#[cfg(test)]
mod tests;
