//! The `.wgn` files of a project, analysed together. A group in one file may call the
//! groups of the others, so each file is analysed with the entries of the rest, and
//! definitions, references, hovers and renames of a group cross files. Files are keyed
//! by the path (or URI) the transport gives; the core never reads the disk.
//!
//! An entry names the groups it calls by a ref that hashes them, so a file is analysed
//! after the files it calls, and again whenever one of their entries changes.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};

use shader_graph::graph::GroupEntry;
use shader_graph::nodes::registered;

use crate::analysis::{Analysis, DefKind, Hover, RefKind, RenameError, Target};
use crate::ast::{Pos, Span};
use crate::error::TextEdit;
use crate::lower::names;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    pub path: String,
    pub span: Span,
}

#[derive(Debug, Default)]
pub struct Workspace {
    files: BTreeMap<String, Analysis>,
}

impl Workspace {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn analysis(&self, path: &str) -> Option<&Analysis> {
        self.files.get(path)
    }

    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }

    /// Analyses `text` as the file at `path`, replacing any earlier text there, and
    /// re-analyses the files it changes. Returns every path whose analysis was redone.
    pub fn set(&mut self, path: &str, text: &str) -> Vec<String> {
        self.load([(path.to_owned(), text.to_owned())])
    }

    /// As `set`, for several files at once.
    pub fn load(&mut self, files: impl IntoIterator<Item = (String, String)>) -> Vec<String> {
        let mut touched = BTreeSet::new();
        let mut stale = BTreeSet::new();
        for (path, text) in files {
            touched.extend(self.group_ids(&path));
            self.files.insert(path.clone(), Analysis::unbuilt(&text));
            touched.extend(self.group_ids(&path));
            stale.insert(path);
        }
        self.refresh(stale, &touched)
    }

    /// Drops the file at `path`, and re-analyses the files that called its groups.
    pub fn remove(&mut self, path: &str) -> Vec<String> {
        let touched = self.group_ids(path);
        self.files.remove(path);
        self.refresh(BTreeSet::new(), &touched)
    }

    /// Analyses the `stale` files, those calling a group of `touched` (whose definition
    /// may be another one now), and every file calling one whose entries change.
    fn refresh(&mut self, mut stale: BTreeSet<String>, touched: &BTreeSet<String>) -> Vec<String> {
        for (path, analysis) in &self.files {
            if calls_of(analysis).any(|call| touched.iter().any(|id| names::calls(call, id))) {
                stale.insert(path.clone());
            }
        }
        let callees: BTreeMap<String, Callees> = self
            .files
            .keys()
            .map(|path| (path.clone(), self.callees(path)))
            .collect();
        let mut changed = BTreeSet::new();
        let mut redone = Vec::new();
        for path in callees_first(&callees) {
            if !stale.contains(&path) && callees[&path].files.is_disjoint(&changed) {
                continue;
            }
            let earlier = self.earlier(&path, &callees);
            let text = self.files[&path].text().to_owned();
            // One file the compiler panics on mustn't lose the analysis of the others.
            let analysis = catch_unwind(AssertUnwindSafe(|| Analysis::analyze(&text, &earlier)))
                .unwrap_or_else(|_| Analysis::unbuilt(&text));
            if self.files[&path].entries() != analysis.entries() {
                changed.insert(path.clone());
            }
            self.files.insert(path.clone(), analysis);
            redone.push(path);
        }
        redone
    }

    /// The files `path` calls groups of.
    fn callees(&self, path: &str) -> Callees {
        let mut found = Callees::default();
        for call in calls_of(&self.files[path]) {
            match self.resolve(path, call) {
                Some((file, _)) if file == path => {}
                Some((file, _)) => {
                    found.files.insert(file.to_owned());
                }
                None => found.unresolved = true,
            }
        }
        found
    }

    /// The entries `path` is analysed with: those of the files it calls, then of the
    /// files they call in turn.
    fn earlier(&self, path: &str, callees: &BTreeMap<String, Callees>) -> Vec<GroupEntry> {
        let mut files: Vec<&str> = callees[path].files.iter().map(String::as_str).collect();
        let mut next = 0;
        while let Some(file) = files.get(next).copied() {
            next += 1;
            for callee in &callees[file].files {
                if callee != path && !files.contains(&callee.as_str()) {
                    files.push(callee);
                }
            }
        }
        // A name that resolves to nothing is compared with every group, for a near miss.
        if callees[path].unresolved {
            for other in self.files.keys() {
                if other != path && !files.contains(&other.as_str()) {
                    files.push(other);
                }
            }
        }
        files
            .iter()
            .flat_map(|file| self.files[*file].entries().iter().cloned())
            .collect()
    }

    /// The file and id of the group a call in `path` names. Where several files define
    /// it, the one nearest `path` in the folders does.
    fn resolve(&self, path: &str, call: &str) -> Option<(&str, &str)> {
        self.files
            .iter()
            .flat_map(|(file, analysis)| group_defs(analysis).map(move |id| (file.as_str(), id)))
            .filter(|(_, id)| names::calls(call, id))
            .min_by_key(|(file, _)| (*file != path, std::cmp::Reverse(shared_folders(path, file))))
    }

    /// The groups `path` defines, by id.
    fn group_ids(&self, path: &str) -> BTreeSet<String> {
        self.files
            .get(path)
            .map(|analysis| group_defs(analysis).map(str::to_owned).collect())
            .unwrap_or_default()
    }

    /// Every group in the workspace, as its file and kebab-case id.
    pub fn groups(&self) -> Vec<(String, String)> {
        self.files
            .iter()
            .flat_map(|(path, analysis)| {
                group_defs(analysis).map(move |id| (path.clone(), id.to_owned()))
            })
            .collect()
    }

    /// The definition of the name at `pos` in `path`: a binding of the file, or the
    /// group the name calls, in whichever file defines it.
    pub fn definition(&self, path: &str, pos: Pos) -> Option<Location> {
        let analysis = self.files.get(path)?;
        let (_, target) = analysis.target_at(pos)?;
        match target {
            Target::Def(index) => Some(Location {
                path: path.to_owned(),
                span: analysis.symbols().defs[index].span,
            }),
            Target::Group(call) => {
                let (file, id) = self.resolve(path, &call)?;
                self.group_definition(file, id)
            }
            Target::Node(_) => None,
        }
    }

    fn group_definition(&self, path: &str, id: &str) -> Option<Location> {
        self.files[path]
            .symbols()
            .defs
            .iter()
            .find(|d| d.kind == DefKind::Group && d.name == id)
            .map(|d| Location {
                path: path.to_owned(),
                span: d.span,
            })
    }

    /// Hover at `pos` in `path`. A call to a group shows the group's signature from
    /// whichever file defines it; anything else is the file's own hover.
    pub fn hover(&self, path: &str, pos: Pos) -> Option<Hover> {
        let analysis = self.files.get(path)?;
        if let Some((span, Target::Group(call))) = analysis.target_at(pos) {
            let (file, id) = self.resolve(path, &call)?;
            let text = self.files[file].describe_group(id)?;
            return Some(Hover { span, text });
        }
        analysis.hover(pos)
    }

    /// The references to the name at `pos`, in every file that uses it. A binding
    /// stays in its file; a group is used across the workspace.
    pub fn references(&self, path: &str, pos: Pos, include_declaration: bool) -> Vec<Location> {
        let Some(analysis) = self.files.get(path) else {
            return Vec::new();
        };
        let Some((_, target)) = analysis.target_at(pos) else {
            return Vec::new();
        };
        match target {
            Target::Def(index) if analysis.symbols().defs[index].kind != DefKind::Group => analysis
                .references_to(index, include_declaration)
                .into_iter()
                .map(|span| Location {
                    path: path.to_owned(),
                    span,
                })
                .collect(),
            Target::Def(index) => {
                let id = &analysis.symbols().defs[index].name;
                self.group_references(path, id, include_declaration)
            }
            Target::Group(call) => match self.resolve(path, &call) {
                Some((file, id)) => self.group_references(file, id, include_declaration),
                None => Vec::new(),
            },
            Target::Node(_) => Vec::new(),
        }
    }

    /// The uses of the group `id` that `path` defines.
    fn group_references(&self, path: &str, id: &str, include_declaration: bool) -> Vec<Location> {
        let mut found = Vec::new();
        for (other, analysis) in &self.files {
            found.extend(
                self.calls_to(other, analysis, (path, id))
                    .map(|(span, _)| Location {
                        path: other.clone(),
                        span,
                    }),
            );
            if include_declaration && other == path {
                found.extend(self.group_definition(path, id));
            }
        }
        found
    }

    /// The calls in the file `other` that name `group`, a file and id: each call's span and name.
    fn calls_to<'a>(
        &'a self,
        other: &'a str,
        analysis: &'a Analysis,
        group: (&'a str, &'a str),
    ) -> impl Iterator<Item = (Span, &'a str)> {
        analysis
            .symbols()
            .refs
            .iter()
            .filter_map(move |r| match &r.target {
                Some(Target::Group(call))
                    if r.kind == RefKind::Call
                        && names::calls(call, group.1)
                        && self.resolve(other, call) == Some(group) =>
                {
                    Some((r.span, call.as_str()))
                }
                _ => None,
            })
    }

    /// The span a rename at `pos` in `path` would change: a binding's name, or a group's
    /// id where the cursor is on its definition or a call to it.
    pub fn prepare_rename(&self, path: &str, pos: Pos) -> Result<Span, RenameError> {
        let analysis = self
            .files
            .get(path)
            .ok_or_else(|| RenameError::NotRenameable(String::new()))?;
        match analysis.target_at(pos) {
            Some((span, Target::Group(_))) => Ok(span),
            Some((span, Target::Def(index)))
                if analysis.symbols().defs[index].kind == DefKind::Group =>
            {
                Ok(span)
            }
            _ => analysis.rename_target(pos),
        }
    }

    /// The edits renaming the name at `pos` in `path`, by file. A binding's rename stays
    /// in its file; renaming a group changes its definition and every call to it.
    pub fn rename(
        &self,
        path: &str,
        pos: Pos,
        new_name: &str,
    ) -> Result<BTreeMap<String, Vec<TextEdit>>, RenameError> {
        let analysis = self
            .files
            .get(path)
            .ok_or_else(|| RenameError::NotRenameable(String::new()))?;
        let (file, id) = match analysis.target_at(pos) {
            Some((_, Target::Group(call))) => self
                .resolve(path, &call)
                .ok_or(RenameError::NotRenameable(String::new()))?,
            Some((_, Target::Def(index)))
                if analysis.symbols().defs[index].kind == DefKind::Group =>
            {
                (path, analysis.symbols().defs[index].name.as_str())
            }
            _ => {
                let edits = analysis.rename(pos, new_name)?;
                return Ok(BTreeMap::from([(path.to_owned(), edits)]));
            }
        };
        self.rename_group(file, id, new_name)
    }

    fn rename_group(
        &self,
        file: &str,
        old: &str,
        new: &str,
    ) -> Result<BTreeMap<String, Vec<TextEdit>>, RenameError> {
        if !is_group_id(new) {
            return Err(RenameError::InvalidName(format!(
                "\"{new}\" isn't a group id; write it in kebab case, such as `my-luma`"
            )));
        }
        if new == old {
            return Ok(BTreeMap::new());
        }
        if self.group_ids_contain(new) || registered(new).is_some() {
            return Err(RenameError::InvalidName(format!(
                "\"{new}\" is already a group or a node type; choose another id"
            )));
        }
        let mut out: BTreeMap<String, Vec<TextEdit>> = BTreeMap::new();
        for (path, analysis) in &self.files {
            let mut edits = Vec::new();
            if path == file {
                edits.extend(
                    self.group_definition(file, old)
                        .map(|found| TextEdit::replacing(found.span, new)),
                );
            }
            for (span, call) in self.calls_to(path, analysis, (file, old)) {
                // A call without the library prefix stays without it.
                let name = match new.strip_prefix("std-") {
                    Some(short) if call != old => short,
                    _ => new,
                };
                edits.push(TextEdit::replacing(span, names::snake(name)));
            }
            if !edits.is_empty() {
                out.insert(path.clone(), edits);
            }
        }
        Ok(out)
    }

    fn group_ids_contain(&self, id: &str) -> bool {
        self.files
            .values()
            .any(|analysis| group_defs(analysis).any(|other| other == id))
    }
}

