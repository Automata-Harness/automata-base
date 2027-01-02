// SPDX-License-Identifier: MIT OR Apache-2.0
//! Build and incrementally refresh the derived workspace graph for knowledge.
//!
//! The graph is derived data and knowledge calls must never require a manual
//! rebuild. A missing graph is built on first use; an existing graph is
//! stat-checked against the persisted index state and only changed, added or
//! deleted files are applied through the incremental indexer. A full rebuild is
//! reserved for a missing/invalid state, parser version change or registry or
//! label configuration change.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::replen_core::WORKSPACE_MARKER;
use crate::replen_graph::{Graph, ProjectKey, Snapshot, path_in};
use crate::replen_index::{
    Cancel, Discovery, Extractor, FileKey, FileState, FullReason, IndexSettings, IndexState,
    Indexer, OutlineExtractor, Silent, WorkBatch, WorkUnit,
};
use crate::replen_labels::Registry as Labels;
use crate::replen_workspace::Registry as Projects;
use serde::{Deserialize, Serialize};

const STATE_VERSION: u32 = 1;
const STATE_FILE: &str = "state.json";
const LOCK_FILE: &str = "state.lock";

fn build_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

struct Locks {
    _process: MutexGuard<'static, ()>,
    _file: fs::File,
}

fn acquire_locks(root: &Path) -> Result<Locks, String> {
    let process = build_lock()
        .lock()
        .map_err(|_| "the graph build lock is poisoned".to_owned())?;
    let dir = root.join(WORKSPACE_MARKER).join("index");
    fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let path = dir.join(LOCK_FILE);
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    file.lock()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(Locks {
        _process: process,
        _file: file,
    })
}

#[derive(Serialize, Deserialize)]
struct SavedKey {
    project: String,
    path: String,
}

#[derive(Serialize, Deserialize)]
struct SavedFile {
    project: String,
    path: String,
    hash: String,
    language: String,
    size: u64,
    mtime_ns: u64,
    symbols: Vec<String>,
    imports: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct SavedState {
    version: u32,
    config_digest: String,
    parser_version: String,
    head: Option<String>,
    files: Vec<SavedFile>,
    stale: Vec<SavedKey>,
}

fn state_dir(root: &Path) -> PathBuf {
    root.join(WORKSPACE_MARKER).join("index")
}

fn state_path(root: &Path) -> PathBuf {
    state_dir(root).join(STATE_FILE)
}

fn load_state(root: &Path) -> Option<SavedState> {
    let text = fs::read_to_string(state_path(root)).ok()?;
    serde_json::from_str(&text).ok()
}

fn save_state(
    root: &Path,
    state: &IndexState,
    metadata: &BTreeMap<FileKey, (u64, u64)>,
    saved: &SavedState,
) -> Result<(), String> {
    let mut files = Vec::new();
    for (key, file) in state.files() {
        let Some((mtime_ns, size)) = metadata.get(key) else {
            continue;
        };
        files.push(SavedFile {
            project: key.project().as_str().to_owned(),
            path: key.path().to_owned(),
            hash: file.hash.clone(),
            language: file.language.clone(),
            size: *size,
            mtime_ns: *mtime_ns,
            symbols: file.symbols.iter().cloned().collect(),
            imports: file.imports.iter().cloned().collect(),
        });
    }
    let stale_entries = state
        .stale()
        .filter(|key| metadata.contains_key(*key))
        .map(|key| SavedKey {
            project: key.project().as_str().to_owned(),
            path: key.path().to_owned(),
        })
        .collect();
    let value = SavedState {
        version: STATE_VERSION,
        config_digest: saved.config_digest.clone(),
        parser_version: saved.parser_version.clone(),
        head: saved.head.clone(),
        files,
        stale: stale_entries,
    };
    let text = serde_json::to_string(&value).map_err(|error| error.to_string())?;
    let dir = state_dir(root);
    fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let path = state_path(root);
    let temporary = path.with_extension(format!("tmp.{}", std::process::id()));
    fs::write(&temporary, text).map_err(|error| format!("{}: {error}", temporary.display()))?;
    fs::rename(&temporary, &path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(())
}

fn restore_state(saved: &SavedState) -> Result<IndexState, String> {
    let mut state = IndexState::new();
    state.set_parser_version(saved.parser_version.clone());
    for file in &saved.files {
        let project = ProjectKey::parse(&file.project).map_err(|error| error.to_string())?;
        let mut file_state = FileState::new(file.hash.clone(), file.language.clone(), file.size);
        for symbol in &file.symbols {
            file_state = file_state.with_symbol(symbol.clone());
        }
        for import in &file.imports {
            file_state = file_state.with_import(import.clone());
        }
        state.record(FileKey::new(project, file.path.clone()), file_state);
    }
    for stale in &saved.stale {
        let project = ProjectKey::parse(&stale.project).map_err(|error| error.to_string())?;
        state.mark_stale(FileKey::new(project, stale.path.clone()));
    }
    Ok(state)
}

fn config_digest(root: &Path) -> String {
    let marker = root.join(WORKSPACE_MARKER);
    let mut buffer = Vec::new();
    let manifest = marker.join("projects.toml");
    if let Ok(bytes) = fs::read(&manifest) {
        buffer.extend_from_slice(b"projects.toml\0");
        buffer.extend_from_slice(&bytes);
    }
    let fragments = marker.join("projects");
    if let Ok(entries) = fs::read_dir(&fragments) {
        let mut paths: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "toml"))
            .collect();
        paths.sort();
        for path in paths {
            if let Ok(bytes) = fs::read(&path) {
                buffer.extend_from_slice(path.file_name().unwrap_or_default().as_encoded_bytes());
                buffer.push(0);
                buffer.extend_from_slice(&bytes);
            }
        }
    }
    let labels = marker.join("labels.toml");
    if let Ok(bytes) = fs::read(&labels) {
        buffer.extend_from_slice(b"labels.toml\0");
        buffer.extend_from_slice(&bytes);
    }
    crate::replen_index::content_hash(&buffer)
}

