// Auto-grouped integration test shard 2/6 (balanced by #[test] count) for fast linking and parallel CI.
#[path = "cases/annotation_source_parents.rs"]
mod annotation_source_parents;
#[path = "cases/bad_member_diagnostics.rs"]
mod bad_member_diagnostics;
#[path = "cases/classpath_missing_entries.rs"]
mod classpath_missing_entries;
#[path = "cases/constructor_reference_arguments.rs"]
mod constructor_reference_arguments;
#[path = "cases/deferred_arity_context.rs"]
mod deferred_arity_context;
#[path = "cases/dependent_input_bounds.rs"]
mod dependent_input_bounds;
#[path = "cases/exception_bound_substitution.rs"]
mod exception_bound_substitution;
#[path = "cases/fixed_call_diagnostics.rs"]
mod fixed_call_diagnostics;
#[path = "cases/generic_bound_applicability.rs"]
mod generic_bound_applicability;
#[path = "cases/generic_capture_regressions.rs"]
mod generic_capture_regressions;
#[path = "cases/inaccessible_generic_results.rs"]
mod inaccessible_generic_results;
#[path = "cases/interface_member_types.rs"]
mod interface_member_types;
#[path = "cases/invalid_java.rs"]
mod invalid_java;
#[path = "cases/local_declaration_annotations.rs"]
mod local_declaration_annotations;
#[path = "cases/nested_lambda_calls.rs"]
mod nested_lambda_calls;
#[path = "cases/private_overload_phases.rs"]
mod private_overload_phases;
#[path = "cases/protected_method_receivers.rs"]
mod protected_method_receivers;
#[path = "cases/recursive_lub.rs"]
mod recursive_lub;
#[path = "cases/release_safety_regressions.rs"]
mod release_safety_regressions;
#[path = "cases/runtime_inaccessible_cast_followup.rs"]
mod runtime_inaccessible_cast_followup;
#[path = "cases/runtime_member_access_followup.rs"]
mod runtime_member_access_followup;
#[path = "cases/shared_scope_context.rs"]
mod shared_scope_context;
#[path = "cases/sourcepath_compatibility.rs"]
mod sourcepath_compatibility;
#[path = "cases/spring_generic_targets.rs"]
mod spring_generic_targets;
#[path = "cases/var_foreach_inference.rs"]
mod var_foreach_inference;
