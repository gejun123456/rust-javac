//! Session-local immutable archive snapshots. A hit requires byte-for-byte
//! equality, including when a file is replaced without changing size or mtime.
//! Directories, loose class files and source files are deliberately not cached.
use super::*;

const MAX_ARCHIVES: usize = 256;
const MAX_BYTES: usize = 256 * 1024 * 1024;
const MAX_INDICES: usize = 8;
const MAX_INDEX_CLASSES: usize = 512 * 1024;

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
}

impl ArchiveCache {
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
            return scan_archive_reader(
                path,
                kind,
                version,
                ArchiveReader::File(BufReader::with_capacity(64 * 1024, file)),
                false,
            );
        }
        let mut bytes = Vec::with_capacity(size as usize);
        file.by_ref()
            .take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("failed to read jar {}: {error}", path.display()))?;
        if bytes.len() > MAX_BYTES {
            file.seek(SeekFrom::Start(0))
                .map_err(|error| error.to_string())?;
            return scan_archive_reader(
                path,
                kind,
                version,
                ArchiveReader::File(BufReader::with_capacity(64 * 1024, file)),
                false,
            );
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
                        && e.label == path
                        && e.kind == kind
                        && (e.version == version || e.scan.java_sources.is_empty())
                })
                .map(|entry| {
                    entry.used = clock;
                    (entry.bytes.clone(), entry.scan.clone())
                })
        };
        // Archive tasks run concurrently. Comparing potentially large immutable
        // snapshots under the cache lock would serialize their full reads.
        // The Arc keeps this candidate alive even if another task evicts it.
        if let Some((previous, scan)) = cached {
            if previous.as_ref() == bytes.as_slice() {
                return Ok(scan);
            }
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
