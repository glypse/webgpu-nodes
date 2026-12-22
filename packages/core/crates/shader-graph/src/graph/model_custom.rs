//! Editing the code and sockets of Custom WGSL and Custom Compute nodes.

use super::GraphNode;
use super::limits::{MAX_CODE_LENGTH, MAX_MODULE_LENGTH};
use super::model::GraphModel;
use crate::nodes::{
    CUSTOM_COMPUTE, CUSTOM_WGSL, compute_input_sockets, compute_items, custom_sockets,
    is_compute_name, is_socket_name, new_socket_label,
};
use crate::passes::item_size_input_ids;
use crate::types::{CustomSockets, HandleDef, WgslType};
use crate::zones::DOMAIN_SIZE_HANDLE;

fn sockets_of(node: &GraphNode) -> CustomSockets {
    if node.is(CUSTOM_COMPUTE) {
        compute_input_sockets(&node.data)
    } else {
        custom_sockets(&node.data)
    }
}

/// Everything the node's code names: its sockets, and a Custom Compute node's items as outputs.
fn named_sockets(node: &GraphNode) -> CustomSockets {
    let mut sockets = sockets_of(node);
    if node.is(CUSTOM_COMPUTE) {
        let items = compute_items(&node.data).into_iter();
        sockets.outputs = items
            .map(|i| HandleDef::new(i.id, i.label, WgslType::Texture))
            .collect();
    }
    sockets
}

impl GraphModel {
    fn custom_node(&self, node_id: &str) -> Option<GraphNode> {
        let node = self.active_document().node(node_id)?;
        let custom = node.is(CUSTOM_WGSL) || node.is(CUSTOM_COMPUTE);
        (custom && !self.is_locked()).then(|| node.clone())
    }

    /// Whether a node's `side` is sockets of its own: a Custom Compute node's outputs are items.
    fn has_custom_side(node: &GraphNode, input: bool) -> bool {
        input || node.is(CUSTOM_WGSL)
    }

    pub fn set_custom_code(&mut self, node_id: &str, code: &str) {
        if self.custom_node(node_id).is_none() || code.len() > MAX_CODE_LENGTH {
            return;
        }
        self.update_node_data(node_id, |data| data.code = Some(code.to_owned()));
    }

    pub fn set_custom_module(&mut self, node_id: &str, module: &str) {
        if self.custom_node(node_id).is_none() || module.len() > MAX_MODULE_LENGTH {
            return;
        }
        self.update_node_data(node_id, |data| data.module = Some(module.to_owned()));
    }

    /// Write a node's sockets, dropping links to sockets gone or no longer fitting their type.
    fn set_custom_sockets(&mut self, node_id: &str, sockets: CustomSockets) {
        let key = self.active_definition_ref();
        {
            let Some(doc) = self.project.definitions.get_mut(&key) else {
                return;
            };
            // A Custom Compute node's items and their sizes are sockets too.
            let items = doc
                .node(node_id)
                .filter(|n| n.is(CUSTOM_COMPUTE))
                .map(|n| compute_items(&n.data))
                .unwrap_or_default();
            let sizes = item_size_input_ids(&items);
            let has_input = |id: &String| {
                sizes.contains(id)
                    || id == DOMAIN_SIZE_HANDLE
                    || sockets.inputs.iter().any(|s| s.id == *id)
            };
            let has_output = |id: &String| {
                items.iter().any(|i| i.id == *id) || sockets.outputs.iter().any(|s| s.id == *id)
            };
            doc.edit_node(node_id, |node| node.data.sockets = Some(sockets.clone()));
            doc.retain_edges(|e| {
                (e.target != node_id || has_input(&e.target_handle))
                    && (e.source != node_id || has_output(&e.source_handle))
            });
        }
        self.project.reindex();
        self.settle_types(true);
        self.drop_unfit_links_among(&key, &[node_id.to_owned()]);
        self.changed();
    }

    fn update_sockets(
        &mut self,
        node_id: &str,
        input: bool,
        update: impl FnOnce(&mut Vec<HandleDef>),
    ) {
        let Some(node) = self.custom_node(node_id) else {
            return;
        };
        if !Self::has_custom_side(&node, input) {
            return;
        }
        let mut sockets = sockets_of(&node);
        update(if input {
            &mut sockets.inputs
        } else {
            &mut sockets.outputs
        });
        self.set_custom_sockets(node_id, sockets);
    }

    /// Whether a socket of `side` can be of `ty`: only a kernel reads buffers.
    fn takes_type(node: &GraphNode, input: bool, ty: WgslType) -> bool {
        if ty.is_buffer() {
            input && node.is(CUSTOM_COMPUTE)
        } else {
            input || !ty.is_texture()
        }
    }

    /// Append a socket with a free name; returns it.
    pub fn add_custom_socket(
        &mut self,
        node_id: &str,
        input: bool,
        ty: WgslType,
    ) -> Option<HandleDef> {
        let node = self.custom_node(node_id)?;
        if !Self::has_custom_side(&node, input) || !Self::takes_type(&node, input, ty) {
            return None;
        }
        let socket = HandleDef::new(
            self.next_id(),
            new_socket_label(&named_sockets(&node), input),
            ty,
        );
        let added = socket.clone();
        self.update_sockets(node_id, input, |s| s.push(added));
        Some(socket)
    }

    pub fn remove_custom_socket(&mut self, node_id: &str, input: bool, socket_id: &str) {
        self.update_sockets(node_id, input, |s| s.retain(|x| x.id != socket_id));
    }

    /// Rename a socket, which is also the variable the code reads or writes.
    /// Rejects names that aren't WGSL identifiers or that another socket has;
    /// returns whether it was applied.
    pub fn rename_custom_socket(
        &mut self,
        node_id: &str,
        input: bool,
        socket_id: &str,
        label: &str,
    ) -> bool {
        let Some(node) = self.custom_node(node_id) else {
            return false;
        };
        let name = label.trim();
        let sockets = named_sockets(&node);
        let valid = if node.is(CUSTOM_COMPUTE) {
            is_compute_name(name)
        } else {
            is_socket_name(name)
        };
        if !valid
            || sockets
                .inputs
                .iter()
                .chain(&sockets.outputs)
                .any(|s| s.id != socket_id && s.label == name)
        {
            return false;
        }
        self.update_sockets(node_id, input, |list| {
            for s in list.iter_mut().filter(|s| s.id == socket_id) {
                s.label = name.to_owned();
            }
        });
        true
    }

    /// Change a socket's type; links that no longer fit are removed.
    pub fn set_custom_socket_type(
        &mut self,
        node_id: &str,
        input: bool,
        socket_id: &str,
        ty: WgslType,
    ) {
        if !self
            .custom_node(node_id)
            .is_some_and(|node| Self::takes_type(&node, input, ty))
        {
            return;
        }
        self.update_sockets(node_id, input, |list| {
            for s in list.iter_mut().filter(|s| s.id == socket_id) {
                s.ty = ty;
            }
        });
    }

    /// Move a socket up (-1) or down (+1) among its side's.
    pub fn move_custom_socket(
        &mut self,
        node_id: &str,
        input: bool,
        socket_id: &str,
        offset: isize,
    ) {
        self.update_sockets(node_id, input, |list| {
            if let Some(index) = list.iter().position(|s| s.id == socket_id)
                && let Some(target) = index.checked_add_signed(offset).filter(|t| *t < list.len())
            {
                list.swap(index, target);
            }
        });
    }
}
