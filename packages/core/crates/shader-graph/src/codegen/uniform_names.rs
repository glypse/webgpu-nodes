//! The names of uniforms, each stored once and known by a number.
//!
//! A table belongs to one run of plans of a model: the plans, the frame programs and the passes
//! generated from it hold the table they were made with, so a number means the same name in
//! all of them. A plan started over (the table has grown past what the plan reads) gets a table
//! of its own, and the plans before keep theirs.

use std::{cell::RefCell, rc::Rc};

use rustc_hash::FxHashMap;

/// A uniform's name, as a number of a `UniformNames`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UniformId(u32);

impl UniformId {
    /// The number, for tables indexed by uniform.
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Default)]
struct Table {
    names: Vec<Rc<str>>,
    ids: FxHashMap<Rc<str>, UniformId>,
}

/// Uniform names and their numbers, grown as names are met and never shrunk.
#[derive(Default)]
pub struct UniformNames {
    table: RefCell<Table>,
}

impl std::fmt::Debug for UniformNames {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "UniformNames({})", self.len())
    }
}

/// A table that has grown past this many names more than a plan reads is let go, with the plan
/// reusing from it: deleted nodes' names would otherwise stay for the whole session.
const SLACK: usize = 1024;

impl UniformNames {
    pub fn new() -> Rc<Self> {
        Rc::new(Self::default())
    }

    /// The number of `name`, given one if it has none.
    pub fn intern(&self, name: &str) -> UniformId {
        let mut table = self.table.borrow_mut();
        if let Some(&id) = table.ids.get(name) {
            return id;
        }
        let id = UniformId(table.names.len() as u32);
        let name: Rc<str> = Rc::from(name);
        table.names.push(name.clone());
        table.ids.insert(name, id);
        id
    }

    /// The number of `name`, if it has one.
    pub fn find(&self, name: &str) -> Option<UniformId> {
        self.table.borrow().ids.get(name).copied()
    }

    /// The name of `id`, shared.
    pub fn name(&self, id: UniformId) -> Rc<str> {
        self.table.borrow().names[id.index()].clone()
    }

    /// Runs `f` on the name of `id`.
    pub fn with_name<R>(&self, id: UniformId, f: impl FnOnce(&str) -> R) -> R {
        f(&self.table.borrow().names[id.index()])
    }

    /// How many names it holds.
    pub fn len(&self) -> usize {
        self.table.borrow().names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether a plan reading `live` uniforms should go on with this table.
    pub fn fits(&self, live: usize) -> bool {
        self.len() <= live * 2 + SLACK
    }
}

/// No place in a `UniformTable`.
const NONE: u32 = u32::MAX;

/// Values by uniform number, in the order they were first given: the entries in a vector and each
/// number's place in another, which is indexed by the number. A number given again keeps its
/// place and takes the new value.
#[derive(Clone, Debug)]
pub struct UniformTable<V> {
    entries: Vec<(UniformId, V)>,
    places: Vec<u32>,
}

impl<V> Default for UniformTable<V> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            places: Vec::new(),
        }
    }
}

impl<V> UniformTable<V> {
    /// A table with room for numbers below `numbers`, where the names' table is known.
    pub fn with_numbers(numbers: usize) -> Self {
        Self {
            entries: Vec::new(),
            places: vec![NONE; numbers],
        }
    }

    /// The place of `id` among the entries, in the order they were given.
    pub fn get_index_of(&self, id: &UniformId) -> Option<usize> {
        match self.places.get(id.index()) {
            Some(&place) if place != NONE => Some(place as usize),
            _ => None,
        }
    }

    pub fn get_index(&self, place: usize) -> Option<(&UniformId, &V)> {
        self.entries.get(place).map(|(id, value)| (id, value))
    }

    pub fn get(&self, id: &UniformId) -> Option<&V> {
        self.get_index_of(id).map(|place| &self.entries[place].1)
    }

