//! Session-local immutable input snapshots. A hit requires byte-for-byte
//! equality, including when a file is replaced without changing size or mtime.
//! Always re-enumerate directories and read loose files from the current path.
use super::*;
use crate::parser::Parse;
use std::io::{self, Cursor, Seek};
use std::sync::RwLock;

const MAX_ARCHIVES: usize = 256;
const MAX_BYTES: usize = 256 * 1024 * 1024;
const MAX_INDICES: usize = 8;
const MAX_INDEX_CLASSES: usize = 512 * 1024;
const MAX_SOURCE_BYTES: usize = 8 * 1024 * 1024;
const MAX_SOURCES: usize = 2048;
const COMPARE_WINDOW: usize = 512 * 1024;

fn same_contents(file: &mut fs::File, previous: &[u8]) -> io::Result<bool> {
    let mut buf = vec![0; previous.len().min(COMPARE_WINDOW)];
    for chunk in previous.chunks(COMPARE_WINDOW) {
        let window = &mut buf[..chunk.len()];
        file.read_exact(window)?;
        if window != chunk {
            return Ok(false);
        }
    }
    // The file may have grown since the size check.
    Ok(file.read(&mut [0])? == 0)
}

#[derive(Default)]
struct Sources {
    // Parsing depends only on the input text and the language level. Neither
    // file names, catalog-dependent resolution nor diagnostics are reusable.
    trees: HashMap<String, (u32, Parse, bool)>,
    bytes: usize,
}

struct Entry {
    path: PathBuf,
    label: PathBuf,
    kind: ArchiveKind,
    version: u32,
    bytes: Arc<[u8]>,
    scan: ScannedArchive,
    used: u64,
}

#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    bytes: usize,
    clock: u64,
}

struct CachedIndex {
    key: Vec<IndexKey>,
    index: Arc<ClasspathIndex>,
    used: u64,
}

#[derive(Default)]
struct IndexState {
    entries: Vec<CachedIndex>,
    classes: usize,
    clock: u64,
}

impl IndexState {
    fn remove(&mut self, index: usize) {
        self.classes -= self.entries.swap_remove(index).index.locations.len();
    }
}

#[derive(Default)]
pub(crate) struct ArchiveCache {
    archives: Mutex<State>,
    index: Mutex<IndexState>,
    sources: RwLock<Sources>,
}

impl ArchiveCache {
    pub(super) fn primary(&self, label: String, source: String, version: u32) -> JavaSource {
        if let Some((v, parse, requires_java15)) = self.sources.read().unwrap().trees.get(&source)
            && *v == version
        {
            return JavaSource {
                label,
                source,
                parse: parse.clone(),
                is_primary: true,
                requires_java15: *requires_java15,
            };
        }
        let result = JavaSource::parse_new(label, source, true, version);
        if result.source.len() <= MAX_SOURCE_BYTES && result.parse.errors.is_empty() {
            let mut state = self.sources.write().unwrap();
            let expired = if state.bytes + result.source.len() > MAX_SOURCE_BYTES
                || state.trees.len() >= MAX_SOURCES
            {
                Some(std::mem::take(&mut *state))
            } else {
                None
            };
            if state
                .trees
                .insert(
                    result.source.clone(),
                    (version, result.parse.clone(), result.requires_java15),
                )
                .is_none()
            {
                state.bytes += result.source.len();
            }
            drop(state);
            drop(expired);
        }
        result
    }

    pub(super) fn index(&self, key: &[IndexKey]) -> Option<Arc<ClasspathIndex>> {
        let mut state = self.index.lock().unwrap();
        state.clock += 1;
        let clock = state.clock;
        state
            .entries
            .iter_mut()
            .find(|entry| {
                entry.key.len() == key.len() && entry.key.iter().zip(key).all(|(a, b)| a.same(b))
            })
            .map(|entry| {
                entry.used = clock;
                entry.index.clone()
            })
    }

