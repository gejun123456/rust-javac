use crate::compiler::config::CompilerConfig;
use std::path::Path;

pub(crate) struct IncrementalBuild;

impl IncrementalBuild {
    pub(crate) fn from_config(_config: &CompilerConfig) -> Result<Option<Self>, Vec<String>> {
        // A timestamp-only cache cannot establish which target release, host
        // API mode, JDK, or compiler configuration produced an existing class.
        // In particular it can retain the wrong classfile major version or skip
        // a newly required --release API check. Until output profiles are
        // recorded and invalidated for every compile mode, honor incremental
        // requests conservatively by performing the complete compilation.
        Ok(None)
    }

    pub(crate) fn class_is_fresh(&self, _class_file: &Path) -> bool {
        false
    }
}
