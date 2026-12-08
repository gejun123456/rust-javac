#[path = "classpath/classfile_meta.rs"]
mod classfile_meta;
#[path = "classpath/source.rs"]
mod source;

pub(crate) use self::source::JavaSource;
pub(crate) use self::classfile_meta::{BadMemberClass, BadMemberKind};
pub(crate) use self::source::register_scoped_type;
use crate::call_resolver::{ClassCatalog, ClassMetadataProvider, LoadedClassMetadata};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use zip::ZipArchive;

#[derive(Clone, Copy)]
enum ArchiveKind {
    Jar,
    Jmod,
    CtSym(char),
}

enum ClasspathItem {
    Archive {
        path: PathBuf,
        kind: ArchiveKind,
    },
    LooseClass {
        path: PathBuf,
        fallback_internal_name: Option<String>,
    },
    ClasspathJava {
        path: PathBuf,
    },
}

enum ClassLocation {
    ArchiveEntry {
        archive_idx: usize,
        entry_idx: usize,
    },
    LooseClassFile(PathBuf),
}

struct ArchiveSlot(Mutex<ZipArchive<BufReader<fs::File>>>);

impl std::fmt::Debug for ArchiveSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ArchiveSlot(..)")
    }
}

impl std::fmt::Debug for ClassLocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ArchiveEntry {
                archive_idx,
                entry_idx,
            } => f
                .debug_struct("ArchiveEntry")
                .field("archive_idx", archive_idx)
                .field("entry_idx", entry_idx)
                .finish(),
            Self::LooseClassFile(path) => f.debug_tuple("LooseClassFile").field(path).finish(),
        }
    }
}

#[derive(Debug)]
struct LazyClasspathProvider {
    archives: Vec<ArchiveSlot>,
    locations: HashMap<String, ClassLocation>,
}

impl ClassMetadataProvider for LazyClasspathProvider {
    fn load_class(&self, internal_name: &str) -> Option<LoadedClassMetadata> {
        self.load_class_result(internal_name).ok().flatten()
    }

    fn load_class_result(&self, internal_name: &str) -> Result<Option<LoadedClassMetadata>, String> {
        let Some(location) = self.locations.get(internal_name) else { return Ok(None); };
        let bytes = match location {
            ClassLocation::ArchiveEntry { archive_idx, entry_idx } => {
                let mut archive = self.archives[*archive_idx].0.lock().unwrap();
                let mut entry = archive.by_index(*entry_idx).map_err(|error| error.to_string())?;
                let mut buf = Vec::with_capacity(entry.size() as usize);
                entry.read_to_end(&mut buf).map_err(|error| error.to_string())?;
                buf
            }
            ClassLocation::LooseClassFile(path) => fs::read(path).map_err(|error| error.to_string())?,
        };
        let meta = classfile_meta::parse_class_metadata(&bytes)?;
        if meta.internal_name != internal_name {
            return Err(format!("class file contains wrong class: {}", meta.internal_name));
        }
        Ok(Some(meta))
    }
}

struct ScannedArchive {
    archive: ZipArchive<BufReader<fs::File>>,
    class_entries: Vec<(String, usize)>,
    java_sources: Vec<JavaSource>,
}

pub(crate) fn has_explicit_module_source(source_files: &[String]) -> bool {
    source_files.iter().any(|file| Path::new(file).file_name().and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("module-info.java")))
}

pub(crate) fn output_module_draw_error(output_dir: &str) -> Option<String> {
    let bytes = fs::read(Path::new(output_dir).join("module-info.class")).ok()?;
    classfile_meta::module_draw_error(&bytes)
}

pub(crate) fn output_module_error(output_dir: &str) -> Option<String> {
    let path = Path::new(output_dir).join("module-info.class");
    if !path.is_file() { return None; }
    let result = fs::read(&path).map_err(|error| error.to_string())
        .and_then(|bytes| classfile_meta::parse_class_metadata(&bytes));
    result.err().map(|error| format!("cannot access module-info: {error}"))
}

