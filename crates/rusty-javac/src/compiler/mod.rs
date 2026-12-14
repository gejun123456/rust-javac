mod classpath;
pub(crate) use classpath::register_scoped_type;
pub(crate) use classpath::{has_explicit_module_source, output_module_draw_error, bad_member_on_classpath, BadMemberKind, missing_inherited_interface};
pub(crate) use classpath::ambiguous_return_on_classpath;
pub mod config;
mod diagnostic;
pub mod driver;
mod incremental;
mod module_descriptor;
pub(crate) mod parallel;
pub mod pipeline;

pub use config::CompilerConfig;
pub use driver::Compiler;
pub use pipeline::compile;
