// Auto-grouped integration test shard 3/6 (balanced by #[test] count) for fast linking and parallel CI.
#[path = "cases/annotated_type_syntax.rs"]
mod annotated_type_syntax;
#[path = "cases/anonymous_diamond.rs"]
mod anonymous_diamond;
#[path = "cases/array_limit_diagnostics.rs"]
mod array_limit_diagnostics;
#[path = "cases/assertion_statement_branches.rs"]
mod assertion_statement_branches;
#[path = "cases/boxing_generic_conversions.rs"]
mod boxing_generic_conversions;
#[path = "cases/conditional_assignment_targets.rs"]
mod conditional_assignment_targets;
#[path = "cases/diamond_conditional_inputs.rs"]
mod diamond_conditional_inputs;
#[path = "cases/diamond_constructor_sites.rs"]
mod diamond_constructor_sites;
#[path = "cases/empty_try_codegen.rs"]
mod empty_try_codegen;
#[path = "cases/enclosing_member_types.rs"]
mod enclosing_member_types;
#[path = "cases/functional_declaration_identity.rs"]
mod functional_declaration_identity;
#[path = "cases/functional_raw_bounds.rs"]
mod functional_raw_bounds;
#[path = "cases/generic_reference_contexts.rs"]
mod generic_reference_contexts;
#[path = "cases/inlined_constant_class_references.rs"]
mod inlined_constant_class_references;
#[path = "cases/local_slot_scopes.rs"]
mod local_slot_scopes;
#[path = "cases/method_reference_inputs.rs"]
mod method_reference_inputs;
#[path = "cases/missing_interface_diagnostics.rs"]
mod missing_interface_diagnostics;
#[path = "cases/parser_compatibility.rs"]
mod parser_compatibility;
#[path = "cases/pattern_codegen_optimizations.rs"]
mod pattern_codegen_optimizations;
#[path = "cases/raw_instance_methods.rs"]
mod raw_instance_methods;
#[path = "cases/receiver_factory_defaults.rs"]
mod receiver_factory_defaults;
#[path = "cases/record_component_annotations.rs"]
mod record_component_annotations;
#[path = "cases/runtime_capture_followup.rs"]
mod runtime_capture_followup;
#[path = "cases/runtime_value_followup.rs"]
mod runtime_value_followup;
#[path = "cases/strict_containment_regressions.rs"]
mod strict_containment_regressions;
