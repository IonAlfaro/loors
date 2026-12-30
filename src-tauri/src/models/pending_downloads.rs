//! The downloads that have not finished, kept on disk so that closing Loors (or the computer)
//! does not lose them: the partial file was always there, but nothing remembered whose it was.

use super::download_transfer::persistent_partial_path;
use super::downloads::{
    hf_destination, lock_model_transfer, models_dir, open_model_lock, HfGgufFile,
    ModelDownloadEvent, ModelDownloadManager,
};
use super::hub_search::split_gguf_name;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

const FILE: &str = ".pending-downloads.json";
const LOCK: &str = ".pending-downloads.lock";
/// How often a running download writes down how far it got.
const PROGRESS_EVERY: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingDownload {
    pub repo_id: String,
    pub filename: String,
    /// The exact commit: the partial file only continues a download of the same one.
    pub revision: String,
    #[serde(default)]
    pub downloaded_bytes: u64,
    #[serde(default)]
    pub total_bytes: Option<u64>,
    /// Paused by the person, so it waits for them instead of continuing on its own.
    #[serde(default)]
    pub paused: bool,
    /// SHA-256 of each file of the model, which is what names its partial file.
    #[serde(default)]
    pub hashes: BTreeMap<String, String>,
}

impl PendingDownload {
    fn key(&self) -> String {
        ModelDownloadManager::key(&self.repo_id, &self.filename)
    }

    fn is_valid(&self) -> bool {
        is_commit(&self.revision) && hf_destination(&self.repo_id, &self.filename).is_ok()
    }

    /// `interrupted` ones continue when Loors opens; `paused` ones wait.
    fn event(&self) -> ModelDownloadEvent {
        let stage = if self.paused { "paused" } else { "interrupted" };
        ModelDownloadEvent {
            repo_id: self.repo_id.clone(),
            filename: self.filename.clone(),
            downloaded_bytes: self.downloaded_bytes,
            total_bytes: self.total_bytes,
            percent: self
                .total_bytes
                .filter(|total| *total > 0)
                .map(|total| (self.downloaded_bytes as f64 / total as f64 * 100.0) as f32),
            speed_bps: None,
            saved_path: None,
            stage: stage.into(),
            message: format!("Download {stage}: {}", self.filename),
        }
    }
}

