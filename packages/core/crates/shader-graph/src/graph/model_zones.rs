//! Editing zones and Index Switches.

use rustc_hash::FxHashSet;
use std::collections::BTreeMap;

use super::model::GraphModel;
use super::{Connection, GraphEdge, GraphNode, Point};
use crate::nodes::{INDEX_SWITCH, clamp_cases};
use crate::passes::{
    ItemSizeMode, TextureFormat, default_size_values, item_size_handles, item_size_input_ids,
};
use crate::types::{HandleType, NodeData, WgslType, ZoneItem};
use crate::zones::{
    COMPUTE_INPUT, COMPUTE_OUTPUT, DEFAULT_ITERATIONS, DEFAULT_MAX_ITERATIONS, DELTA_TIME_HANDLE,
    DOMAIN_SETTING, ITERATION_HANDLE, ITERATIONS_HANDLE, MAX_ITERATIONS, NEW_ITEM_HANDLE,
    REPEAT_INPUT, SKIP_HANDLE, TEXELS_PER_WORKGROUP, TEXELS_SETTING, WORKGROUP_SETTING,
    WORKGROUP_SIZES, ZoneKind, carries_item, has_texture_items, inferred_item_family,
    is_zone_input, paired_output_id, parse_size_setting, size_node_of, zone_items, zone_kind_of,
};

/// The workgroup size a new compute zone starts with, as its settings give it.
const DEFAULT_WORKGROUP: &str = "8x8";

/// Distance between a new zone's input and output nodes.
const ZONE_SPACING: f64 = 450.0;

pub struct ZoneNodes {
    pub input: GraphNode,
    pub output: GraphNode,
    pub kind: ZoneKind,
}

impl GraphModel {
    /// Add a new zone (paired input/output nodes) to the active document,
    /// with one inferred state item passed straight through. Returns its
    /// input's id, or `None` if the document is locked.
    pub fn create_zone(&mut self, kind: ZoneKind, position: Point) -> Option<String> {
        if self.is_locked() {
            return None;
        }
        if kind == ZoneKind::Compute {
            return Some(self.create_compute_zone(position));
        }
        let (input_id, output_id) = (self.next_id(), self.next_id());
        let item = ZoneItem::new(self.next_id(), "Value", HandleType::inferred());
        let (input_type, output_type) = kind.boundaries();
        let counted = kind != ZoneKind::Simulation;
        let mut input_data = NodeData {
            paired_output: Some(output_id.clone()),
            ..Default::default()
        };
        if counted {
            input_data
                .values
                .insert(ITERATIONS_HANDLE.to_owned(), DEFAULT_ITERATIONS.into());
        }
        if kind == ZoneKind::Repeat {
            input_data.max_iterations = Some(DEFAULT_MAX_ITERATIONS);
        }
        input_data.values.insert(item.id.clone(), 0.0.into());
        let mut output_data = NodeData::default();
        if kind == ZoneKind::Simulation {
            output_data
                .values
                .insert(SKIP_HANDLE.to_owned(), false.into());
        }
        output_data.items = Some(vec![item.clone()]);
        let mut input = GraphNode::new(self.next_id(), input_type, position);
        input.id = input_id.clone();
        input.data = input_data;
        let mut output = GraphNode::new(
            self.next_id(),
            output_type,
            Point::new(position.x + ZONE_SPACING, position.y),
        );
        output.id = output_id.clone();
        output.data = output_data;
        let passthrough = GraphEdge {
            id: self.next_id(),
            source: input_id.clone(),
            source_handle: item.id.clone(),
            target: output_id,
            target_handle: item.id,
        };
        let key = self.active_definition_ref();
        let doc = self.project.definitions.get_mut(&key)?;
        doc.add_nodes([input, output]);
        doc.add_edge(passthrough);
        self.changed();
        Some(input_id)
    }

