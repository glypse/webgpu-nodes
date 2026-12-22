//! Editing the items of a Render Texture or a Custom Compute node: the textures it writes,
//! and a Custom Compute node's buffers.

use rustc_hash::FxHashSet;

use super::model::GraphModel;
use crate::codegen::CodegenGraph;
use crate::nodes::{
    CUSTOM_COMPUTE, DEFAULT_RENDER_FORMAT, RENDER_LIKE, RENDER_PIXELS, RENDER_SCALE,
    RENDER_TEXTURE, compute_input_sockets, compute_items, is_compute_name, render_texture_items,
};
use crate::passes::{
    ItemSizeMode, PassAnalysis, TextureFormat, default_size_values, item_size_handles,
    item_size_input_ids,
};
use crate::types::{BufferElement, BufferMode, HandleType, InputValue, WgslType, ZoneItem};
use crate::zones::{
    DEFAULT_BUFFER_LENGTH, DOMAIN_OF_SIZE, DOMAIN_SETTING, DOMAIN_SIZE_HANDLE,
    buffer_length_handle, has_domain_size,
};

impl GraphModel {
    /// What the project's links do with textures, as it's compiled now: the
    /// same sources codegen reads.
    pub fn pass_analysis(&self) -> PassAnalysis<'_> {
        PassAnalysis::new(CodegenGraph {
            project: &self.project,
            resolver: &self.resolver,
        })
    }

    fn render_node_in_active(&self, node_id: &str) -> Option<&super::GraphNode> {
        let node = self.active_document().node(node_id)?;
        let holds_items = node.is(RENDER_TEXTURE) || node.is(CUSTOM_COMPUTE);
        (holds_items && !self.is_locked()).then_some(node)
    }

    /// The items of a Render Texture or a Custom Compute node.
    pub fn render_items_of(&self, node_id: &str) -> Vec<ZoneItem> {
        match self.active_document().node(node_id) {
            Some(n) if n.is(RENDER_TEXTURE) => render_texture_items(&n.data),
            Some(n) if n.is(CUSTOM_COMPUTE) => compute_items(&n.data),
            _ => Vec::new(),
        }
    }

    /// Writes the node's items, dropping links to those gone or no longer fitting.
    fn set_render_items(&mut self, node_id: &str, items: Vec<ZoneItem>) {
        let Some(node) = self.render_node_in_active(node_id) else {
            return;
        };
        // The inputs that aren't its items: a Render Texture draws its items from inputs of their own.
        let fixed: FxHashSet<String> = if node.is(CUSTOM_COMPUTE) {
            let sockets = compute_input_sockets(&node.data).inputs;
            let sizes = item_size_input_ids(&items);
            let ids = sockets.into_iter().map(|s| s.id).chain(sizes);
            ids.chain([DOMAIN_SIZE_HANDLE.to_owned()]).collect()
        } else {
            [RENDER_SCALE, RENDER_PIXELS, RENDER_LIKE]
                .into_iter()
                .map(str::to_owned)
                .chain(items.iter().map(|i| i.id.clone()))
                .collect()
        };
        let key = self.active_definition_ref();
        let ids: FxHashSet<&str> = items.iter().map(|i| i.id.as_str()).collect();
        if let Some(doc) = self.project.definitions.get_mut(&key) {
            doc.edit_node(node_id, |node| {
                node.data.items = Some(items.clone());
                // A domain item removed or made a buffer since it was chosen.
                let settings = &mut node.data.settings;
                if settings.get(DOMAIN_SETTING).is_some_and(|domain| {
                    domain != DOMAIN_OF_SIZE
                        && !items.iter().any(|i| i.id == *domain && i.buffer.is_none())
                }) {
                    settings.remove(DOMAIN_SETTING);
                }
            });
            doc.retain_edges(|e| {
                let bad_target = e.target == node_id && !fixed.contains(&e.target_handle);
                let bad_source = e.source == node_id && !ids.contains(e.source_handle.as_str());
                !(bad_target || bad_source)
            });
            // Its domain size input is there only while the items and the settings ask.
            let domain_size = doc.node(node_id).is_some_and(|n| {
                has_domain_size(
                    &items,
                    n.data.settings.get(DOMAIN_SETTING).map(String::as_str),
                )
            });
            if !domain_size {
                doc.retain_edges(|e| {
                    !(e.target == node_id && e.target_handle == DOMAIN_SIZE_HANDLE)
                });
            }
        }
        self.project.reindex();
        self.settle_types(true);
        self.drop_unfit_links_among(&key, &[node_id.to_owned()]);
        self.changed();
    }

    /// Whether an item of the node can be named `name`: a Custom Compute node's items are
    /// variables of its code, beside its inputs.
    fn takes_item_name(&self, node_id: &str, name: &str) -> bool {
        match self.active_document().node(node_id) {
            Some(n) if n.is(CUSTOM_COMPUTE) => {
                let inputs = compute_input_sockets(&n.data).inputs;
                is_compute_name(name) && !inputs.iter().any(|s| s.label == name)
            }
            _ => !name.is_empty(),
        }
    }

    /// Appends an item, with a free name; returns it. A buffer type makes a Custom Compute
    /// node's item a buffer, written plainly.
    pub fn add_render_item(
        &mut self,
        node_id: &str,
        ty: WgslType,
        format: Option<TextureFormat>,
    ) -> Option<ZoneItem> {
        let kernel = self.render_node_in_active(node_id)?.is(CUSTOM_COMPUTE);
        let element = match ty {
            WgslType::Buffer(element) if kernel => Some(element),
            WgslType::Buffer(_) => return None,
            _ => None,
        };
        let items = self.render_items_of(node_id);
        let base = match (element, kernel) {
            (Some(_), _) => "data",
            (None, true) => "color",
            (None, false) => "Color",
        };
        let named = |n: u32| match (kernel, n) {
            (_, 1) => base.to_owned(),
            (true, _) => format!("{base}{n}"),
            (false, _) => format!("{base} {n}"),
        };
        let taken = |label: &str| {
            items.iter().any(|i| i.label == label) || !self.takes_item_name(node_id, label)
        };
        let label = (1..).map(named).find(|label| !taken(label))?;
        let mut item = ZoneItem::new(self.next_id(), label, HandleType::Fixed(ty));
        match element {
            Some(element) => {
                item.ty = HandleType::Fixed(element.ty());
                item.buffer = Some(BufferMode::Write);
                self.store_length(node_id, &item.id);
            }
            None => {
                item.format = Some(format.unwrap_or(DEFAULT_RENDER_FORMAT).id().to_owned());
                if kernel {
                    item.size = Some(ItemSizeMode::Scale.id().to_owned());
                }
            }
        }
        let mut all = items;
        all.push(item.clone());
        self.set_render_items(node_id, all);
        Some(item)
    }

    /// Gives a new buffer item's length input its value.
    fn store_length(&mut self, node_id: &str, item_id: &str) {
        let input = buffer_length_handle(item_id);
        self.update_node_data(node_id, |data| {
            data.values
                .entry(input)
                .or_insert(InputValue::from(DEFAULT_BUFFER_LENGTH));
        });
    }

    fn store_size_values(&mut self, node_id: &str, item_id: &str, mode: ItemSizeMode) {
        let defaults = default_size_values(&item_size_handles(item_id), mode);
        self.update_node_data(node_id, |data| {
            for (key, value) in defaults {
                data.values.entry(key).or_insert(value);
            }
        });
    }

    pub fn remove_render_item(&mut self, node_id: &str, item_id: &str) {
        let items = self
            .render_items_of(node_id)
            .into_iter()
            .filter(|i| i.id != item_id)
            .collect();
        self.set_render_items(node_id, items);
    }

    /// Renames an item; rejects names it can't take or that another has, returning whether it was applied.
    pub fn rename_render_item(&mut self, node_id: &str, item_id: &str, label: &str) -> bool {
        let name = label.trim();
        let items = self.render_items_of(node_id);
        if !self.takes_item_name(node_id, name)
            || items.iter().any(|i| i.id != item_id && i.label == name)
        {
            return false;
        }
        self.edit_render_item(node_id, item_id, |i| i.label = name.to_owned());
        true
    }

    /// Moves an item one place up (`-1`) or down (`1`) among the node's; a move
    /// past either end does nothing.
    pub fn move_render_item(&mut self, node_id: &str, item_id: &str, offset: isize) {
        let mut items = self.render_items_of(node_id);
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
        self.set_render_items(node_id, items);
    }

    /// Changes the format a texture item is kept in.
    pub fn set_render_item_format(&mut self, node_id: &str, item_id: &str, format: TextureFormat) {
        self.edit_render_item(node_id, item_id, |i| {
            if i.buffer.is_none() {
                i.format = Some(format.id().to_owned());
            }
        });
    }

    /// Changes the type of the values an item holds; links that no longer fit are removed.
    /// A buffer type makes a Custom Compute node's item a buffer, keeping its mode where
    /// the element takes it, and a value type makes it a texture again.
    pub fn set_render_item_type(&mut self, node_id: &str, item_id: &str, ty: WgslType) {
        let Some(node) = self.render_node_in_active(node_id) else {
            return;
        };
        let kernel = node.is(CUSTOM_COMPUTE);
        let items = self.render_items_of(node_id);
        let Some(was_buffer) = items
            .iter()
            .find(|i| i.id == item_id)
            .map(|i| i.buffer.is_some())
        else {
            return;
        };
        match ty {
            WgslType::Buffer(element) if kernel => {
                self.store_length(node_id, item_id);
                self.edit_render_item(node_id, item_id, |i| {
                    let mode = i.buffer.filter(|m| m.takes(element));
                    i.ty = HandleType::Fixed(element.ty());
                    i.buffer = Some(mode.unwrap_or_default());
                    i.format = None;
                    i.size = None;
                });
            }
            WgslType::Buffer(_) => {}
            _ => {
                if was_buffer {
                    self.store_size_values(node_id, item_id, ItemSizeMode::Scale);
                }
                self.edit_render_item(node_id, item_id, |i| {
                    i.ty = HandleType::Fixed(ty);
                    if i.buffer.take().is_some() {
                        i.format = Some(DEFAULT_RENDER_FORMAT.id().to_owned());
                        i.size = Some(ItemSizeMode::Scale.id().to_owned());
                    }
                });
            }
        }
    }

    /// Changes how a buffer item's elements are written, where its element takes it.
    pub fn set_render_item_mode(&mut self, node_id: &str, item_id: &str, mode: BufferMode) {
        self.edit_render_item(node_id, item_id, |i| {
            let element = i.ty.fixed().and_then(BufferElement::of);
            if i.buffer.is_some() && element.is_some_and(|e| mode.takes(e)) {
                i.buffer = Some(mode);
            }
        });
    }

    /// Changes how a texture item of a Custom Compute node is sized, `None` for the canvas' size.
    /// A Render Texture's items share the size of the node.
    pub fn set_render_item_size(
        &mut self,
        node_id: &str,
        item_id: &str,
        size: Option<ItemSizeMode>,
    ) {
        if !self
            .render_node_in_active(node_id)
            .is_some_and(|n| n.is(CUSTOM_COMPUTE))
        {
            return;
        }
        if let Some(mode) = size {
            self.store_size_values(node_id, item_id, mode);
        }
        self.edit_render_item(node_id, item_id, |i| {
            if i.buffer.is_none() {
                i.size = size.map(|m| m.id().to_owned());
            }
        });
    }

    fn edit_render_item(&mut self, node_id: &str, item_id: &str, edit: impl FnOnce(&mut ZoneItem)) {
        let mut items = self.render_items_of(node_id);
        let Some(item) = items.iter_mut().find(|i| i.id == item_id) else {
            return;
        };
        edit(item);
        self.set_render_items(node_id, items);
    }
}
