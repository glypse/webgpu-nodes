//! The `.wgn` files of a project, analysed together. A group in one file may call the
//! groups of the others, so each file is analysed with the entries of the rest, and
//! definitions, references, hovers and renames of a group cross files. Files are keyed
//! by the path (or URI) the transport gives; the core never reads the disk.

use std::collections::{BTreeMap, BTreeSet};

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
    /// re-analyses the files that call a group `path` defines or defined. Returns every
    /// path whose analysis was redone, `path` first.
    pub fn set(&mut self, path: &str, text: &str) -> Vec<String> {
        let before = self.group_ids(path);
        let earlier = self.entries_except(path);
        self.files
            .insert(path.to_owned(), Analysis::analyze(text, &earlier));
        let mut changed = vec![path.to_owned()];
        let touched: BTreeSet<String> = before.union(&self.group_ids(path)).cloned().collect();
        changed.extend(self.refresh_callers(path, &touched));
        changed
    }

    /// Drops the file at `path`, and re-analyses the files that called its groups.
    pub fn remove(&mut self, path: &str) -> Vec<String> {
        let touched = self.group_ids(path);
        self.files.remove(path);
        self.refresh_callers(path, &touched)
    }

    /// The groups `path` defines, by id.
    fn group_ids(&self, path: &str) -> BTreeSet<String> {
        self.files
            .get(path)
            .map(|analysis| {
                analysis
                    .symbols()
                    .defs
                    .iter()
                    .filter(|d| d.kind == DefKind::Group)
                    .map(|d| d.name.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Every group in the workspace, as its file and kebab-case id.
    pub fn groups(&self) -> Vec<(String, String)> {
        self.files
            .iter()
            .flat_map(|(path, analysis)| {
                analysis
                    .symbols()
                    .defs
                    .iter()
                    .filter(|d| d.kind == DefKind::Group)
                    .map(move |d| (path.clone(), d.name.clone()))
            })
            .collect()
    }

    /// The entries of every file but `path`, in path order.
    fn entries_except(&self, path: &str) -> Vec<GroupEntry> {
        self.files
            .iter()
            .filter(|(other, _)| other.as_str() != path)
            .flat_map(|(_, analysis)| analysis.entries().iter().cloned())
            .collect()
    }

    /// Re-analyses each file, other than `source`, that calls one of `groups` from another file.
    fn refresh_callers(&mut self, source: &str, groups: &BTreeSet<String>) -> Vec<String> {
        let callers: Vec<String> = self
            .files
            .iter()
            .filter(|(path, _)| path.as_str() != source)
            .filter(|(_, analysis)| {
                analysis.symbols().refs.iter().any(|r| match &r.target {
                    Some(Target::Group(id)) => groups.contains(id),
                    _ => false,
                })
            })
            .map(|(path, _)| path.clone())
            .collect();
        let mut changed = Vec::new();
        for path in callers {
            let text = self.files[&path].text().to_owned();
            let earlier = self.entries_except(&path);
            self.files
                .insert(path.clone(), Analysis::analyze(&text, &earlier));
            changed.push(path);
        }
        changed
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
            Target::Group(id) => self.group_definition(&id),
            Target::Node(_) => None,
        }
    }

    fn group_definition(&self, id: &str) -> Option<Location> {
        self.files.iter().find_map(|(path, analysis)| {
            analysis
                .symbols()
                .defs
                .iter()
                .find(|d| d.kind == DefKind::Group && d.name == id)
                .map(|d| Location {
                    path: path.clone(),
                    span: d.span,
                })
        })
    }

    /// Hover at `pos` in `path`. A call to a group shows the group's signature from
    /// whichever file defines it; anything else is the file's own hover.
    pub fn hover(&self, path: &str, pos: Pos) -> Option<Hover> {
        let analysis = self.files.get(path)?;
        if let Some((span, Target::Group(id))) = analysis.target_at(pos) {
            let text = self.files.values().find_map(|a| a.describe_group(&id))?;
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
                let id = analysis.symbols().defs[index].name.clone();
                self.group_references(&id, include_declaration)
            }
            Target::Group(id) => self.group_references(&id, include_declaration),
            Target::Node(_) => Vec::new(),
        }
    }

    fn group_references(&self, id: &str, include_declaration: bool) -> Vec<Location> {
        let mut found = Vec::new();
        for (other, analysis) in &self.files {
            for reference in &analysis.symbols().refs {
                if reference.kind == RefKind::Call
                    && reference.target == Some(Target::Group(id.to_owned()))
                {
                    found.push(Location {
                        path: other.clone(),
                        span: reference.span,
                    });
                }
            }
            if include_declaration {
                for def in &analysis.symbols().defs {
                    if def.kind == DefKind::Group && def.name == id {
                        found.push(Location {
                            path: other.clone(),
                            span: def.span,
                        });
                    }
                }
            }
        }
        found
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
        let group = match analysis.target_at(pos) {
            Some((_, Target::Group(id))) => id,
            Some((_, Target::Def(index)))
                if analysis.symbols().defs[index].kind == DefKind::Group =>
            {
                analysis.symbols().defs[index].name.clone()
            }
            _ => {
                let edits = analysis.rename(pos, new_name)?;
                return Ok(BTreeMap::from([(path.to_owned(), edits)]));
            }
        };
        self.rename_group(&group, new_name)
    }

    fn rename_group(
        &self,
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
        let call = names::snake(new);
        let mut out: BTreeMap<String, Vec<TextEdit>> = BTreeMap::new();
        for (path, analysis) in &self.files {
            let mut edits = Vec::new();
            for def in &analysis.symbols().defs {
                if def.kind == DefKind::Group && def.name == old {
                    edits.push(TextEdit::replacing(def.span, new));
                }
            }
            for reference in &analysis.symbols().refs {
                if reference.kind == RefKind::Call
                    && reference.target == Some(Target::Group(old.to_owned()))
                {
                    edits.push(TextEdit::replacing(reference.span, call.clone()));
                }
            }
            if !edits.is_empty() {
                out.insert(path.clone(), edits);
            }
        }
        Ok(out)
    }

    fn group_ids_contain(&self, id: &str) -> bool {
        self.files.values().any(|analysis| {
            analysis
                .symbols()
                .defs
                .iter()
                .any(|d| d.kind == DefKind::Group && d.name == id)
        })
    }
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