    /// A compute zone: its output holds one texture item, written by the dispatch,
    /// and its input gives the invocation's texel. Unlike the other zones there's
    /// no item passing through, as the items are textures.
    fn create_compute_zone(&mut self, position: Point) -> String {
        let (input_id, output_id) = (self.next_id(), self.next_id());
        let item = ZoneItem::new(self.next_id(), "Texture", HandleType::inferred());
        let input = GraphNode::new(input_id.clone(), COMPUTE_INPUT, position);
        let mut input = input;
        input.data = NodeData {
            paired_output: Some(output_id.clone()),
            ..Default::default()
        };
        let mut output = GraphNode::new(
            output_id.clone(),
            COMPUTE_OUTPUT,
            Point::new(position.x + ZONE_SPACING, position.y),
        );
        output.data = NodeData {
            items: Some(vec![item]),
            settings: BTreeMap::from([
                (WORKGROUP_SETTING.to_owned(), DEFAULT_WORKGROUP.to_owned()),
                (TEXELS_SETTING.to_owned(), DEFAULT_WORKGROUP.to_owned()),
            ]),
            ..Default::default()
        };
        let key = self.active_definition_ref();
        if let Some(doc) = self.project.definitions.get_mut(&key) {
            doc.add_nodes([input, output]);
        }
        self.changed();
        input_id
    }

    /// Sets a setting of a compute zone's output node, refusing a value the dispatch
    /// can't run, with the reason. Other nodes' settings are set as `set_setting` sets them.
    pub fn set_compute_setting(
        &mut self,
        output_id: &str,
        key: &str,
        value: &str,
    ) -> Result<(), String> {
        let doc = self.active_document();
        let zone_input = doc
            .nodes()
            .iter()
            .find(|n| paired_output_id(n) == Some(output_id))
            .map(|n| n.id.clone());
        let Some(zone_input) = zone_input else {
            return Err("it isn't a compute zone's output".to_owned());
        };
        let label_of = |options: &[(&str, &str)], v: &str| {
            options
                .iter()
                .find(|(option, _)| *option == v)
                .map(|(_, label)| (*label).to_owned())
        };
        match key {
            WORKGROUP_SETTING => {
                if label_of(&WORKGROUP_SIZES, value).is_none() {
                    return Err(format!("\"{value}\" isn't a workgroup size"));
                }
            }
            TEXELS_SETTING => {
                if label_of(&TEXELS_PER_WORKGROUP, value).is_none() {
                    return Err(format!("\"{value}\" isn't a texel count"));
                }
            }
            DOMAIN_SETTING => {
                if !self
                    .zone_items_of(&zone_input)
                    .iter()
                    .any(|i| i.id == value)
                {
                    return Err(format!("\"{value}\" isn't an item of the zone"));
                }
            }
            _ => return Err(format!("\"{key}\" isn't a setting of a compute zone")),
        }
        let mut settings = self
            .active_document()
            .node(output_id)
            .map(|n| n.data.settings.clone())
            .unwrap_or_default();
        settings.insert(key.to_owned(), value.to_owned());
        let workgroup_value = settings
            .get(WORKGROUP_SETTING)
            .map_or("8x8", String::as_str);
        let workgroup = parse_size_setting(workgroup_value);
        let texels_value = settings
            .get(TEXELS_SETTING)
            .map_or(workgroup_value, String::as_str);
        let texels = parse_size_setting(texels_value);
        if texels[0] > workgroup[0] || texels[1] > workgroup[1] {
            let texels_label = label_of(&TEXELS_PER_WORKGROUP, texels_value).unwrap_or_default();
            let workgroup_label = label_of(&WORKGROUP_SIZES, workgroup_value).unwrap_or_default();
            return Err(format!(
                "Texels per workgroup ({texels_label}) can't be more than the workgroup ({workgroup_label}): lower the texels first"
            ));
        }
        self.set_setting(output_id, key, value);
        Ok(())
    }

    /// The paired nodes of a zone of the active document, by its input's id.
    pub fn zone_nodes(&self, zone_id: &str) -> Option<ZoneNodes> {
        let doc = self.active_document();
        let input = doc.node(zone_id)?;
        let output = doc.node(paired_output_id(input)?)?;
        let kind = zone_kind_of(&input.node_type)?;
        (is_zone_input(&input.node_type) && output.node_type == kind.boundaries().1).then(|| {
            ZoneNodes {
                input: input.clone(),
                output: output.clone(),
                kind,
            }
        })
    }

    pub fn zone_items_of(&self, zone_id: &str) -> Vec<ZoneItem> {
        zone_items(self.zone_nodes(zone_id).as_ref().map(|z| &z.output))
    }