fn labels(root: &Path) -> Result<Labels, String> {
    let path = root.join(WORKSPACE_MARKER).join("labels.toml");
    match fs::read_to_string(&path) {
        Ok(text) => crate::replen_labels::format::load(&text)
            .map_err(|error| format!("{}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Labels::new()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

fn head(root: &Path) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let commit = text.trim();
    (!commit.is_empty()).then(|| commit.to_owned())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

fn scan_metadata(
    projects: &Projects,
    settings: &IndexSettings,
) -> Result<BTreeMap<FileKey, (u64, u64)>, String> {
    let discovered = Discovery::new(projects, settings.discovery.clone())
        .discover()
        .map_err(|error| error.to_string())?;
    let mut metadata = BTreeMap::new();
    for file in discovered.files {
        let stat = fs::metadata(&file.absolute)
            .map_err(|error| format!("{}: {error}", file.absolute.display()))?;
        let mtime_ns = stat
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |duration| {
                u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
            });
        metadata.insert(file.key, (mtime_ns, stat.len()));
    }
    Ok(metadata)
}

fn rebuild_locked(
    root: &Path,
    projects: &Projects,
    labels: Labels,
    settings: &IndexSettings,
    digest: &str,
    parser_version: &str,
) -> Result<(), String> {
    let mut graph = Graph::open_in(root).map_err(|error| error.to_string())?;
    graph
        .rebuild(&Snapshot::new())
        .map_err(|error| error.to_string())?;
    let head = settings.head.clone();
    let mut indexer = Indexer::new(
        projects,
        graph,
        Box::new(OutlineExtractor),
        Box::new(labels),
        settings.clone(),
    );
    indexer
        .full_pass(FullReason::Requested, &Cancel::new(), &mut Silent)
        .map_err(|error| error.to_string())?;
    let state = indexer.state().clone();
    let meta = scan_metadata(projects, settings).unwrap_or_default();
    save_state(
        root,
        &state,
        &meta,
        &SavedState {
            version: STATE_VERSION,
            config_digest: digest.to_owned(),
            parser_version: parser_version.to_owned(),
            head,
            files: Vec::new(),
            stale: Vec::new(),
        },
    )
}

fn previous_metadata(saved: &SavedState) -> BTreeMap<FileKey, (u64, u64)> {
    saved
        .files
        .iter()
        .filter_map(|file| {
            let project = ProjectKey::parse(&file.project).ok()?;
            Some((
                FileKey::new(project, file.path.clone()),
                (file.mtime_ns, file.size),
            ))
        })
        .collect()
}

fn pending_units(
    previous: &BTreeMap<FileKey, (u64, u64)>,
    meta: &BTreeMap<FileKey, (u64, u64)>,
) -> WorkBatch {
    let mut units = Vec::new();
    for (key, current) in meta {
        if previous.get(key) != Some(current) {
            units.push(WorkUnit::Touched(key.clone()));
        }
    }
    for key in previous.keys() {
        if !meta.contains_key(key) {
            units.push(WorkUnit::Deleted(key.clone()));
        }
    }
    WorkBatch::from_units(units)
}

/// Ensure the derived graph exists and reflects the current workspace tree.
pub fn ensure_fresh_graph(root: &Path) -> Result<(), String> {
    let _locks = acquire_locks(root)?;
    let path = path_in(root);
    let projects = match Projects::load(root) {
        Ok(projects) => projects,
        Err(error) => {
            if path.exists() {
                return Ok(());
            }
            return Err(error.to_string());
        }
    };
    let labels = labels(root)?;
    let digest = config_digest(root);
    let parser_version = OutlineExtractor.version().to_owned();
    let head = head(root);
    let settings = IndexSettings {
        head: head.clone(),
        ..IndexSettings::default()
    };
    let rebuild =
        |labels| rebuild_locked(root, &projects, labels, &settings, &digest, &parser_version);
    if !path.exists() {
        return rebuild(labels);
    }
    let Some(saved) = load_state(root).filter(|saved| {
        saved.version == STATE_VERSION
            && saved.config_digest == digest
            && saved.parser_version == parser_version
    }) else {
        return rebuild(labels);
    };
    let Ok(state) = restore_state(&saved) else {
        return rebuild(labels);
    };
    let meta = scan_metadata(&projects, &settings)?;
    let batch = pending_units(&previous_metadata(&saved), &meta);
    let saved_for_save = SavedState {
        version: STATE_VERSION,
        config_digest: digest,
        parser_version,
        head: head.clone(),
        files: Vec::new(),
        stale: Vec::new(),
    };
    let mut graph = Graph::open_in(root).map_err(|error| error.to_string())?;
    if batch.is_empty() {
        if let Some(head) = head.as_deref()
            && saved.head.as_deref() != Some(head)
        {
            graph
                .record_commit(head, now_ms())
                .map_err(|error| error.to_string())?;
            let mut saved = saved_for_save;
            saved.head = Some(head.to_owned());
            save_state(root, &state, &meta, &saved)?;
        }
        return Ok(());
    }
    let mut indexer = Indexer::restore(
        &projects,
        graph,
        Box::new(OutlineExtractor),
        Box::new(labels),
        settings,
        state,
    );
    let report = indexer
        .apply(batch, &Cancel::new(), &mut Silent)
        .map_err(|error| error.to_string())?;
    let new_state = indexer.state().clone();
    let mut graph = indexer.into_sink();
    let mut meta = meta;
    for failure in &report.failed {
        meta.remove(&failure.key);
    }
    if report.failed.is_empty()
        && let Some(head) = head.as_deref()
    {
        graph
            .record_commit(head, now_ms())
            .map_err(|error| error.to_string())?;
    }
    save_state(root, &new_state, &meta, &saved_for_save)
}
