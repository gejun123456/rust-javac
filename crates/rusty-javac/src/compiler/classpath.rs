mod archive_reader;
#[path = "classpath/classfile_meta.rs"]
mod classfile_meta;
#[path = "classpath/source.rs"]
mod source;
#[path = "classpath/cache.rs"]
pub(crate) mod cache;

use self::archive_reader::ArchiveReader;
pub(crate) use self::source::JavaSource;
pub(crate) use self::classfile_meta::{BadMemberClass, BadMemberKind};
pub(crate) use self::source::register_scoped_type;
use crate::call_resolver::{ClassCatalog, ClassMetadataProvider, LoadedClassMetadata};
use crate::call_resolver::BinaryNameIndex;
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use zip::ZipArchive;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ArchiveKind {
    Jar,
    PlatformJar,
    Jmod,
    PlatformJmod,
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

struct ArchiveSlot {
    reader: Mutex<ZipArchive<ArchiveReader>>,
    platform: bool,
    // Cache raw metadata only. Each catalog gets its own copy before applying
    // source overrides, parameter-name policy or generic substitutions.
    metadata: Option<Mutex<HashMap<usize, LoadedClassMetadata>>>,
}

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
    archives: Vec<Arc<ArchiveSlot>>,
    locations: Arc<HashMap<String, ClassLocation>>,
    profile: bool,
}

// Cache only immutable names/locations. Archive handles are rebuilt from this
// request's validated snapshots; weak identities cannot pin evicted ZIP data.
struct ClasspathIndex {
    locations: Arc<HashMap<String, ClassLocation>>,
    names: Arc<BinaryNameIndex>,
}

enum IndexKey {
    Archive {
        slot: Weak<ArchiveSlot>,
        entries: Arc<Vec<(String, usize)>>,
    },
    Loose(PathBuf, String),
}

impl IndexKey {
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Archive { slot: a, entries: ae }, Self::Archive { slot: b, entries: be }) => {
                // Repacking may change ZIP bytes while leaving every binary
                // name and entry position intact. Only that immutable mapping
                // is reused; metadata is read from this request's archive slot.
                Weak::ptr_eq(a, b) || ae == be
            },
            (Self::Loose(a, an), Self::Loose(b, bn)) => a == b && an == bn,
            _ => false,
        }
    }
}

impl ClassMetadataProvider for LazyClasspathProvider {
    fn load_class(&self, internal_name: &str) -> Option<LoadedClassMetadata> {
        self.load_class_result(internal_name).ok().flatten()
    }

    fn load_class_result(&self, internal_name: &str) -> Result<Option<LoadedClassMetadata>, String> {
        let Some(location) = self.locations.get(internal_name) else { return Ok(None); };
        let meta = match location {
            ClassLocation::ArchiveEntry { archive_idx, entry_idx } => {
                let slot = &self.archives[*archive_idx];
                let cached = slot.metadata.as_ref().and_then(|cache| cache.lock().unwrap().get(entry_idx).cloned());
                let mut meta = if let Some(meta) = cached { meta } else {
                    let buf = {
                        let mut archive = slot.reader.lock().unwrap();
                        let mut entry = archive.by_index(*entry_idx).map_err(|error| error.to_string())?;
                        let mut buf = Vec::with_capacity(entry.size() as usize);
                        entry.read_to_end(&mut buf).map_err(|error| error.to_string())?;
                        buf
                    };
                    // Parsing is CPU work and does not touch the ZIP reader.
                    // Keep it outside the archive lock, including in cold mode.
                    let meta = classfile_meta::parse_class_metadata(&buf)?;
                    if let Some(cache) = &slot.metadata { cache.lock().unwrap().insert(*entry_idx, meta.clone()); }
                    meta
                };
                if !slot.platform {
                    meta.preview_feature = false;
                    meta.preview_members.clear();
                }
                meta
            }
            ClassLocation::LooseClassFile(path) => {
                let start = self.profile.then(std::time::Instant::now);
                let mut meta = classfile_meta::parse_class_metadata(&fs::read(path).map_err(|error| error.to_string())?)?;
                if let Some(start) = start {
                    eprintln!("PROFILE\tloose_metadata\t{:.3}\tclass={internal_name}", start.elapsed().as_secs_f64() * 1000.0);
                }
                meta.preview_feature = false;
                meta.preview_members.clear();
                meta
            }
        };
        // javac applies its internal PreviewFeature marker to platform APIs,
        // not to ordinary classpath libraries that happen to carry it.
        if meta.internal_name != internal_name {
            return Err(format!("class file contains wrong class: {}", meta.internal_name));
        }
        if meta.preview_feature {
            return Err(format!("preview API {} is not supported without --enable-preview", internal_name.replace('/', ".")));
        }
        Ok(Some(meta))
    }
}

