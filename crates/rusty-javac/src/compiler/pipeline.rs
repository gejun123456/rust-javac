use crate::compiler::Compiler;
use crate::compiler::config::CompilerConfig;

pub fn compile(config: CompilerConfig) -> Result<(), Vec<String>> {
    let compiler = Compiler::new(config);
    compiler.compile()
}

/// A reusable compiler with bounded caches for immutable syntax trees, archive
/// snapshots and binary metadata. Every request rereads its sources, reuses
/// syntax only for identical text and language level, builds a fresh catalog,
/// rereads directory dependencies, and compares archive contents.
/// This is process reuse, not incremental compilation. Keep JAVA_HOME fixed for
/// a session and serialize any process-wide environment or directory changes.
#[derive(Default)]
pub struct CompilerSession {
    cache: std::sync::Arc<super::classpath::cache::ArchiveCache>,
}

impl CompilerSession {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn compile(&mut self, config: CompilerConfig) -> Result<(), Vec<String>> {
        let cache = self.cache.clone();
        // Resolution and lowering have thread-local memo tables whose keys
        // include catalog/AST addresses. A fresh request thread prevents an
        // allocator-reused address from carrying results into another compile.
        // The immutable archive cache outlives that thread.
        std::thread::scope(|scope| {
            scope
                .spawn(move || Compiler::with_cache(config, cache).compile())
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        })
    }
}
