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