#[derive(Clone)]
struct ScannedArchive {
    archive: Arc<ArchiveSlot>,
    class_entries: Arc<Vec<(String, usize)>>,
    java_sources: Vec<JavaSource>,
}

pub(crate) fn has_explicit_module_source(source_files: &[String]) -> bool {
    source_files.iter().any(|file| is_module_source(file))
}

pub(super) fn is_module_source(file: &str) -> bool {
    Path::new(file).file_name().and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("module-info.java"))
}

/// Index only the platform archives selected for this compilation. In particular,
/// --release must not resolve a requires directive against a newer host JDK.
#[derive(Default)]
pub(super) struct PlatformModules(HashMap<String, (Arc<ArchiveSlot>, usize)>);

impl PlatformModules {
    fn index(&mut self, path: &Path, kind: ArchiveKind, slot: &Arc<ArchiveSlot>) {
        match kind {
            ArchiveKind::PlatformJmod => {
                if let Some(name) = path.file_stem().and_then(|s| s.to_str())
                    && let Some(index) = slot.reader.lock().unwrap().index_for_name("classes/module-info.class")
                {
                    self.0.insert(name.to_owned(), (slot.clone(), index));
                }
            }
            ArchiveKind::CtSym(code) => {
                let reader = slot.reader.lock().unwrap();
                for index in 0..reader.len() {
                    if let Some(path) = reader.name_for_index(index)
                        && let Some(prefix) = path.strip_suffix("/module-info.sig")
                        && let Some((versions, name)) = prefix.split_once('/')
                        && versions.contains(code)
                    {
                        self.0.insert(name.to_owned(), (slot.clone(), index));
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn load(&self, name: &str) -> Result<rust_asm::nodes::ModuleNode, String> {
        let (slot, index) = self.0.get(name).ok_or_else(|| format!("module not found: {name}"))?;
        let mut bytes = Vec::new();
        slot.reader.lock().unwrap().by_index(*index).map_err(|e| e.to_string())?
            .read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        rust_asm::class_reader::ClassReader::new(&bytes).to_class_node()
            .map_err(|e| format!("cannot read module {name}: {e}"))?
            .module.filter(|module| module.name == name)
            .ok_or_else(|| format!("invalid descriptor for module {name}"))
    }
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
        10..=35 => Some((b'A' + (java_version - 10) as u8) as char),
        _ => None,
    }
}

fn installed_java_version(home: &Path) -> Option<u32> {
    let release = fs::read_to_string(home.join("release")).ok()?;
    let value = release.lines().find_map(|line| line.strip_prefix("JAVA_VERSION="))?;
    let value = value.trim().trim_matches('"');
    value.strip_prefix("1.").unwrap_or(value)
        .split(['.', '-', '+', '_'])
        .next()?
        .parse().ok()
}

pub(crate) fn build_class_catalog(
    classpath: &[String],
    source_files: &[String],
    java_version: u32,
    use_host_platform: bool,
    cache: Option<&cache::ArchiveCache>,
    descriptor: Option<&mut super::module_descriptor::ModuleSource>,
) -> Result<(ClassCatalog, Vec<Result<JavaSource, String>>), Vec<String>> {
    let trace = std::env::var_os("RUSTY_JAVAC_TRACE").is_some();
    let profile = std::env::var_os("RUSTY_JAVAC_PROFILE").is_some();
    let mut prof_t = std::time::Instant::now();

    let mut ordered_items = Vec::new();
    let mut errors = Vec::new();
    let mut deferred_jmods = Vec::new();
    let mut needs_release_symbols = false;
    let mut has_platform_archives = false;

    if let Some(java_home) = std::env::var_os("JAVA_HOME") {
        let home = PathBuf::from(java_home);
        let installed_version = installed_java_version(&home);
        if let Some(installed) = installed_version
            && java_version > installed
        {
            return Err(vec![format!(
                "Java {java_version} requires a JDK {java_version} or newer for platform APIs; JAVA_HOME points to JDK {installed}"
            )]);
        }
        needs_release_symbols = !use_host_platform
            && installed_version != Some(java_version);
        let modules = home.join("jmods");
        let ct_sym = home.join("lib").join("ct.sym");
        if needs_release_symbols && !ct_sym.is_file() {
            return Err(vec![format!(
                "JAVA_HOME does not provide Java {java_version} platform signatures in lib/ct.sym; install a JDK with symbols for the requested release"
            )]);
        }
        if modules.is_dir() {
            has_platform_archives = true;
            let release_code = ct_sym_release_code(java_version)
                .filter(|_| !use_host_platform && ct_sym.is_file());
            if let Some(code) = release_code {
                ordered_items.push(ClasspathItem::Archive {
                    path: ct_sym,
                    kind: ArchiveKind::CtSym(code),
                });
            }
            // A historical release must use ct.sym exclusively or fail below.
            // Its host jmods cannot contribute types, so never scan them.
            if !needs_release_symbols && let Ok(entries) = fs::read_dir(modules) {
                let mut paths = entries
                    .filter_map(Result::ok)
                    .map(|e| e.path())
                    .filter(|p| extension(p).as_deref() == Some("jmod"))
                    .collect::<Vec<_>>();
                paths.sort();
                for path in paths {
                    let item = ClasspathItem::Archive {
                        path,
                        kind: ArchiveKind::PlatformJmod,
                    };
                    if release_code.is_some() {
                        deferred_jmods.push(item);
                    } else {
                        ordered_items.push(item);
                    }
                }
            }
        } else {
            has_platform_archives = home.join("jre/lib/rt.jar").is_file();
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
                        kind: ArchiveKind::PlatformJar,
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
                        kind: ArchiveKind::PlatformJar,
                    });
                }
            }
        }
    }