    pub(super) fn store_index(&self, key: Vec<IndexKey>, index: Arc<ClasspathIndex>) {
        let classes = index.locations.len();
        if classes > MAX_INDEX_CLASSES {
            return;
        }
        let mut state = self.index.lock().unwrap();
        if let Some(position) = state.entries.iter().position(|entry| {
            entry.key.len() == key.len() && entry.key.iter().zip(&key).all(|(a, b)| a.same(b))
        }) {
            state.remove(position);
        }
        while !state.entries.is_empty()
            && (state.entries.len() >= MAX_INDICES || state.classes + classes > MAX_INDEX_CLASSES)
        {
            let oldest = state
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, entry)| entry.used)
                .unwrap()
                .0;
            state.remove(oldest);
        }
        state.clock += 1;
        let used = state.clock;
        state.classes += classes;
        state.entries.push(CachedIndex { key, index, used });
    }

    pub(super) fn scan(
        &self,
        path: &Path,
        kind: ArchiveKind,
        version: u32,
    ) -> Result<ScannedArchive, String> {
        // Resolve relative classpaths for every request; a session may compile
        // projects in different working directories.
        let key = std::env::current_dir()
            .map_err(|error| error.to_string())?
            .join(path);
        // Open the current path on every request (including symlink targets),
        // but avoid canonicalize's extra open/close and metadata round trips.
        // Full content equality, rather than path identity or timestamps,
        // remains the condition for reusing archive data.
        let mut file = fs::File::open(&key)
            .map_err(|error| format!("failed to open jar {}: {error}", path.display()))?;
        let size = file.metadata().map_err(|error| error.to_string())?.len();
        if size > MAX_BYTES as u64 {
            return scan_archive_reader(path, kind, version, ArchiveReader::file(file), false);
        }
        let cached = {
            let mut state = self.archives.lock().unwrap();
            state.clock += 1;
            let clock = state.clock;
            state
                .entries
                .iter_mut()
                .find(|e| {
                    e.path == key
                        && e.bytes.len() as u64 == size
                        && e.label == path
                        && e.kind == kind
                        && (e.version == version || e.scan.java_sources.is_empty())
                })
                .map(|entry| {
                    entry.used = clock;
                    (entry.bytes.clone(), entry.scan.clone())
                })
        };
        // Compare a window at a time outside the lock. Even ct.sym can be
        // replaced between requests. Avoid allocating and dirtying another
        // entire archive on a hit, without relying on metadata for equality.
        if let Some((previous, scan)) = cached {
            if same_contents(&mut file, &previous)
                .map_err(|error| format!("failed to read jar {}: {error}", path.display()))?
            {
                return Ok(scan);
            }
            file.rewind().map_err(|error| error.to_string())?;
        }
        let mut bytes = Vec::with_capacity(size as usize);
        file.by_ref()
            .take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("failed to read jar {}: {error}", path.display()))?;
        if bytes.len() > MAX_BYTES {
            file.rewind().map_err(|error| error.to_string())?;
            return scan_archive_reader(path, kind, version, ArchiveReader::file(file), false);
        }
        {
            let mut state = self.archives.lock().unwrap();
            // Do not retain obsolete contents, even if parsing the replacement fails.
            let mut i = 0;
            while i < state.entries.len() {
                if state.entries[i].path == key
                    && state.entries[i].bytes.as_ref() != bytes.as_slice()
                {
                    let old = state.entries.swap_remove(i);
                    state.bytes -= old.bytes.len();
                } else {
                    i += 1;
                }
            }
        }
        let bytes: Arc<[u8]> = bytes.into();
        let scan = scan_archive_reader(
            path,
            kind,
            version,
            ArchiveReader::Snapshot(Cursor::new(bytes.clone())),
            true,
        )?;
        let mut state = self.archives.lock().unwrap();
        while !state.entries.is_empty()
            && (state.entries.len() >= MAX_ARCHIVES || state.bytes + bytes.len() > MAX_BYTES)
        {
            let oldest = state
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.used)
                .unwrap()
                .0;
            let old = state.entries.swap_remove(oldest);
            state.bytes -= old.bytes.len();
        }
        state.bytes += bytes.len();
        let used = state.clock;
        state.entries.push(Entry {
            path: key,
            label: path.to_owned(),
            kind,
            version,
            bytes,
            scan: scan.clone(),
            used,
        });
        Ok(scan)
    }
}