pub(crate) fn bad_member_on_classpath(classpath: &[String], requested: &str, uses_println: bool) -> Option<BadMemberClass> {
    let entries = classpath_entries(classpath);
    if entries.is_empty() || entries.iter().any(|entry| !entry.is_dir()
        || entry.join(format!("{requested}.java")).exists()
        || (uses_println && (entry.join("System.class").exists() || entry.join("System.java").exists()))) { return None; }
    let path = entries.iter().map(|entry| entry.join(format!("{requested}.class"))).find(|path| path.is_file())?;
    let metadata = classfile_meta::bad_member_class(&fs::read(path).ok()?)?;
    (metadata.name == requested).then_some(metadata)
}

pub(crate) fn missing_inherited_interface(classpath: &[String], requested: &str, uses_string: bool) -> Option<String> {
    let entries = classpath_entries(classpath);
    if entries.is_empty() || entries.iter().any(|entry| !entry.is_dir()
        || entry.join(format!("{requested}.java")).exists()
        || (uses_string && (entry.join("String.class").exists() || entry.join("String.java").exists()))) { return None; }
    let path = entries.iter().map(|entry| entry.join(format!("{requested}.class"))).find(|path| path.is_file())?;
    let (owner, interface) = classfile_meta::inherited_interface_class(&fs::read(path).ok()?)?;
    if owner != requested || entries.iter().any(|entry| entry.join(format!("{interface}.class")).exists()
        || entry.join(format!("{interface}.java")).exists()) { return None; }
    Some(interface)
}

pub(crate) fn ambiguous_return_on_classpath(classpath: &[String], requested: &str) -> Option<(String, bool)> {
    let entries = classpath_entries(classpath);
    if entries.is_empty() || entries.iter().any(|entry| !entry.is_dir()
        || entry.join(format!("{requested}.java")).exists()
        || ["Object", "String", "java/lang/Object", "java/lang/String"].iter().any(|name|
            entry.join(format!("{name}.class")).exists() || entry.join(format!("{name}.java")).exists())) { return None; }
    let path = entries.iter().map(|entry| entry.join(format!("{requested}.class"))).find(|path| path.is_file())?;
    let (owner, method, is_static) = classfile_meta::ambiguous_return_class(&fs::read(path).ok()?)?;
    (owner == requested).then_some((method, is_static))
}

fn ct_sym_release_code(java_version: u32) -> Option<char> {
    match java_version {
        5..=9 => char::from_digit(java_version, 10),
        10..=20 => Some((b'A' + (java_version - 10) as u8) as char),
        _ => None,
    }
}

