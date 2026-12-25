use std::collections::{HashMap, HashSet};

const FIRST_NAMED_HERE: u32 = 0x8000_0000;

pub(crate) struct PlacementNames {
    next: u32,
    given: HashSet<u32>,
    chosen: HashSet<u32>,
    aliases: HashMap<u32, u32>,
    originals: HashMap<u32, u32>,
}

impl Default for PlacementNames {
    fn default() -> Self {
        Self {
            next: FIRST_NAMED_HERE,
            given: HashSet::new(),
            chosen: HashSet::new(),
            aliases: HashMap::new(),
            originals: HashMap::new(),
        }
    }
}

impl PlacementNames {
    pub(crate) fn len(&self) -> usize {
        self.given.len() + self.chosen.len() + self.aliases.len()
    }

    pub(crate) fn unused(&mut self) -> u32 {
        loop {
            let name = self.next;
            self.next = name.checked_add(1).unwrap_or(FIRST_NAMED_HERE);
            let is_used = self.is_ours(name)
                || self.chosen.contains(&name)
                || self.aliases.contains_key(&name);
            if !is_used {
                return name;
            }
        }
    }

    pub(crate) fn give(&mut self) -> u32 {
        let name = self.unused();
        self.given.insert(name);
        name
    }

    fn is_ours(&self, name: u32) -> bool {
        self.given.contains(&name) || self.originals.contains_key(&name)
    }

    pub(crate) fn chosen_by_the_program(&mut self, name: u32) -> u32 {
        if name < FIRST_NAMED_HERE {
            return name;
        }
        if let Some(alias) = self.aliases.get(&name) {
            return *alias;
        }
        if !self.is_ours(name) {
            self.chosen.insert(name);
            return name;
        }
        let alias = self.unused();
        self.aliases.insert(name, alias);
        self.originals.insert(alias, name);
        alias
    }

    pub(crate) fn as_the_program_knows_it(&self, name: u32) -> Option<u32> {
        if self.given.contains(&name) {
            return None;
        }
        Some(self.originals.get(&name).copied().unwrap_or(name))
    }

    pub(crate) fn keep(&mut self, is_used: impl Fn(u32) -> bool) {
        self.given.retain(|name| is_used(*name));
        self.chosen.retain(|name| is_used(*name));
        self.aliases.retain(|_, alias| is_used(*alias));
        self.originals.retain(|alias, _| is_used(*alias));
    }
}
