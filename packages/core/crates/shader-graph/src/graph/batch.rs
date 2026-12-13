//! `batch`: several commands as one. The ops run in order against the model and
//! the batch is all or nothing: a failing op restores the model as it was, the
//! selection, history and all. The whole batch is one undo step.
//!
//! An op that creates something may carry `"ref": "<name>"`. Later ops write
//! `{ "ref": "<name>" }` where they take an id (a node id, a link end, a group
//! id), and that object is replaced with the created id before the op runs. A
//! name only lives in its batch.
//!
//! The ops are kept as JSON until they run, because a ref can only be resolved
//! once the ops before it have created their ids. `ref` is stripped before the
//! op is parsed, so `Command`'s unknown-field refusal still applies to the op.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use ts_rs::TS;

use super::commands::{Command, CommandError};
use super::{Applied, GraphModel};

/// One op of a batch: a command as written, and the name later ops refer to what it creates by.
#[derive(Clone, Debug)]
pub struct BatchOp {
    pub name: Option<String>,
    /// The `{ kind, args }` command, without its `ref`. Parsed when the op runs.
    pub command: Value,
}

impl<'de> Deserialize<'de> for BatchOp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut command = Value::deserialize(deserializer)?;
        let Some(object) = command.as_object_mut() else {
            return Err(serde::de::Error::custom(
                "a batch op is a {kind, args} object",
            ));
        };
        let name = match object.remove("ref") {
            None | Some(Value::Null) => None,
            Some(Value::String(name)) => Some(name),
            Some(other) => {
                return Err(serde::de::Error::custom(format!(
                    "a ref is a name, not {other}"
                )));
            }
        };
        Ok(Self { name, command })
    }
}

/// What a batch reports: the id each named op created, and each op's own result, in order.
#[derive(Clone, Debug, Default, PartialEq, Serialize, schemars::JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct BatchResult {
    /// The id each named op created, by its name.
    pub refs: BTreeMap<String, String>,
    /// Each op's result in order: what its command returns, or null.
    #[ts(type = "unknown[]")]
    pub results: Vec<Value>,
}

/// The command schema: `Command`'s, where each batch op also takes `ref`, a
/// batch holds no batch, and a ref stands in for any string an op takes.
pub fn command_schema() -> Value {
    let mut root =
        serde_json::to_value(schemars::schema_for!(Command)).expect("the command schema is JSON");
    let defs = root["$defs"].as_object().cloned().unwrap_or_default();
    let mut queue = Vec::new();
    let variants = root["oneOf"].as_array().cloned().unwrap_or_default();
    let mut ops = Vec::new();
    for mut variant in variants.into_iter().filter(|v| kind_of(v) != Some("batch")) {
        rewrite_for_batch(&mut variant, &mut queue);
        variant["properties"]["ref"] = json!({ "type": "string", "description": "Names what this op creates, for later ops of the batch to refer to." });
        ops.push(variant);
    }
    // The shared definitions the ops use get batch copies, so the refs in them are allowed too.
    let mut batch_defs = serde_json::Map::new();
    let mut done = 0;
    while done < queue.len() {
        let name = queue[done].clone();
        done += 1;
        let mut def = defs.get(&name).cloned().unwrap_or(Value::Null);
        rewrite_for_batch(&mut def, &mut queue);
        batch_defs.insert(format!("{BATCH_DEFS}{name}"), def);
    }
    if let Some(all) = root["$defs"].as_object_mut() {
        all.extend(batch_defs);
    }
    if let Some(batch) = root["oneOf"]
        .as_array_mut()
        .and_then(|variants| variants.iter_mut().find(|v| kind_of(v) == Some("batch")))
    {
        batch["properties"]["args"]["properties"]["ops"]["items"] = json!({ "oneOf": ops });
    }
    root
}

/// The prefix of the definitions copied for a batch's ops.
const BATCH_DEFS: &str = "BatchOp.";

fn kind_of(variant: &Value) -> Option<&str> {
    variant["properties"]["kind"]["const"].as_str()
}

/// Rewrites a schema for a batch op: each plain string also takes a ref, and
/// each `$ref` to a shared definition points at its batch copy, queued in `queue`.
fn rewrite_for_batch(schema: &mut Value, queue: &mut Vec<String>) {
    match schema {
        Value::Object(map) => {
            if map.len() == 1 && map.get("type") == Some(&json!("string")) {
                *schema = json!({ "anyOf": [
                    { "type": "string" },
                    { "type": "object", "properties": { "ref": { "type": "string" } },
                      "required": ["ref"], "additionalProperties": false }
                ] });
                return;
            }
            if let Some(Value::String(target)) = map.get_mut("$ref")
                && let Some(name) = target.strip_prefix("#/$defs/").map(str::to_owned)
            {
                *target = format!("#/$defs/{BATCH_DEFS}{name}");
                if !queue.contains(&name) {
                    queue.push(name);
                }
            }
            map.values_mut()
                .for_each(|child| rewrite_for_batch(child, queue));
        }
        Value::Array(items) => items
            .iter_mut()
            .for_each(|child| rewrite_for_batch(child, queue)),
        _ => {}
    }
}