    /// Write a zone's item list (on its output node), dropping links to
    /// items that no longer exist or no longer fit their type.
    fn set_zone_items(&mut self, zone_id: &str, items: Vec<ZoneItem>) {
        let Some(zone) = self.zone_nodes(zone_id) else {
            return;
        };
        if self.is_locked() || !items.iter().all(|i| carries_item(Some(zone.kind), i)) {
            return;
        }
        let key = self.active_definition_ref();
        let ids: FxHashSet<&str> = items.iter().map(|i| i.id.as_str()).collect();
        let sizes = item_size_input_ids(&items);
        let size_node = size_node_of(zone.kind, &zone.input.id, &zone.output.id).clone();
        let boundary = [zone.input.id.clone(), zone.output.id.clone()];
        let fixed = [
            ITERATIONS_HANDLE,
            ITERATION_HANDLE,
            DELTA_TIME_HANDLE,
            SKIP_HANDLE,
        ];
        // A removed item's initial value goes with it.
        let removed: Vec<String> = self
            .zone_items_of(zone_id)
            .into_iter()
            .map(|i| i.id)
            .filter(|id| !ids.contains(id.as_str()))
            .collect();
        {
            let Some(doc) = self.project.definitions.get_mut(&key) else {
                return;
            };
            doc.edit_node(&zone.output.id, |node| {
                node.data.items = Some(items.clone())
            });
            doc.edit_node(&zone.input.id, |node| {
                node.data
                    .values
                    .retain(|handle, _| !removed.contains(handle))
            });
            doc.retain_edges(|e| {
                let bad_target = boundary.contains(&e.target)
                    && !fixed.contains(&e.target_handle.as_str())
                    && !ids.contains(e.target_handle.as_str())
                    && !(e.target == size_node && sizes.contains(&e.target_handle));
                let bad_source = boundary.contains(&e.source)
                    && !fixed.contains(&e.source_handle.as_str())
                    && !ids.contains(e.source_handle.as_str());
                !(bad_target || bad_source)
            });
        }
        self.project.reindex();
        self.settle_types(true);
        self.drop_unfit_links_among(&key, &boundary);
        self.changed();
    }

    /// Drop the links of `key` touching `nodes` whose types no longer fit.
    pub(crate) fn drop_unfit_links_among(&mut self, key: &str, nodes: &[String]) {
        let Some(doc) = self.project.document(key) else {
            return;
        };
        let unfit: FxHashSet<String> = doc
            .edges()
            .iter()
            .filter(|e| nodes.contains(&e.source) || nodes.contains(&e.target))
            .filter(|e| {
                let (Some(source), Some(target)) = (doc.node(&e.source), doc.node(&e.target))
                else {
                    return true;
                };
                !self.link_fits(source, &e.source_handle, target, &e.target_handle)
            })
            .map(|e| e.id.clone())
            .collect();
        if unfit.is_empty() {
            return;
        }
        if let Some(doc) = self.project.definitions.get_mut(key) {
            doc.retain_edges(|e| !unfit.contains(&e.id));
        }
        self.project.reindex();
        self.settle_types(true);
    }

    /// Append a state item to a zone. Returns the new item.
    pub fn add_zone_item(
        &mut self,
        zone_id: &str,
        ty: HandleType,
        label: Option<&str>,
    ) -> Option<ZoneItem> {
        let zone = self.zone_nodes(zone_id)?;
        if self.is_locked() {
            return None;
        }
        let items = zone_items(Some(&zone.output));
        let base = label.unwrap_or("Value");
        let mut name = base.to_owned();
        let mut n = 2;
        while items.iter().any(|i| i.label == name) {
            name = format!("{base} {n}");
            n += 1;
        }
        let mut item = ZoneItem::new(String::new(), name, ty);
        if !carries_item(Some(zone.kind), &item) {
            return None;
        }
        item.id = self.next_id();
        let mut all = items;
        all.push(item.clone());
        self.set_zone_items(zone_id, all);
        Some(item)
    }

    pub fn remove_zone_item(&mut self, zone_id: &str, item_id: &str) {
        let items: Vec<ZoneItem> = self
            .zone_items_of(zone_id)
            .into_iter()
            .filter(|i| i.id != item_id)
            .collect();
        self.pick_item_type(zone_id, item_id, None);
        self.set_zone_items(zone_id, items);
    }