pub(crate) fn build_class_catalog(
    classpath: &[String],
    source_files: &[String],
    java_version: u32,
) -> Result<(ClassCatalog, Vec<Result<JavaSource, String>>), Vec<String>> {
    let trace = std::env::var_os("RUSTY_JAVAC_TRACE").is_some();
    let profile = std::env::var_os("RUSTY_JAVAC_PROFILE").is_some();
    let mut prof_t = std::time::Instant::now();

    let mut ordered_items = Vec::new();
    let mut errors = Vec::new();
    let mut deferred_jmods = Vec::new();

    if let Some(java_home) = std::env::var_os("JAVA_HOME") {
        let home = PathBuf::from(java_home);
        let modules = home.join("jmods");
        if modules.is_dir() {
            let ct_sym = home.join("lib").join("ct.sym");
            let release_code = ct_sym_release_code(java_version).filter(|_| ct_sym.is_file());
            if let Some(code) = release_code {
                ordered_items.push(ClasspathItem::Archive {
                    path: ct_sym,
                    kind: ArchiveKind::CtSym(code),
                });
            }
            if let Ok(entries) = fs::read_dir(modules) {
                let mut paths = entries
                    .filter_map(Result::ok)
                    .map(|e| e.path())
                    .filter(|p| extension(p).as_deref() == Some("jmod"))
                    .collect::<Vec<_>>();
                paths.sort();
                for path in paths {
                    let item = ClasspathItem::Archive {
                        path,
                        kind: ArchiveKind::Jmod,
                    };
                    if release_code.is_some() {
                        deferred_jmods.push(item);
                    } else {
                        ordered_items.push(item);
                    }
                }
            }
        } else {
            // Java 8 distributes bootstrap APIs across several archives:
            // javax.crypto, for example, lives in jce.jar rather than rt.jar.
            for name in [
                "resources.jar",
                "rt.jar",
                "sunrsasign.jar",
                "jsse.jar",
                "jce.jar",
                "charsets.jar",
                "jfr.jar",
            ] {
                let path = home.join("jre/lib").join(name);
                if path.is_file() {
                    ordered_items.push(ClasspathItem::Archive {
                        path,
                        kind: ArchiveKind::Jar,
                    });
                }
            }
            if let Ok(entries) = fs::read_dir(home.join("jre/lib/ext")) {
                let mut paths = entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .filter(|path| extension(path).as_deref() == Some("jar"))
                    .collect::<Vec<_>>();
                paths.sort();
                for path in paths {
                    ordered_items.push(ClasspathItem::Archive {
                        path,
                        kind: ArchiveKind::Jar,
                    });
                }
            }
        }
    }

    for entry in classpath_entries(classpath) {
        if trace {
            eprintln!("TRACE scanning {}", entry.display());
        }
        collect_classpath_entry(&entry, &mut ordered_items, &mut errors);
    }
    ordered_items.extend(deferred_jmods);

    enum OrderedEntry {
        Archive(usize),
        Loose {
            path: PathBuf,
            fallback_internal_name: Option<String>,
        },
    }

    let mut archive_specs = Vec::new();
    let mut ordered_entries = Vec::new();
    let mut extra_java_paths = Vec::new();
    for item in ordered_items {
        match item {
            ClasspathItem::Archive { path, kind } => {
                let slot_idx = archive_specs.len();
                archive_specs.push((path, kind));
                ordered_entries.push(OrderedEntry::Archive(slot_idx));
            }
            ClasspathItem::LooseClass {
                path,
                fallback_internal_name,
            } => ordered_entries.push(OrderedEntry::Loose {
                path,
                fallback_internal_name,
            }),
            ClasspathItem::ClasspathJava { path } => extra_java_paths.push(path),
        }
    }

    let worker_count = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(4)
        .min(16)
        .max(1);
    let total_tasks = source_files.len() + archive_specs.len() + extra_java_paths.len();
    let threads = worker_count.min(total_tasks.max(1));

    let primary_slots: Vec<Mutex<Option<Result<JavaSource, String>>>> =
        (0..source_files.len()).map(|_| Mutex::new(None)).collect();
    let archive_slots: Vec<Mutex<Option<Result<ScannedArchive, String>>>> =
        (0..archive_specs.len()).map(|_| Mutex::new(None)).collect();
    let extra_java_slots: Vec<Mutex<Option<Result<JavaSource, String>>>> = (0..extra_java_paths
        .len())
        .map(|_| Mutex::new(None))
        .collect();

    let mut archive_order: Vec<usize> = (0..archive_specs.len()).collect();
    archive_order.sort_by_key(|&idx| {
        let name = archive_specs[idx]
            .0
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        match name {
            "ct.sym" => 0u8,
            "java.base.jmod" => 1u8,
            "java.desktop.jmod" => 2u8,
            _ => 3u8,
        }
    });
    let next_archive = AtomicUsize::new(0);
    let next_primary = AtomicUsize::new(0);
    let next_extra = AtomicUsize::new(0);

    std::thread::scope(|scope| {
        for _ in 0..threads {
            let next_archive = &next_archive;
            let next_primary = &next_primary;
            let next_extra = &next_extra;
            let archive_specs = &archive_specs;
            let archive_order = &archive_order;
            let archive_slots = &archive_slots;
            let primary_slots = &primary_slots;
            let extra_java_paths = &extra_java_paths;
            let extra_java_slots = &extra_java_slots;

            scope.spawn(move || {
                loop {
                    let pos = next_archive.fetch_add(1, Ordering::Relaxed);
                    if pos >= archive_order.len() {
                        break;
                    }
                    let idx = archive_order[pos];
                    let (ref path, kind) = archive_specs[idx];
                    let res = scan_archive_index(path, kind);
                    *archive_slots[idx].lock().unwrap() = Some(res);
                }
                loop {
                    let idx = next_primary.fetch_add(1, Ordering::Relaxed);
                    if idx >= source_files.len() {
                        break;
                    }
                    let path = &source_files[idx];
                    let res = match fs::read_to_string(path) {
                        Ok(src) => Ok(JavaSource::parse_new(path.clone(), src, true)),
                        Err(err) => Err(format!("failed to read {path}: {err}")),
                    };
                    *primary_slots[idx].lock().unwrap() = Some(res);
                }
                loop {
                    let idx = next_extra.fetch_add(1, Ordering::Relaxed);
                    if idx >= extra_java_paths.len() {
                        break;
                    }
                    let path = &extra_java_paths[idx];
                    let res = match fs::read_to_string(path) {
                        Ok(src) => Ok(JavaSource::parse_new(
                            path.display().to_string(),
                            src,
                            false,
                        )),
                        Err(err) => Err(format!(
                            "failed to read classpath source {}: {err}",
                            path.display()
                        )),
                    };
                    *extra_java_slots[idx].lock().unwrap() = Some(res);
                }
            });
        }
    });
    if profile {
        eprintln!(
            "PROFILE\tcatalog_scan_parse\t{:.3}\tarchives={}\tsources={}",
            prof_t.elapsed().as_secs_f64() * 1000.0,
            archive_specs.len(),
            source_files.len()
        );
        prof_t = std::time::Instant::now();
    }

    let mut catalog = ClassCatalog::platform();
    let mut locations: HashMap<String, ClassLocation> = HashMap::new();
    let mut archives: Vec<ArchiveSlot> = Vec::with_capacity(archive_specs.len());
    let mut lazy_names: Vec<String> = Vec::new();
    let mut classpath_sources: Vec<JavaSource> = Vec::new();
    let mut scanned_slots: Vec<Option<Result<ScannedArchive, String>>> = archive_slots
        .into_iter()
        .map(|slot| Some(slot.into_inner().unwrap().unwrap()))
        .collect();

    for entry in ordered_entries {
        match entry {
            OrderedEntry::Archive(slot_idx) => match scanned_slots[slot_idx].take().unwrap() {
                Ok(mut scanned) => {
                    let archive_idx = archives.len();
                    archives.push(ArchiveSlot(Mutex::new(scanned.archive)));
                    lazy_names.reserve(scanned.class_entries.len());
                    for (internal_name, entry_idx) in scanned.class_entries {
                        if !locations.contains_key(&internal_name) {
                            locations.insert(
                                internal_name.clone(),
                                ClassLocation::ArchiveEntry {
                                    archive_idx,
                                    entry_idx,
                                },
                            );
                            lazy_names.push(internal_name);
                        }
                    }
                    classpath_sources.append(&mut scanned.java_sources);
                }
                Err(err) => errors.push(err),
            },
            OrderedEntry::Loose {
                path,
                fallback_internal_name,
            } => {
                if let Some(internal_name) = fallback_internal_name {
                    if !locations.contains_key(&internal_name) {
                        locations.insert(internal_name.clone(), ClassLocation::LooseClassFile(path));
                        lazy_names.push(internal_name);
                    }
                } else {
                    match fs::read(&path) {
                        Ok(bytes) => match classfile_meta::parse_class_metadata(&bytes) {
                            Ok(meta) => {
                                if !locations.contains_key(&meta.internal_name) {
                                    catalog.insert_class_metadata(meta);
                                }
                            }
                            Err(err) => errors.push(format!(
                                "failed to read class metadata from {}: {err}",
                                path.display()
                            )),
                        },
                        Err(err) => errors.push(format!(
                            "failed to read class file {}: {err}",
                            path.display()
                        )),
                    }
                }
            }
        }
    }

    for slot in extra_java_slots {
        match slot.into_inner().unwrap().unwrap() {
            Ok(src) => classpath_sources.push(src),
            Err(err) => errors.push(err),
        }
    }

    let primary_results: Vec<Result<JavaSource, String>> = primary_slots
        .into_iter()
        .map(|slot| slot.into_inner().unwrap().unwrap())
        .collect();

    let mut source_type_names = Vec::new();
    for src in &classpath_sources {
        source_type_names.extend(source::type_names(&src.parse));
    }
    for res in &primary_results {
        if let Ok(src) = res {
            source_type_names.extend(source::type_names(&src.parse));
        }
    }

    let lazy_count = lazy_names.len();
    if profile {
        eprintln!(
            "PROFILE\tcatalog_merge_locations\t{:.3}\tlazy_classes={}",
            prof_t.elapsed().as_secs_f64() * 1000.0,
            lazy_count
        );
        prof_t = std::time::Instant::now();
    }
    catalog.insert_lazy_classes_bulk(lazy_names);
    if profile {
        eprintln!(
            "PROFILE\tcatalog_insert_lazy_bulk\t{:.3}",
            prof_t.elapsed().as_secs_f64() * 1000.0
        );
        prof_t = std::time::Instant::now();
    }
    catalog.set_metadata_provider(Arc::new(LazyClasspathProvider {
        archives,
        locations,
    }));

    for name in &source_type_names {
        catalog.insert_internal_class(name);
    }

    if trace {
        eprintln!("TRACE registering source members");
    }
    if !classpath_sources.is_empty() {
        source::register_members(&mut catalog, &mut errors, &classpath_sources);
    }
    let primary_refs: Vec<&JavaSource> = primary_results
        .iter()
        .filter_map(|r| r.as_ref().ok())
        .collect();
    if !primary_refs.is_empty() {
        source::register_members_refs(&mut catalog, &mut errors, &primary_refs);
    }
    if profile {
        eprintln!(
            "PROFILE\tcatalog_register_source_members\t{:.3}\tsource_types={}",
            prof_t.elapsed().as_secs_f64() * 1000.0,
            source_type_names.len()
        );
    }
    catalog.mark_classes_loaded(source_type_names);

    if errors.is_empty() {
        Ok((catalog, primary_results))
    } else {
        Err(errors)
    }
}