/// Replaces each `{ "ref": name }` in `value` with the id `refs` gives it.
fn resolve_refs(value: &mut Value, refs: &BTreeMap<String, String>) -> Result<(), CommandError> {
    let replacement = match value {
        Value::Object(map) if map.len() == 1 => match map.get("ref") {
            Some(Value::String(name)) => {
                Some(refs.get(name).cloned().ok_or_else(|| unknown_ref(name))?)
            }
            _ => None,
        },
        _ => None,
    };
    if let Some(id) = replacement {
        *value = Value::String(id);
        return Ok(());
    }
    match value {
        Value::Object(map) => map
            .values_mut()
            .try_for_each(|child| resolve_refs(child, refs)),
        Value::Array(items) => items
            .iter_mut()
            .try_for_each(|child| resolve_refs(child, refs)),
        _ => Ok(()),
    }
}

fn unknown_ref(name: &str) -> CommandError {
    CommandError::Invalid(format!(
        "unknown ref \"{name}\": no earlier op of this batch names it"
    ))
}

/// The id a result names: a string result, or an object's `id`.
fn created_id(result: &Value) -> Option<String> {
    match result {
        Value::String(id) => Some(id.clone()),
        Value::Object(map) => map.get("id").and_then(Value::as_str).map(str::to_owned),
        _ => None,
    }
}

/// Commands a batch can't hold: those that move the history or the session, and nested batches.
fn batchable(command: &Command) -> Result<(), &'static str> {
    match command {
        Command::Batch { .. } => Err("a batch can't hold another batch"),
        Command::Undo | Command::Redo => Err("undo and redo can't be in a batch"),
        Command::BeginGesture | Command::EndGesture => {
            Err("gestures can't be in a batch: the batch is one step already")
        }
        Command::LoadFromString { .. } => Err("loading a project can't be in a batch"),
        Command::MarkSaved => Err("marking saved can't be in a batch"),
        _ => Ok(()),
    }
}

impl GraphModel {
    /// Applies a batch: see the module docs. With `dry_run` the model is restored
    /// after the patch is taken, so the patch describes what would change.
    pub(crate) fn apply_batch(
        &mut self,
        ops: &[BatchOp],
        dry_run: bool,
    ) -> Result<Applied, CommandError> {
        let backup = self.clone();
        let base = self.patch_base();
        let result = match self.run_batch(ops) {
            Ok(result) => result,
            Err(error) => {
                *self = backup;
                return Err(error);
            }
        };
        let patch = self.patch_from(&base);
        if dry_run {
            *self = backup;
        }
        self.project.tracker.forget_removals();
        let result =
            serde_json::to_value(result).map_err(|e| CommandError::Serialize(e.to_string()))?;
        Ok(Applied { result, patch })
    }

    /// Runs the ops as one edit. An error leaves the model partly changed; the caller restores it.
    fn run_batch(&mut self, ops: &[BatchOp]) -> Result<BatchResult, CommandError> {
        self.batched(|model| {
            let mut out = BatchResult::default();
            for (index, op) in ops.iter().enumerate() {
                let result = model.run_op(index, op, &mut out.refs)?;
                out.results.push(result);
            }
            Ok(out)
        })
    }

    fn run_op(
        &mut self,
        index: usize,
        op: &BatchOp,
        refs: &mut BTreeMap<String, String>,
    ) -> Result<Value, CommandError> {
        let kind = op
            .command
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_owned();
        let fail = |error: CommandError| {
            CommandError::Invalid(format!("op {index} ({kind}) failed: {error}"))
        };
        if let Some(name) = &op.name
            && refs.contains_key(name)
        {
            return Err(fail(CommandError::Invalid(format!(
                "ref \"{name}\" is already named by an earlier op"
            ))));
        }
        let mut command_json = op.command.clone();
        resolve_refs(&mut command_json, refs).map_err(fail)?;
        let command: Command = serde_json::from_value(command_json)
            .map_err(|e| fail(CommandError::Invalid(e.to_string())))?;
        batchable(&command).map_err(|message| fail(CommandError::Invalid(message.to_owned())))?;
        let result = self.dispatch(&command).map_err(fail)?;
        if let Some(name) = &op.name {
            let id = created_id(&result).ok_or_else(|| {
                fail(CommandError::Invalid(format!(
                    "it makes no id to name ref \"{name}\""
                )))
            })?;
            refs.insert(name.clone(), id);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ref_is_stripped_from_the_op() {
        let op: BatchOp = serde_json::from_value(json!({
            "ref": "a", "kind": "exitGroup"
        }))
        .expect("parses");
        assert_eq!(op.name.as_deref(), Some("a"));
        assert_eq!(op.command, json!({ "kind": "exitGroup" }));
    }

    #[test]
    fn refs_are_replaced_at_any_depth() {
        let refs = BTreeMap::from([("n".to_owned(), "id9".to_owned())]);
        let mut value = json!({ "kind": "connect", "args": { "connection": {
            "source": { "ref": "n" }, "target": ["x", { "ref": "n" }] } } });
        resolve_refs(&mut value, &refs).expect("resolves");
        assert_eq!(
            value,
            json!({ "kind": "connect", "args": { "connection": {
                "source": "id9", "target": ["x", "id9"] } } })
        );
    }
}