    /// Rename a state item; names stay unique. Returns whether it was applied.
    pub fn rename_zone_item(&mut self, zone_id: &str, item_id: &str, label: &str) -> bool {
        let label = label.trim();
        let items = self.zone_items_of(zone_id);
        if label.is_empty() || items.iter().any(|i| i.id != item_id && i.label == label) {
            return false;
        }
        let items = items
            .into_iter()
            .map(|mut i| {
                if i.id == item_id {
                    i.label = label.to_owned();
                }
                i
            })
            .collect();
        self.set_zone_items(zone_id, items);
        true
    }

    /// Change a state item's type; links that no longer fit are removed. An
    /// item becoming inferred keeps its type until its initial value is linked.
    pub fn set_zone_item_type(&mut self, zone_id: &str, item_id: &str, ty: HandleType) {
        let items = self.zone_items_of(zone_id);
        let current = self.resolve_output_handle_type(zone_id, item_id);
        let kept = ty
            .is_inferred()
            .then_some(current)
            .filter(|t| !t.is_texture());
        self.pick_item_type(zone_id, item_id, kept);
        let items = items
            .into_iter()
            .map(|mut i| {
                if i.id == item_id {
                    i.ty = ty.clone();
                }
                i
            })
            .collect();
        self.set_zone_items(zone_id, items);
    }

    /// Set the format a simulation's or passes zone's item is kept in, or
    /// (`None`) the one its type has by default. A repeat zone's items aren't
    /// kept in textures.
    pub fn set_zone_item_format(
        &mut self,
        zone_id: &str,
        item_id: &str,
        format: Option<TextureFormat>,
    ) {
        if !self
            .zone_nodes(zone_id)
            .is_some_and(|z| has_texture_items(Some(z.kind)))
        {
            return;
        }
        let items = self
            .zone_items_of(zone_id)
            .into_iter()
            .map(|mut i| {
                if i.id == item_id {
                    i.format = format.map(|f| f.id().to_owned());
                }
                i
            })
            .collect();
        self.set_zone_items(zone_id, items);
    }

    /// Set how a simulation's item is sized, or (`None`) to the canvas' size.
    /// Its size inputs on the zone's input node follow the mode, and links to
    /// those it no longer has are dropped.
    pub fn set_zone_item_size(&mut self, zone_id: &str, item_id: &str, size: Option<ItemSizeMode>) {
        let Some(zone) = self.zone_nodes(zone_id) else {
            return;
        };
        if !has_texture_items(Some(zone.kind)) || self.is_locked() {
            return;
        }
        let size_node = size_node_of(zone.kind, &zone.input, &zone.output);
        if let Some(mode) = size {
            let handles = item_size_handles(item_id);
            let key = if mode == ItemSizeMode::Scale {
                &handles.scale
            } else {
                &handles.pixels
            };
            if !size_node.data.values.contains_key(key) {
                let defaults = default_size_values(&handles, mode);
                let node_id = size_node.id.clone();
                self.update_node_data(&node_id, |data| data.values.extend(defaults));
            }
        }
        let items = self
            .zone_items_of(zone_id)
            .into_iter()
            .map(|mut i| {
                if i.id == item_id {
                    i.size = size.map(|m| m.id().to_owned());
                }
                i
            })
            .collect();
        self.set_zone_items(zone_id, items);
    }

    pub fn move_zone_item(&mut self, zone_id: &str, item_id: &str, offset: isize) {
        let mut items = self.zone_items_of(zone_id);
        let Some(index) = items.iter().position(|i| i.id == item_id) else {
            return;
        };
        let Some(target) = index
            .checked_add_signed(offset)
            .filter(|t| *t < items.len())
        else {
            return;
        };
        items.swap(index, target);
        self.set_zone_items(zone_id, items);
    }

    /// Pick the type an inferred item takes while its initial value is
    /// unlinked (or forget it, with `None`).
    fn pick_item_type(&mut self, zone_id: &str, item_id: &str, ty: Option<WgslType>) {
        let Some(zone) = self.zone_nodes(zone_id) else {
            return;
        };
        if self.is_locked() {
            return;
        }
        let key = inferred_item_family(item_id);
        self.update_node_data(&zone.input.id, |data| match ty {
            Some(t) => {
                data.types.insert(key, t);
            }
            None => {
                data.types.remove(&key);
            }
        });
    }

