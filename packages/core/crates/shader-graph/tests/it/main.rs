//! The integration tests of `shader-graph` as one program, so the core is linked once.
//! Run one module with `cargo nextest run --workspace --test it <module>::`.

mod analysis_revision;
mod batch;
mod codegen;
mod command_schema;
mod common;
mod compatibility;
mod copy_passes;
mod diagnostics;
mod document_text;
mod export;
mod export_bindings;
mod export_schema;
mod frame_compiled;
mod gpu_memory;
mod group_in_repeat_zone;
mod kept_answers;
mod library_files;
mod live;
mod long_session;
mod nodes;
mod perf;
mod plan_reuse;
mod plans;
mod player_target;
mod player_traces;
mod projects;
mod props;
mod queries;
mod revisions;
mod scenarios;
mod two_steps;
mod uniform_names;
mod uniform_work;
mod wire_text;
