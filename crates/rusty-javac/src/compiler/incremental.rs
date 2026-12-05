use crate::compiler::config::CompilerConfig;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub(crate) struct IncrementalBuild {
    newest_input: Option<SystemTime>,
    debug_locals: bool,
}

impl IncrementalBuild {
    pub(crate) fn from_config(config: &CompilerConfig) -> Result<Option<Self>, Vec<String>> {
        // A timestamp-only cache cannot prove that the preceding output used
        // -parameters. Rebuild when names are requested; unnamed mode below
        // also rejects outputs containing names from a preceding named build.
        if !config.incremental || config.emit_parameter_names {
            return Ok(None);
        }

        let mut timestamps = InputTimestamps::default();
        for source_file in &config.source_files {
            timestamps.visit_required_file(Path::new(source_file));
        }
        for entry in classpath_entries(&config.classpath) {
            timestamps.visit_classpath_entry(&entry);
        }

        if timestamps.errors.is_empty() {
            Ok(Some(Self {
                newest_input: timestamps.newest,
                debug_locals: config.debug_locals,
            }))
        } else {
            Err(timestamps.errors)
        }
    }

    pub(crate) fn class_is_fresh(&self, class_file: &Path) -> bool {
        let Some(newest_input) = self.newest_input else {
            return false;
        };
        let Ok(metadata) = fs::metadata(class_file) else {
            return false;
        };
        if !metadata.is_file() {
            return false;
        }

        let timestamp_fresh = metadata
            .modified()
            .is_ok_and(|class_modified| class_modified >= newest_input);
        if !timestamp_fresh { return false; }
        if has_named_parameters(class_file) != Some(false) { return false; }
        // Changing `-g` must not reuse a class emitted under another mode.
        let Some(has_locals) = has_local_debug(class_file) else { return false; };
        if self.debug_locals { return has_locals; }
        if has_locals { return false; }
        // An interface can have no code of its own while its nested classes
        // carry local-variable tables. They are emitted by the same job.
        let Some(parent) = class_file.parent() else { return false; };
        let Some(stem) = class_file.file_stem().and_then(|stem| stem.to_str()) else { return false; };
        let prefix = format!("{stem}$");
        let Ok(entries) = fs::read_dir(parent) else { return false; };
        for entry in entries {
            let Ok(entry) = entry else { return false; };
            let path = entry.path();
            if path.extension().is_some_and(|extension| extension == "class")
                && path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with(&prefix))
                && (has_local_debug(&path) != Some(false)
                    || has_named_parameters(&path) != Some(false)) { return false; }
        }
        true
    }
}

fn has_named_parameters(path: &Path) -> Option<bool> {
    let bytes = fs::read(path).ok()?;
    let class = rust_asm::class_reader::read_class_file(&bytes).ok()?;
    // Canonical records always carry names. Rebuilding them conservatively
    // also prevents an enclosing job from retaining stale optional metadata.
    Some(class.methods.iter().flat_map(|method| &method.attributes).any(|attribute|
        matches!(attribute, rust_asm::class_reader::AttributeInfo::MethodParameters { parameters }
            if parameters.iter().any(|parameter| parameter.name_index != 0))))
}

fn has_local_debug(path: &Path) -> Option<bool> {
    let bytes = fs::read(path).ok()?;
    let class = rust_asm::class_reader::read_class_file(&bytes).ok()?;
    Some(class.methods.iter().flat_map(|method| &method.attributes)
        .filter_map(|attribute| match attribute {
            rust_asm::class_reader::AttributeInfo::Code(code) => Some(code), _ => None,
        }).flat_map(|code| &code.attributes).any(|attribute|
            matches!(attribute, rust_asm::class_reader::AttributeInfo::LocalVariableTable { .. })))
}

#[derive(Default)]
struct InputTimestamps {
    newest: Option<SystemTime>,
    errors: Vec<String>,
}

impl InputTimestamps {
    fn visit_required_file(&mut self, path: &Path) {
        match fs::metadata(path) {
            Ok(metadata) if metadata.is_file() => self.record_modified(path, &metadata),
            Ok(_) => self
                .errors
                .push(format!("source is not a file: {}", path.display())),
            Err(error) => self.errors.push(format!(
                "failed to read source metadata {}: {}",
                path.display(),
                error
            )),
        }
    }

    fn visit_classpath_entry(&mut self, path: &Path) {
        match fs::metadata(path) {
            Ok(metadata) if metadata.is_dir() => {
                self.record_modified(path, &metadata);
                self.visit_classpath_directory(path);
            }
            Ok(metadata) if metadata.is_file() => self.record_modified(path, &metadata),
            Ok(_) => self.errors.push(format!(
                "classpath entry is not a file or directory: {}",
                path.display()
            )),
            Err(error) => self.errors.push(format!(
                "failed to read classpath metadata {}: {}",
                path.display(),
                error
            )),
        }
    }

    fn visit_classpath_directory(&mut self, directory: &Path) {
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) => {
                self.errors.push(format!(
                    "failed to read classpath directory {}: {}",
                    directory.display(),
                    error
                ));
                return;
            }
        };

        for entry in entries {
            match entry {
                Ok(entry) => self.visit_classpath_entry(&entry.path()),
                Err(error) => self.errors.push(format!(
                    "failed to read entry in {}: {}",
                    directory.display(),
                    error
                )),
            }
        }
    }

    fn record_modified(&mut self, path: &Path, metadata: &fs::Metadata) {
        match metadata.modified() {
            Ok(modified) => {
                self.newest = Some(self.newest.map_or(modified, |newest| newest.max(modified)));
            }
            Err(error) => self.errors.push(format!(
                "failed to read modification time for {}: {}",
                path.display(),
                error
            )),
        }
    }
}

fn classpath_entries(classpath: &[String]) -> Vec<PathBuf> {
    classpath
        .iter()
        .flat_map(|entry| std::env::split_paths(entry))
        .filter(|path| !path.as_os_str().is_empty())
        .collect()
}