#[derive(Default)]
struct Callees {
    files: BTreeSet<String>,
    /// Whether a call names no group of the workspace.
    unresolved: bool,
}

/// The ids of the groups a file defines.
fn group_defs(analysis: &Analysis) -> impl Iterator<Item = &str> {
    let defs = analysis.symbols().defs.iter();
    defs.filter(|d| d.kind == DefKind::Group)
        .map(|d| d.name.as_str())
}

/// The groups a file calls, in kebab case, as the calls spell them.
fn calls_of(analysis: &Analysis) -> impl Iterator<Item = &str> {
    let refs = analysis.symbols().refs.iter();
    refs.filter_map(|r| match &r.target {
        Some(Target::Group(call)) => Some(call.as_str()),
        _ => None,
    })
}

/// How many leading folders two paths share.
fn shared_folders(a: &str, b: &str) -> usize {
    let folders = |path: &str| path.matches('/').count();
    a.split('/')
        .zip(b.split('/'))
        .take(folders(a).min(folders(b)))
        .take_while(|(a, b)| a == b)
        .count()
}

/// Every file, each after the files it calls. Files that call each other have no such
/// order, so one of them comes first and its call fails.
fn callees_first(callees: &BTreeMap<String, Callees>) -> Vec<String> {
    fn visit<'a>(
        path: &'a str,
        callees: &'a BTreeMap<String, Callees>,
        seen: &mut BTreeSet<&'a str>,
        order: &mut Vec<String>,
    ) {
        if !seen.insert(path) {
            return;
        }
        for callee in &callees[path].files {
            visit(callee, callees, seen, order);
        }
        order.push(path.to_owned());
    }
    let mut seen = BTreeSet::new();
    let mut order = Vec::new();
    for path in callees.keys() {
        visit(path, callees, &mut seen, &mut order);
    }
    order
}

/// A group id: lower-case letters and digits, with single dashes between them.
fn is_group_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && !id.ends_with('-')
        && !id.contains("--")
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