    let scan_start = std::time::Instant::now();
    for entry in classpath_entries(classpath) {
        if trace {
            eprintln!("TRACE scanning {}", entry.display());
        }
        collect_classpath_entry(&entry, &mut ordered_items, &mut errors);
    }
    if profile {
        eprintln!("PROFILE\tclasspath_enumerate\t{:.3}\titems={}", scan_start.elapsed().as_secs_f64() * 1000.0, ordered_items.len());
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
                    let start = profile.then(std::time::Instant::now);
                    let res = match cache {
                        Some(cache) => cache.scan(path, kind, java_version),
                        None => scan_archive_index(path, kind, java_version),
                    };
                    if let Some(start) = start {
                        eprintln!("PROFILE\tarchive_scan\t{:.3}\t{}", start.elapsed().as_secs_f64() * 1000.0, path.display());
                    }
                    *archive_slots[idx].lock().unwrap() = Some(res);
                }
                loop {
                    let idx = next_primary.fetch_add(1, Ordering::Relaxed);
                    if idx >= source_files.len() {
                        break;
                    }
                    let path = &source_files[idx];
                    let res = match fs::read_to_string(path) {
                        Ok(src) => Ok(match cache {
                            Some(cache) => cache.primary(path.clone(), src, java_version),
                            None => JavaSource::parse_new(path.clone(), src, true, java_version),
                        }),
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
                            java_version,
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

    let mut locations: HashMap<String, ClassLocation> = HashMap::new();
    let mut archives: Vec<Arc<ArchiveSlot>> = Vec::with_capacity(archive_specs.len());
    let mut lazy_names: Vec<String> = Vec::new();
    let mut classpath_sources: Vec<JavaSource> = Vec::new();
    let mut scanned_slots: Vec<Option<Result<ScannedArchive, String>>> = archive_slots
        .into_iter()
        .map(|slot| Some(slot.into_inner().unwrap().unwrap()))
        .collect();
    // Historical platform signatures are the complete API for that release.
    // Filling missing types from the host JDK would silently accept APIs that
    // cannot run on the requested release. A JDK's own release has no .sig
    // entries in ct.sym, so its platform jmods remain necessary in that case.
    let has_release_symbols = archive_specs.iter().enumerate().any(|(index, (_, kind))| {
        matches!(kind, ArchiveKind::CtSym(_))
            && scanned_slots[index]
                .as_ref()
                .is_some_and(|result| result.as_ref().is_ok_and(|scan| !scan.class_entries.is_empty()))
    });
    if needs_release_symbols && !has_release_symbols {
        return Err(vec![format!(
            "JAVA_HOME does not provide Java {java_version} platform signatures in lib/ct.sym; install a JDK with symbols for the requested release"
        )]);
    }
    // The built-in fallback includes types such as java.lang.Record. Whenever
    // real SDK metadata exists, including a current JDK 8 rt.jar, all platform
    // types must come from that SDK rather than making newer stubs appear to
    // exist. Keep the fallback only for the library's SDK-free mode.
    let mut catalog = if has_platform_archives {
        ClassCatalog::default()
    } else {
        ClassCatalog::platform()
    };

    let cwd = std::env::current_dir().ok();
    // Archive snapshots can be shared, but a module's readable packages depend
    // on the current descriptor. Never reuse the ordinary classpath name index.
    let mut modules = descriptor.as_ref().map(|_| PlatformModules::default());
    let index_key = if descriptor.is_none() && cache.is_some() && has_platform_archives && errors.is_empty() {
        let mut key = Vec::new();
        let mut eligible = true;
        for entry in &ordered_entries {
            match entry {
                OrderedEntry::Archive(slot) => {
                    if has_release_symbols && matches!(archive_specs[*slot].1, ArchiveKind::PlatformJmod) { continue; }
                    match scanned_slots[*slot].as_ref().unwrap() {
                        Ok(scan) => key.push(IndexKey::Archive {
                            slot: Arc::downgrade(&scan.archive),
                            entries: scan.class_entries.clone(),
                        }),
                        Err(_) => { eligible = false; break; }
                    }
                }
                OrderedEntry::Loose { path, fallback_internal_name: Some(name) } => {
                    if let Some(cwd) = &cwd { key.push(IndexKey::Loose(cwd.join(path), name.clone())); }
                    else { eligible = false; break; }
                }
                // Explicit .class inputs obtain their name from current file
                // contents, so continue using the uncached eager path.
                OrderedEntry::Loose { .. } => { eligible = false; break; }
            }
        }
        eligible.then_some(key)
    } else { None };
    let cached_index = index_key.as_ref().and_then(|key| cache.unwrap().index(key));

    for entry in ordered_entries {
        match entry {
            OrderedEntry::Archive(slot_idx) => {
                if has_release_symbols && matches!(archive_specs[slot_idx].1, ArchiveKind::PlatformJmod) {
                    continue;
                }
                match scanned_slots[slot_idx].take().unwrap() {
                Ok(mut scanned) => {
                    if let Some(modules) = &mut modules {
                        // A named module does not read the unnamed classpath.
                        if !scanned.archive.platform { continue; }
                        let (path, kind) = &archive_specs[slot_idx];
                        modules.index(path, *kind, &scanned.archive);
                    }
                    let archive_idx = archives.len();
                    archives.push(scanned.archive);
                    if cached_index.is_none() {
                    lazy_names.reserve(scanned.class_entries.len());
                    for (internal_name, entry_idx) in scanned.class_entries.iter() {
                        if !locations.contains_key(internal_name) {
                            locations.insert(
                                internal_name.clone(),
                                ClassLocation::ArchiveEntry {
                                    archive_idx,
                                    entry_idx: *entry_idx,
                                },
                            );
                            lazy_names.push(internal_name.clone());
                        }
                    }
                    }
                    classpath_sources.append(&mut scanned.java_sources);
                }
                Err(err) => errors.push(err),
                }
            },
            OrderedEntry::Loose {
                path,
                fallback_internal_name,
            } => {
                if descriptor.is_some() { continue; }
                if let Some(internal_name) = fallback_internal_name {
                    if cached_index.is_none() && !locations.contains_key(&internal_name) {
                        let path = if index_key.is_some() { cwd.as_ref().unwrap().join(path) } else { path };
                        locations.insert(internal_name.clone(), ClassLocation::LooseClassFile(path));
                        lazy_names.push(internal_name);
                    }
                } else {
                    match fs::read(&path) {
                        Ok(bytes) => match classfile_meta::parse_class_metadata(&bytes) {
                            Ok(mut meta) => {
                                meta.preview_feature = false;
                                meta.preview_members.clear();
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
            Ok(src) if descriptor.is_none() => classpath_sources.push(src),
            Ok(_) => {}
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

    let lazy_count = cached_index.as_ref().map_or(lazy_names.len(), |index| index.locations.len());
    if profile {
        eprintln!(
            "PROFILE\tcatalog_merge_locations\t{:.3}\tlazy_classes={}",
            prof_t.elapsed().as_secs_f64() * 1000.0,
            lazy_count
        );
        prof_t = std::time::Instant::now();
    }
    let locations = if let Some(key) = index_key {
        let index = if let Some(index) = &cached_index { index.clone() } else {
            let index = Arc::new(ClasspathIndex {
                locations: Arc::new(locations),
                names: Arc::new(BinaryNameIndex::new(lazy_names)),
            });
            if errors.is_empty() { cache.unwrap().store_index(key, index.clone()); }
            index
        };
        catalog = ClassCatalog::from_binary_index(index.names.clone());
        index.locations.clone()
    } else if let (Some(descriptor), Some(modules)) = (descriptor, modules) {
        if !errors.is_empty() { return Err(errors); }
        let packages = descriptor.bind_platform(&modules)?;
        catalog.insert_module_classes_bulk(lazy_names, packages);
        Arc::new(locations)
    } else {
        catalog.insert_lazy_classes_bulk(lazy_names);
        Arc::new(locations)
    };
    if profile {
        eprintln!(
            "PROFILE\tcatalog_insert_lazy_bulk\t{:.3}\tindex_hit={}",
            prof_t.elapsed().as_secs_f64() * 1000.0,
            cached_index.is_some()
        );
        prof_t = std::time::Instant::now();
    }
    catalog.set_metadata_provider(Arc::new(LazyClasspathProvider {
        archives,
        locations,
        profile,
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

fn scan_archive_index(path: &Path, kind: ArchiveKind, source_version: u32) -> Result<ScannedArchive, String> {
    let file = fs::File::open(path)
        .map_err(|error| format!("failed to open jar {}: {}", path.display(), error))?;
    scan_archive_reader(path, kind, source_version, ArchiveReader::file(file), false)
}

fn scan_archive_reader(path: &Path, kind: ArchiveKind, source_version: u32, reader: ArchiveReader, cached: bool) -> Result<ScannedArchive, String> {
    let mut archive = ZipArchive::new(reader)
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
            source_version,
        ));
    }

    Ok(ScannedArchive {
        archive: Arc::new(ArchiveSlot {
            reader: Mutex::new(archive),
            platform: matches!(kind, ArchiveKind::CtSym(_) | ArchiveKind::PlatformJmod | ArchiveKind::PlatformJar),
            metadata: cached.then(|| Mutex::new(HashMap::new())),
        }),
        class_entries: Arc::new(class_entries),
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
        ArchiveKind::Jmod | ArchiveKind::PlatformJmod => entry_name.strip_prefix("classes/")?,
        ArchiveKind::Jar | ArchiveKind::PlatformJar => entry_name.as_ref(),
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
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        // javac permits optional build outputs on the classpath even before
        // they exist, such as an empty Kotlin compilation output directory.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            errors.push(format!(
                "failed to read classpath metadata {}: {error}",
                path.display()
            ));
            return;
        }
    };
    if metadata.is_dir() {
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
                let is_directory = entry.file_type()
                    .map(|kind| if kind.is_symlink() { path.is_dir() } else { kind.is_dir() })
                    .unwrap_or_else(|_| path.is_dir());
                if is_directory {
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