fn scan_archive_index(path: &Path, kind: ArchiveKind) -> Result<ScannedArchive, String> {
    let file = fs::File::open(path)
        .map_err(|error| format!("failed to open jar {}: {}", path.display(), error))?;
    let mut archive = ZipArchive::new(BufReader::with_capacity(64 * 1024, file))
        .map_err(|error| format!("failed to read jar {}: {}", path.display(), error))?;

    let mut class_entries = Vec::with_capacity(archive.len());
    let mut java_indices = Vec::new();

    for index in 0..archive.len() {
        let Some(raw_name) = archive.name_for_index(index) else {
            continue;
        };
        if let Some(internal_name) = internal_name_from_entry(raw_name, kind) {
            class_entries.push((internal_name, index));
        } else if raw_name.ends_with(".java") {
            java_indices.push((index, raw_name.replace('\\', "/")));
        }
    }

    let mut java_sources = Vec::with_capacity(java_indices.len());
    for (index, entry_name) in java_indices {
        let mut entry = archive.by_index(index).map_err(|error| {
            format!(
                "failed to read entry {} from jar {}: {}",
                index,
                path.display(),
                error
            )
        })?;
        let mut source = String::new();
        entry.read_to_string(&mut source).map_err(|error| {
            format!(
                "failed to read source {} from jar {}: {}",
                entry_name,
                path.display(),
                error
            )
        })?;
        java_sources.push(JavaSource::parse_new(
            format!("{}!{}", path.display(), entry_name),
            source,
            false,
        ));
    }

    Ok(ScannedArchive {
        archive,
        class_entries,
        java_sources,
    })
}