    pub fn get_mut(&mut self, id: &UniformId) -> Option<&mut V> {
        let place = self.get_index_of(id)?;
        Some(&mut self.entries[place].1)
    }

    pub fn contains_key(&self, id: &UniformId) -> bool {
        self.get_index_of(id).is_some()
    }

    /// Gives `id` a value, at the place it has if it has one. Returns the value it had.
    pub fn insert(&mut self, id: UniformId, value: V) -> Option<V> {
        if let Some(place) = self.get_index_of(&id) {
            return Some(std::mem::replace(&mut self.entries[place].1, value));
        }
        if self.places.len() <= id.index() {
            self.places.resize(id.index() + 1, NONE);
        }
        self.places[id.index()] = self.entries.len() as u32;
        self.entries.push((id, value));
        None
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&UniformId, &V)> {
        self.entries.iter().map(|(id, value)| (id, value))
    }

    pub fn values(&self) -> impl ExactSizeIterator<Item = &V> {
        self.entries.iter().map(|(_, value)| value)
    }

    /// The entries, in the order they were given.
    pub fn into_entries(self) -> Vec<(UniformId, V)> {
        self.entries
    }
}

#[cfg(test)]
mod table_tests {
    use super::*;

    fn ids(count: usize) -> Vec<UniformId> {
        let names = UniformNames::new();
        (0..count).map(|n| names.intern(&format!("u{n}"))).collect()
    }

    #[test]
    fn entries_keep_the_order_they_were_given_in() {
        let ids = ids(4);
        let mut table = UniformTable::default();
        for (value, id) in [(1, 2), (2, 0), (3, 3)] {
            assert_eq!(table.insert(ids[id], value), None);
        }
        let seen: Vec<_> = table.iter().map(|(id, v)| (id.index(), *v)).collect();
        assert_eq!(seen, [(2, 1), (0, 2), (3, 3)]);
        assert_eq!(table.get_index_of(&ids[0]), Some(1));
        assert_eq!(table.get_index(2).map(|(id, _)| *id), Some(ids[3]));
        assert_eq!(table.get(&ids[1]), None);
    }

    #[test]
    fn giving_a_number_again_keeps_its_place_and_takes_the_value() {
        let ids = ids(3);
        let mut table = UniformTable::default();
        table.insert(ids[1], "a");
        table.insert(ids[0], "b");
        assert_eq!(table.insert(ids[1], "c"), Some("a"));
        assert_eq!(table.len(), 2);
        assert_eq!(table.get_index_of(&ids[1]), Some(0));
        assert_eq!(table.get(&ids[1]), Some(&"c"));
        *table.get_mut(&ids[0]).expect("held") = "d";
        assert_eq!(table.into_entries(), [(ids[1], "c"), (ids[0], "d")]);
    }

    #[test]
    fn a_number_past_the_end_is_absent_and_can_be_given() {
        let ids = ids(40);
        let mut table = UniformTable::with_numbers(2);
        assert!(!table.contains_key(&ids[39]));
        assert_eq!(table.get_index_of(&ids[39]), None);
        table.insert(ids[39], 7);
        assert_eq!(table.get(&ids[39]), Some(&7));
        assert!(!table.contains_key(&ids[38]));
        assert_eq!(table.get_index_of(&ids[39]), Some(0));
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Rc<UniformNames>>> = const { RefCell::new(None) };
}

/// Makes `names` the table `UniformId`s are written and read by while it lives, for the
/// serialising and parsing of a frame program.
pub(crate) struct Writing(Option<Rc<UniformNames>>);

impl Writing {
    pub(crate) fn with(names: &Rc<UniformNames>) -> Self {
        Self(CURRENT.with(|c| c.borrow_mut().replace(names.clone())))
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        CURRENT.with(|c| *c.borrow_mut() = self.0.take());
    }
}

/// The table being written or read, if a frame program is.
pub(crate) fn current() -> Option<Rc<UniformNames>> {
    CURRENT.with(|c| c.borrow().clone())
}