fn is_commit(revision: &str) -> bool {
    revision.len() == 40 && revision.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The list of unfinished downloads of one models folder.
pub(super) struct PendingDownloads {
    root: PathBuf,
}

impl PendingDownloads {
    pub(super) fn open() -> Self {
        Self::at(models_dir())
    }

    pub(super) fn at(root: PathBuf) -> Self {
        Self { root }
    }

    pub(super) fn list(&self) -> Vec<PendingDownload> {
        let Ok(text) = fs::read_to_string(self.root.join(FILE)) else {
            return Vec::new();
        };
        let mut items: Vec<PendingDownload> = serde_json::from_str(&text).unwrap_or_default();
        items.retain(PendingDownload::is_valid);
        items
    }

    pub(super) fn find(&self, repo_id: &str, filename: &str) -> Option<PendingDownload> {
        let key = ModelDownloadManager::key(repo_id, filename);
        self.list().into_iter().find(|item| item.key() == key)
    }

    /// Remembering is a convenience: a failure here must never stop the download itself.
    fn change(&self, edit: impl FnOnce(&mut Vec<PendingDownload>)) {
        if let Err(err) = self.try_change(edit) {
            log::warn!("Could not save the list of unfinished downloads: {err}");
        }
    }

    fn try_change(&self, edit: impl FnOnce(&mut Vec<PendingDownload>)) -> Result<(), String> {
        static IN_PROCESS: Mutex<()> = Mutex::new(());
        let _in_process = IN_PROCESS.lock().unwrap_or_else(|e| e.into_inner());
        fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        // The desktop app and a server can share the folder; each holds this for an instant.
        let mut tries = 0;
        let _between_processes = loop {
            match open_model_lock(&self.root.join(LOCK), true) {
                Ok(lock) => break lock,
                Err(err) if tries >= 20 => return Err(err),
                Err(_) => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        };
        let before = self.list();
        let mut items = before.clone();
        edit(&mut items);
        if items == before {
            return Ok(());
        }
        let json = serde_json::to_vec_pretty(&items).map_err(|e| e.to_string())?;
        let mut staged = tempfile::NamedTempFile::new_in(&self.root).map_err(|e| e.to_string())?;
        staged.write_all(&json).map_err(|e| e.to_string())?;
        staged.as_file().sync_all().map_err(|e| e.to_string())?;
        staged
            .persist(self.root.join(FILE))
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn edit(&self, repo_id: &str, filename: &str, edit: impl FnOnce(&mut PendingDownload)) {
        let key = ModelDownloadManager::key(repo_id, filename);
        self.change(|items| {
            if let Some(item) = items.iter_mut().find(|item| item.key() == key) {
                edit(item);
            }
        });
    }

    /// Notes a download that starts. One that continues keeps how far it had got.
    /// `pause` is read while the list is held: pausing marks it first and then edits the list, so
    /// a pause that arrives before the entry exists is not lost.
    pub(super) fn begin(&self, repo_id: &str, filename: &str, revision: &str, pause: &AtomicBool) {
        let key = ModelDownloadManager::key(repo_id, filename);
        self.change(|items| {
            if let Some(item) = items
                .iter_mut()
                .find(|item| item.key() == key && item.revision.eq_ignore_ascii_case(revision))
            {
                item.paused = pause.load(Ordering::SeqCst);
                return;
            }
            items.retain(|item| item.key() != key);
            items.push(PendingDownload {
                repo_id: repo_id.into(),
                filename: filename.into(),
                revision: revision.to_ascii_lowercase(),
                downloaded_bytes: 0,
                total_bytes: None,
                paused: pause.load(Ordering::SeqCst),
                hashes: BTreeMap::new(),
            });
        });
    }

    pub(super) fn note_files<'a>(
        &self,
        repo_id: &str,
        filename: &str,
        files: impl Iterator<Item = &'a HfGgufFile>,
    ) {
        let hashes = files
            .filter_map(|file| Some((file.filename.clone(), file.sha256.clone()?)))
            .collect();
        self.edit(repo_id, filename, |item| item.hashes = hashes);
    }

    pub(super) fn note_progress(&self, event: &ModelDownloadEvent) {
        self.edit(&event.repo_id, &event.filename, |item| {
            item.downloaded_bytes = event.downloaded_bytes;
            item.total_bytes = event.total_bytes.or(item.total_bytes);
        });
    }

    pub(super) fn set_paused(&self, repo_id: &str, filename: &str, paused: bool) {
        self.edit(repo_id, filename, |item| item.paused = paused);
    }

    pub(super) fn forget(&self, repo_id: &str, filename: &str) {
        let key = ModelDownloadManager::key(repo_id, filename);
        self.change(|items| items.retain(|item| item.key() != key));
    }

    /// Their partial files are gone: they wait, from zero, until the person wants them again.
    pub(super) fn partials_cleared(&self) {
        self.change(|items| {
            for item in items {
                item.paused = true;
                item.downloaded_bytes = 0;
            }
        });
    }

    /// Forgets a cancelled download and deletes what it had left on disk: the partial files and,
    /// of a model in several files, those already complete. The first one arrives last, so
    /// without it the others are of no use and no list shows them.
    pub(super) fn discard(&self, repo_id: &str, filename: &str) {
        let Some(item) = self.find(repo_id, filename) else {
            return;
        };
        self.forget(repo_id, filename);
        let folder = self.root.join(&item.repo_id).join(&item.revision);
        let first = split_gguf_name(&item.filename)
            .map(|(prefix, _, count)| folder.join(format!("{prefix}-00001-of-{count:05}.gguf")));
        let incomplete = first.is_some_and(|first| !first.exists());
        for (file, hash) in &item.hashes {
            let valid_hash = hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit());
            if !valid_hash || hf_destination(&item.repo_id, file).is_err() {
                continue;
            }
            let destination = folder.join(file);
            let partial = persistent_partial_path(&destination, hash);
            let leftovers = [Some(partial), incomplete.then_some(destination)];
            for path in leftovers.into_iter().flatten() {
                if fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
                    let _ = fs::remove_file(path);
                }
            }
        }
    }
}

