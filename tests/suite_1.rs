// Auto-grouped integration test shard 1/6 (balanced by #[test] count) for fast linking and parallel CI.
#[path = "cases/applied_poly_inputs.rs"]
mod applied_poly_inputs;
#[path = "cases/bytecode_compatibility.rs"]
mod bytecode_compatibility;
#[path = "cases/codegen_member_context.rs"]
mod codegen_member_context;
#[path = "cases/constructor_reference_captures.rs"]
mod constructor_reference_captures;
#[path = "cases/context_pair_inference.rs"]
mod context_pair_inference;
#[path = "cases/contextual_resource_types.rs"]
mod contextual_resource_types;
#[path = "cases/explicit_poly_result_targets.rs"]
mod explicit_poly_result_targets;
#[path = "cases/functional_specificity.rs"]
mod functional_specificity;
#[path = "cases/generic_collector_contexts.rs"]
mod generic_collector_contexts;
#[path = "cases/generic_lub_interfaces.rs"]
mod generic_lub_interfaces;
#[path = "cases/lexical_bound_proof.rs"]
mod lexical_bound_proof;
#[path = "cases/linear_frame_paths.rs"]
mod linear_frame_paths;
#[path = "cases/override_subsignatures.rs"]
mod override_subsignatures;
#[path = "cases/platform_sam_metadata.rs"]
mod platform_sam_metadata;
#[path = "cases/poly_conditionals.rs"]
mod poly_conditionals;
#[path = "cases/qualified_this_generic_types.rs"]
mod qualified_this_generic_types;
#[path = "cases/raw_inference.rs"]
mod raw_inference;
#[path = "cases/runtime_followup.rs"]
mod runtime_followup;
#[path = "cases/single_source_diagnostics.rs"]
mod single_source_diagnostics;
#[path = "cases/stream_reference_contexts.rs"]
mod stream_reference_contexts;
#[path = "cases/type_parameter_bounds.rs"]
mod type_parameter_bounds;
