use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::Hash;
use std::ops::{Deref, DerefMut};
use std::path::PathBuf;

use crate::budget::{NoMemory, Share};

const BESIDE_A_TABLE: usize = 64;

#[derive(Debug)]
pub struct Counted<T> {
    share: Share,
    items: Vec<T>,
    behind: usize,
}

impl<T> Counted<T> {
    pub fn new(share: &Share) -> Self {
        Self {
            share: share.clone(),
            items: Vec::new(),
            behind: 0,
        }
    }

    pub(crate) fn push(&mut self, item: T, behind: usize) -> Result<(), NoMemory> {
        self.share.take(behind)?;
        self.behind += behind;
        self.share.make_room(&mut self.items, 1)?;
        self.items.push(item);
        Ok(())
    }

    pub(crate) fn pop(&mut self) -> Option<T> {
        self.items.pop()
    }

    pub(crate) fn truncate(&mut self, length: usize) {
        self.items.truncate(length);
    }
}

impl<T: Copy> Counted<T> {
    pub(crate) fn extend(&mut self, items: &[T]) -> Result<(), NoMemory> {
        self.share.make_room(&mut self.items, items.len())?;
        self.items.extend_from_slice(items);
        Ok(())
    }
}

impl Counted<PathBuf> {
    pub(crate) fn keep(&mut self, path: PathBuf) -> Result<(), NoMemory> {
        let behind = path.capacity();
        self.push(path, behind)
    }

    pub fn append(&mut self, mut other: Self) -> Result<(), NoMemory> {
        for path in std::mem::take(&mut other.items) {
            self.keep(path)?;
        }
        Ok(())
    }
}

impl<T> Deref for Counted<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.items
    }
}

impl<T> DerefMut for Counted<T> {
    fn deref_mut(&mut self) -> &mut [T] {
        &mut self.items
    }
}

impl<T> Drop for Counted<T> {
    fn drop(&mut self) {
        let items = std::mem::take(&mut self.items);
        let held = items.capacity() * size_of::<T>() + self.behind;
        drop(items);
        self.share.give_back(held);
    }
}

#[derive(Debug)]
pub(crate) struct CountedMap<K, V> {
    share: Share,
    map: HashMap<K, V>,
    table: usize,
    behind: usize,
}

const fn table_holding<T>(entries: usize) -> usize {
    let slots = match entries {
        0..4 => 4,
        4..8 => 8,
        8..15 => 16,
        _ => (entries * 8 / 7).next_power_of_two(),
    };
    slots * (size_of::<T>() + 1) + BESIDE_A_TABLE
}

impl<K: Eq + Hash, V> CountedMap<K, V> {
    pub(crate) fn new(share: &Share) -> Self {
        Self {
            share: share.clone(),
            map: HashMap::new(),
            table: 0,
            behind: 0,
        }
    }

    pub(crate) fn insert(
        &mut self,
        key: K,
        value: V,
        behind: usize,
    ) -> Result<Option<V>, NoMemory> {
        self.share.take(behind)?;
        self.behind += behind;
        if self.map.len() == self.map.capacity() {
            let table = table_holding::<(K, V)>(self.map.len() + 1);
            self.share.take(table)?;
            self.map.reserve(1);
            self.share
                .give_back(std::mem::replace(&mut self.table, table));
        }
        Ok(self.map.insert(key, value))
    }

    pub(crate) fn get<Q: Eq + Hash + ?Sized>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
    {
        self.map.get(key)
    }
}

impl<K, V> Drop for CountedMap<K, V> {
    fn drop(&mut self) {
        drop(std::mem::take(&mut self.map));
        self.share.give_back(self.table + self.behind);
    }
}