/// Saves the progress of one download from time to time rather than on every event.
pub(super) struct ProgressNotes {
    store: PendingDownloads,
    last: Mutex<Option<Instant>>,
}

impl ProgressNotes {
    pub(super) fn new() -> Self {
        Self {
            store: PendingDownloads::open(),
            last: Mutex::new(None),
        }
    }

    pub(super) fn observe(&self, event: &ModelDownloadEvent) {
        // "starting" also counts up while an old partial is being checked: not progress yet.
        if event.stage != "downloading" && event.stage != "paused" {
            return;
        }
        let Ok(mut last) = self.last.lock() else {
            return;
        };
        if event.stage == "downloading" && last.is_some_and(|at| at.elapsed() < PROGRESS_EVERY) {
            return;
        }
        *last = Some(Instant::now());
        self.store.note_progress(event);
    }
}

impl ModelDownloadManager {
    /// Downloads left unfinished by an earlier session, without the ones running now, here or
    /// in another Loors process.
    pub fn list_pending(&self) -> Vec<ModelDownloadEvent> {
        PendingDownloads::open()
            .list()
            .iter()
            .filter(|item| !self.is_active(&item.repo_id, &item.filename))
            .filter(|item| lock_model_transfer(&item.repo_id, &item.filename).is_ok())
            .map(PendingDownload::event)
            .collect()
    }

