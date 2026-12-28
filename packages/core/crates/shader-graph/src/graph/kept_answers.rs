//! The answers the editor asks after every edit that an edit seldom changes: the links a group
//! lacks the sockets of (`unavailableLinks`) and the inputs each node hides (`hiddenInputs`).
//! Each is kept with the analysis revision it was found at. An edit that touched nothing but
//! nodes of the root with no links leaves what the others answer as it was (what a node answers
//! reads its links and what is upstream of it, and the documents it calls), so the answer is the
//! one kept, or the one kept with those nodes answered again.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use super::query_results::ById;
use super::{GraphModel, ROOT_ID};

/// The most paths' answers kept, as many as are asked after an edit.
const PATHS_KEPT: usize = 16;

/// What an answer was found at: the analysis revision, and the root it was a document of (a root
/// made again has no touched nodes to tell).
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    analysis: u64,
    root: u64,
}

type Kept<T> = RefCell<Vec<(Vec<String>, Stamp, Rc<T>)>>;

/// The answers last found, by path.
#[derive(Default)]
pub struct KeptAnswers {
    unavailable: Kept<BTreeSet<String>>,
    hidden: Kept<ById<BTreeSet<String>>>,
    /// How many links and nodes the last answers were found for: unavailable links, hidden inputs.
    work: Cell<(usize, usize)>,
}

impl Clone for KeptAnswers {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl GraphModel {
    fn analysis_stamp(&self) -> Stamp {
        Stamp {
            analysis: self.project.analysis_revision(),
            root: self.project.doc_stamp(ROOT_ID).map_or(0, |(born, _)| born),
        }
    }

    /// The nodes an edit since `before` touched, for the document at `path`, when it touched
    /// nothing but nodes with no links, none of those the path goes through.
    fn unlinked_since(&self, before: Stamp, path: &[String]) -> Option<Vec<String>> {
        let now = self.analysis_stamp();
        if before.root != now.root {
            return None;
        }
        let touched = self.project.unlinked_nodes_touched_since(before.analysis)?;
        (!touched.iter().any(|id| path.contains(id))).then_some(touched)
    }

    /// How many links and nodes the last `unavailable_links_kept` and `hidden_inputs_kept`
    /// found the answers for.
    pub fn kept_answers_work(&self) -> (usize, usize) {
        self.kept.work.get()
    }

    /// `unavailable_links` of the document at `path`, kept while an edit leaves it as it was.
    pub(crate) fn unavailable_links_kept(&self, path: &[String]) -> Rc<BTreeSet<String>> {
        let now = self.analysis_stamp();
        let held = self
            .kept
            .unavailable
            .borrow()
            .iter()
            .find(|(key, ..)| key == path)
            .map(|(_, stamp, answer)| (*stamp, answer.clone()));
        let find = || {
            let doc_ref = self.definition_ref_at(path);
            let links: BTreeSet<String> =
                self.unavailable_links(&doc_ref, path).into_iter().collect();
            links
        };
        let answer = match held {
            Some((stamp, answer)) if stamp == now || self.unlinked_since(stamp, path).is_some() => {
                self.kept.work.set((0, self.kept.work.get().1));
                #[cfg(debug_assertions)]
                assert_eq!(*answer, find(), "unavailable links kept over an edit");
                answer
            }
            _ => {
                let answer = Rc::new(find());
                let edges = self.document_at(path).edges().len();
                self.kept.work.set((edges, self.kept.work.get().1));
                answer
            }
        };
        let mut all = self.kept.unavailable.borrow_mut();
        all.retain(|(key, ..)| key != path);
        all.push((path.to_vec(), now, answer.clone()));
        if all.len() > PATHS_KEPT {
            all.remove(0);
        }
        answer
    }

    /// `hidden_inputs_by_node` of the document at `path`, kept while an edit leaves it as it was,
    /// and answered for the nodes alone that an edit of nodes with no links touched.
    pub(crate) fn hidden_inputs_kept(&self, path: &[String]) -> Rc<ById<BTreeSet<String>>> {
        let now = self.analysis_stamp();
        let held = self
            .kept
            .hidden
            .borrow()
            .iter()
            .find(|(key, ..)| key == path)
            .map(|(_, stamp, answer)| (*stamp, answer.clone()));
        let find_all = || self.hidden_inputs_by_node(path);
        let (answer, work) = match held {
            Some((stamp, answer)) if stamp == now => (answer, 0),
            Some((stamp, answer)) if self.unlinked_since(stamp, path).is_some() => {
                let touched = self.unlinked_since(stamp, path).unwrap_or_default();
                let mut out = (*answer).clone();
                let doc = self.document_at(path);
                for id in &touched {
                    out.shift_remove(id);
                    if doc.has_node(id) {
                        let hidden = self.hidden_inputs_at(id, path);
                        if !hidden.is_empty() {
                            out.insert(id.clone(), hidden.into_iter().collect());
                        }
                    }
                }
                #[cfg(debug_assertions)]
                {
                    let fresh = find_all();
                    let sorted = |map: &ById<BTreeSet<String>>| {
                        map.iter()
                            .map(|(id, set)| (id.clone(), set.clone()))
                            .collect::<std::collections::BTreeMap<_, _>>()
                    };
                    assert_eq!(
                        sorted(&out),
                        sorted(&fresh),
                        "hidden inputs kept over an edit of {touched:?}"
                    );
                }
                (Rc::new(out), touched.len())
            }
            _ => (Rc::new(find_all()), self.document_at(path).nodes().len()),
        };
        self.kept.work.set((self.kept.work.get().0, work));
        let mut all = self.kept.hidden.borrow_mut();
        all.retain(|(key, ..)| key != path);
        all.push((path.to_vec(), now, answer.clone()));
        if all.len() > PATHS_KEPT {
            all.remove(0);
        }
        answer
    }
}