fn internal_name_from_entry(raw_name: &str, kind: ArchiveKind) -> Option<String> {
    let entry_name = if raw_name.contains('\\') {
        Cow::Owned(raw_name.replace('\\', "/"))
    } else {
        Cow::Borrowed(raw_name)
    };
    if let ArchiveKind::CtSym(code) = kind {
        let (versions, rest) = entry_name.split_once('/')?;
        if !versions.chars().any(|c| c == code) {
            return None;
        }
        let (_module, rel) = rest.split_once('/')?;
        if !rel.ends_with(".sig") || rel.ends_with("module-info.sig") {
            return None;
        }
        let stripped = rel.strip_suffix(".sig")?;
        return (!stripped.is_empty()).then(|| stripped.to_string());
    }
    let rel = match kind {
        ArchiveKind::Jmod => entry_name.strip_prefix("classes/")?,
        ArchiveKind::Jar => entry_name.as_ref(),
        ArchiveKind::CtSym(_) => unreachable!(),
    };
    if !rel.ends_with(".class")
        || rel.ends_with("module-info.class")
        || rel.starts_with("META-INF/versions/")
    {
        return None;
    }
    let stripped = rel.strip_suffix(".class")?;
    if stripped.is_empty() {
        return None;
    }
    Some(stripped.to_string())
}