    /// Takes a failed download off the list, keeping its partial file for a later attempt.
    pub fn forget(&self, repo_id: &str, filename: &str) {
        if !self.is_active(repo_id, filename) {
            PendingDownloads::open().forget(repo_id, filename);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPO: &str = "owner/model-GGUF";
    const FILE_NAME: &str = "model-Q4.gguf";
    static RUNNING: AtomicBool = AtomicBool::new(false);

    fn revision(digit: &str) -> String {
        digit.repeat(40)
    }

    fn store() -> (tempfile::TempDir, PendingDownloads) {
        let dir = tempfile::tempdir().unwrap();
        let store = PendingDownloads::at(dir.path().to_path_buf());
        (dir, store)
    }

    fn progress(bytes: u64) -> ModelDownloadEvent {
        ModelDownloadEvent {
            repo_id: REPO.into(),
            filename: FILE_NAME.into(),
            downloaded_bytes: bytes,
            total_bytes: Some(1000),
            percent: None,
            speed_bps: None,
            saved_path: None,
            stage: "downloading".into(),
            message: String::new(),
        }
    }

    #[test]
    fn an_unfinished_download_is_remembered_with_its_revision_and_progress() {
        let (dir, store) = store();
        store.begin(REPO, FILE_NAME, &revision("a"), &RUNNING);
        store.note_progress(&progress(250));

        // Another process reads the same file.
        let item = PendingDownloads::at(dir.path().to_path_buf())
            .find(REPO, FILE_NAME)
            .unwrap();
        assert_eq!(item.revision, revision("a"));
        let event = item.event();
        assert_eq!(event.stage, "interrupted");
        assert_eq!((event.downloaded_bytes, event.percent), (250, Some(25.0)));
    }

    #[test]
    fn a_paused_download_stays_paused_until_it_starts_again() {
        let (_dir, store) = store();
        store.begin(REPO, FILE_NAME, &revision("a"), &RUNNING);
        store.note_progress(&progress(250));
        store.set_paused(REPO, FILE_NAME, true);
        assert_eq!(store.list()[0].event().stage, "paused");

        store.begin(REPO, FILE_NAME, &revision("A"), &RUNNING);
        let item = &store.list()[0];
        assert!(!item.paused);
        assert_eq!(item.downloaded_bytes, 250);
    }

    #[test]
    fn a_newer_revision_replaces_the_old_entry() {
        let (_dir, store) = store();
        store.begin(REPO, FILE_NAME, &revision("a"), &RUNNING);
        store.note_progress(&progress(250));
        store.begin(REPO, FILE_NAME, &revision("b"), &RUNNING);
        let items = store.list();
        assert_eq!(items.len(), 1);
        assert_eq!(
            (items[0].revision.clone(), items[0].downloaded_bytes),
            (revision("b"), 0)
        );
    }

    #[test]
    fn discarding_deletes_only_the_partial_of_that_download() {
        let (dir, store) = store();
        store.begin(REPO, FILE_NAME, &revision("a"), &RUNNING);
        let file = HfGgufFile {
            filename: FILE_NAME.into(),
            size_bytes: 1000,
            download_url: String::new(),
            sha256: Some("c".repeat(64)),
        };
        store.note_files(REPO, FILE_NAME, [&file].into_iter());
        let folder = dir.path().join(REPO).join(revision("a"));
        fs::create_dir_all(&folder).unwrap();
        let mine = persistent_partial_path(&folder.join(FILE_NAME), &"c".repeat(64));
        let other = persistent_partial_path(&folder.join("model-Q8.gguf"), &"d".repeat(64));
        fs::write(&mine, b"partial").unwrap();
        fs::write(&other, b"partial").unwrap();

        store.discard(REPO, FILE_NAME);
        assert!(store.list().is_empty());
        assert!(!mine.exists());
        assert!(other.exists());
    }

    #[test]
    fn a_pause_before_the_entry_exists_is_kept() {
        let (_dir, store) = store();
        store.begin(REPO, FILE_NAME, &revision("a"), &AtomicBool::new(true));
        assert!(store.list()[0].paused);
    }

    #[test]
    fn clearing_the_partials_stops_downloads_from_coming_back_on_their_own() {
        let (_dir, store) = store();
        store.begin(REPO, FILE_NAME, &revision("a"), &RUNNING);
        store.note_progress(&progress(250));
        store.partials_cleared();
        let event = store.list()[0].event();
        assert_eq!(
            (event.stage.as_str(), event.downloaded_bytes),
            ("paused", 0)
        );
    }

    #[test]
    fn discarding_a_split_model_deletes_its_complete_files_only_while_the_first_is_missing() {
        let part = |n: u32| format!("big-{n:05}-of-00003.gguf");
        for first_present in [false, true] {
            let (dir, store) = store();
            store.begin(REPO, &part(1), &revision("a"), &RUNNING);
            let files: Vec<_> = (1..=3)
                .map(|n| HfGgufFile {
                    filename: part(n),
                    size_bytes: 1000,
                    download_url: String::new(),
                    sha256: Some(n.to_string().repeat(64)),
                })
                .collect();
            store.note_files(REPO, &part(1), files.iter());
            let folder = dir.path().join(REPO).join(revision("a"));
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join(part(2)), b"complete").unwrap();
            fs::write(folder.join("other.gguf"), b"another model").unwrap();
            if first_present {
                fs::write(folder.join(part(1)), b"complete").unwrap();
            }
            store.discard(REPO, &part(1));
            assert_eq!(folder.join(part(2)).exists(), first_present);
            assert!(folder.join("other.gguf").exists());
        }
    }

    #[test]
    fn a_damaged_or_tampered_list_is_ignored() {
        let (dir, store) = store();
        fs::write(dir.path().join(FILE), b"{not json").unwrap();
        assert!(store.list().is_empty());
        let bad = serde_json::json!([{
            "repo_id": "owner/model", "filename": "../../escape.gguf", "revision": revision("a"),
        }]);
        fs::write(dir.path().join(FILE), bad.to_string()).unwrap();
        assert!(store.list().is_empty());
    }
}