    /// Set whether a repeat zone's body is unrolled. Only a repeat zone can be;
    /// the flag is stored as `Some(true)` or not at all.
    pub fn set_zone_unroll(&mut self, zone_id: &str, unroll: bool) {
        let Some(zone) = self.zone_nodes(zone_id) else {
            return;
        };
        if zone.input.node_type != REPEAT_INPUT || self.is_locked() {
            return;
        }
        self.update_node_data(&zone.input.id, |data| data.unroll = unroll.then_some(true));
    }

    /// Set a repeat zone's iteration safety cap.
    pub fn set_zone_max_iterations(&mut self, zone_id: &str, max: u32) {
        let Some(zone) = self.zone_nodes(zone_id) else {
            return;
        };
        if zone.input.node_type != REPEAT_INPUT || self.is_locked() {
            return;
        }
        self.update_node_data(&zone.input.id, |data| {
            data.max_iterations = Some(max.min(MAX_ITERATIONS))
        });
    }

    /// Complete a connection dropped on a zone's virtual "new item" handle:
    /// create an item, then link to it. A texture end makes a texture item
    /// (simulation and passes zones only). Otherwise the item is inferred and
    /// takes the type at the other end until one is linked, unless the link is
    /// its initial value. Returns false when neither end is the virtual handle.
    pub(crate) fn connect_new_zone_item(&mut self, c: &Connection) -> bool {
        let to_new = c.target_handle == NEW_ITEM_HANDLE;
        let from_new = c.source_handle == NEW_ITEM_HANDLE;
        if !to_new && !from_new {
            return false;
        }
        let zone_node = if to_new { &c.target } else { &c.source };
        let Some(zone_id) = self.active_zones().zone_of_boundary.get(zone_node).cloned() else {
            return true;
        };
        let (ty, label) = if to_new {
            (
                self.resolve_output_handle_type(&c.source, &c.source_handle),
                self.resolve_node_outputs(&c.source)
                    .into_iter()
                    .find(|o| o.id == c.source_handle)
                    .map(|o| o.label),
            )
        } else {
            (
                self.resolve_input_type(&c.target, &c.target_handle),
                self.resolve_node_inputs(&c.target)
                    .into_iter()
                    .find(|i| i.id == c.target_handle)
                    .map(|i| i.label),
            )
        };
        let item_ty = if ty.is_texture() {
            HandleType::from(ty)
        } else {
            HandleType::inferred()
        };
        let Some(item) = self.add_zone_item(&zone_id, item_ty, label.as_deref()) else {
            return true;
        };
        if !ty.is_texture() && !(to_new && c.target == zone_id) {
            self.pick_item_type(&zone_id, &item.id, Some(ty));
        }
        let edge = GraphEdge {
            id: self.next_id(),
            source: c.source.clone(),
            source_handle: if from_new {
                item.id.clone()
            } else {
                c.source_handle.clone()
            },
            target: c.target.clone(),
            target_handle: if to_new {
                item.id.clone()
            } else {
                c.target_handle.clone()
            },
        };
        let key = self.active_definition_ref();
        if let Some(doc) = self.project.definitions.get_mut(&key) {
            if !to_new {
                doc.retain_edges(|e| {
                    !(e.target == edge.target && e.target_handle == edge.target_handle)
                });
            }
            doc.add_edge(edge);
        }
        self.changed();
        true
    }

    // ── Index Switch ─────────────────────────────────────────────────────────

    /// Set how many cases an Index Switch has; links to cases that go are dropped.
    pub fn set_index_switch_cases(&mut self, node_id: &str, count: i64) {
        let Some(node) = self.active_document().node(node_id).cloned() else {
            return;
        };
        if !node.is(INDEX_SWITCH) || self.is_locked() {
            return;
        }
        let count = clamp_cases(count);
        let cases: FxHashSet<String> = (0..count)
            .map(|i| crate::enums::case_handle(i64::from(i)))
            .collect();
        let removed =
            |handle: &str| crate::enums::is_case_handle(handle) && !cases.contains(handle);
        self.update_node_data(node_id, |data| {
            data.cases = Some(count);
            data.values.retain(|handle, _| !removed(handle));
        });
        let key = self.active_definition_ref();
        if let Some(doc) = self.project.definitions.get_mut(&key) {
            doc.retain_edges(|e| {
                e.target != node_id
                    || !crate::enums::is_case_handle(&e.target_handle)
                    || cases.contains(&e.target_handle)
            });
        }
        self.changed();
    }
}