fn collect_classpath_entry(path: &Path, items: &mut Vec<ClasspathItem>, errors: &mut Vec<String>) {
    if !path.exists() {
        errors.push(format!("classpath entry not found: {}", path.display()));
        return;
    }
    if path.is_dir() {
        collect_directory(path, path, items, errors);
    } else {
        match extension(path).as_deref() {
            Some("class") => items.push(ClasspathItem::LooseClass {
                path: path.to_path_buf(),
                fallback_internal_name: None,
            }),
            Some("jar") => items.push(ClasspathItem::Archive {
                path: path.to_path_buf(),
                kind: ArchiveKind::Jar,
            }),
            Some("jmod") => items.push(ClasspathItem::Archive {
                path: path.to_path_buf(),
                kind: ArchiveKind::Jmod,
            }),
            Some("java") => items.push(ClasspathItem::ClasspathJava {
                path: path.to_path_buf(),
            }),
            _ => {}
        }
    }
}

fn collect_directory(
    root: &Path,
    directory: &Path,
    items: &mut Vec<ClasspathItem>,
    errors: &mut Vec<String>,
) {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) => {
            errors.push(format!(
                "failed to read classpath directory {}: {}",
                directory.display(),
                error
            ));
            return;
        }
    };

    for entry in entries {
        match entry {
            Ok(entry) => {
                let path = entry.path();
                if path.is_dir() {
                    collect_directory(root, &path, items, errors);
                } else {
                    match extension(&path).as_deref() {
                        Some("class") => items.push(ClasspathItem::LooseClass {
                            fallback_internal_name: fallback_internal_name(root, &path),
                            path,
                        }),
                        Some("jar") => items.push(ClasspathItem::Archive {
                            path,
                            kind: ArchiveKind::Jar,
                        }),
                        Some("jmod") => items.push(ClasspathItem::Archive {
                            path,
                            kind: ArchiveKind::Jmod,
                        }),
                        Some("java") => items.push(ClasspathItem::ClasspathJava { path }),
                        _ => {}
                    }
                }
            }
            Err(error) => errors.push(format!(
                "failed to read entry in {}: {}",
                directory.display(),
                error
            )),
        }
    }
}

fn extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
}

fn fallback_internal_name(root: &Path, path: &Path) -> Option<String> {
    if extension(path).as_deref() != Some("class") {
        return None;
    }

    let relative_path = path.strip_prefix(root).ok()?;
    let mut internal_name = PathBuf::new();
    internal_name.push(relative_path);
    internal_name.set_extension("");
    Some(path_to_internal_name(&internal_name))
}

fn path_to_internal_name(path: &Path) -> String {
    path.components()
        .filter_map(|component| component.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/")
}

fn classpath_entries(classpath: &[String]) -> Vec<PathBuf> {
    classpath
        .iter()
        .flat_map(|entry| std::env::split_paths(entry))
        .filter(|path| !path.as_os_str().is_empty())
        .collect()
}
