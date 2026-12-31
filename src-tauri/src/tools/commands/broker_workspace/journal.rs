//! The journal written before a file is touched, so a cut operation can be undone.

use super::*;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

pub(super) const MAX_JOURNAL_BYTES: usize = 16 * 1024 * 1024;
pub(super) const MAX_RETAINED_RECORDS: usize = 1024;
pub(super) const MAX_RETAINED_BYTES: u64 = 128 * 1024 * 1024;
// Creation records contain no original bytes. Reserve a bounded
// allowance for the final identity, path and directory chain.
const CREATION_COMPLETION_BUDGET: u64 = 1024 * 1024;

// A persistent lock file serializes cooperating Loors processes.
// Never truncate it or follow a reparse point.
pub(super) fn lock(directory: &Path) -> io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
    let root = directory.canonicalize()?;
    let lock_path = root.join("recovery.lock");
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&lock_path)?;
    super::source::verify_handle(&lock, &lock_path, false)?;
    Ok(lock)
}

fn reserve(directory: &Path, additional: u64, slots: usize) -> io::Result<std::fs::File> {
    let root = directory.canonicalize()?;
    let lock = lock(&root)?;
    check_capacity(&root, additional, slots)?;
    Ok(lock)
}

fn check_capacity(root: &Path, additional: u64, slots: usize) -> io::Result<()> {
    let mut count = slots;
    let mut total = additional;
    for (index, entry) in std::fs::read_dir(root)?.enumerate() {
        if index >= 2048 {
            return Err(io::Error::other("Recovery storage scan limit reached"));
        }
        let entry = entry?;
        let name = entry.file_name();
        if !name.to_str().is_some_and(recovery_filename) {
            continue;
        }
        count += 1;
        // Corrupt or inaccessible records still consume the quota.
        let metadata = std::fs::symlink_metadata(entry.path())?;
        total = total.checked_add(metadata.len()).ok_or_else(invalid)?;
        if count > MAX_RETAINED_RECORDS || total > MAX_RETAINED_BYTES {
            return Err(io::Error::other(
                "Recovery storage full; review records before writing",
            ));
        }
    }
    if count > MAX_RETAINED_RECORDS || total > MAX_RETAINED_BYTES {
        return Err(invalid());
    }
    Ok(())
}

// Hold one quota lock for the entire execution, rather than
// reacquiring it inside every inverse operation. Charge before
// writing each journal; unused capacity is released on drop.
pub(super) struct BatchReservation {
    _lock: std::fs::File,
    directory: PathBuf,
    remaining_bytes: u64,
    remaining_slots: usize,
    pub(super) source_id: Option<String>,
}

impl BatchReservation {
    pub(super) fn begin(
        directory: &Path,
        lock: std::fs::File,
        bytes: u64,
        slots: usize,
    ) -> io::Result<Self> {
        let directory = directory.canonicalize()?;
        check_capacity(&directory, bytes, slots)?;
        Ok(Self {
            _lock: lock,
            directory,
            remaining_bytes: bytes,
            remaining_slots: slots,
            source_id: None,
        })
    }

    fn charge(&mut self, directory: &Path, bytes: u64, slots: usize) -> io::Result<()> {
        if directory != self.directory
            || bytes > self.remaining_bytes
            || slots > self.remaining_slots
        {
            return Err(io::Error::other("Batch recovery reservation exhausted"));
        }
        self.remaining_bytes -= bytes;
        self.remaining_slots -= slots;
        Ok(())
    }
}

fn transform(bytes: &[u8], protect: bool) -> io::Result<Vec<u8>> {
    if bytes.is_empty() || bytes.len() > MAX_JOURNAL_BYTES {
        return Err(invalid());
    }
    let mut input = bytes.to_vec();
    let input_blob = CRYPT_INTEGER_BLOB {
        cbData: input.len() as u32,
        pbData: input.as_mut_ptr(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // No machine-wide flag: protection is scoped to the current
    // Windows user. No UI prompts and no plaintext fallback.
    // SAFETY: `input_blob` points into `input`, which outlives the call; `output` is a zeroed blob the API fills in; UI is forbidden by the flag.
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &input_blob,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input_blob,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if output.pbData.is_null() || output.cbData == 0 || output.cbData as usize > MAX_JOURNAL_BYTES {
        if !output.pbData.is_null() {
            // SAFETY: `pbData` is non-null and was allocated by the Crypt API, which requires the caller to free it with LocalFree; it is not used afterwards.
            unsafe {
                LocalFree(output.pbData.cast());
            }
        }
        return Err(invalid());
    }
    // SAFETY: `pbData` is non-null, `cbData` is non-zero and at most MAX_JOURNAL_BYTES (checked above), and the buffer was allocated by the Crypt API; the bytes are copied before LocalFree releases it once.
    let result = unsafe {
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        bytes
    };
    Ok(result)
}

fn encode(record: &RecoveryRecord) -> io::Result<Vec<u8>> {
    record.original_state()?;
    let payload = serde_json::to_vec(record).map_err(|_| invalid())?;
    transform(&payload, true)
}

pub(super) fn persist(directory: &Path, record: &RecoveryRecord) -> io::Result<PathBuf> {
    let encrypted = encode(record)?;
    let _reservation = reserve(directory, encrypted.len() as u64, 1)?;
    persist_reserved(directory, &encrypted)
}

pub(super) fn persist_with_batch(
    directory: &Path,
    record: &RecoveryRecord,
    batch: Option<&mut BatchReservation>,
) -> io::Result<PathBuf> {
    if let Some(batch) = batch {
        let encrypted = encode(record)?;
        batch.charge(directory, encrypted.len() as u64, 1)?;
        persist_reserved(directory, &encrypted)
    } else {
        persist(directory, record)
    }
}

pub(super) struct CreationReservation {
    _lock: Option<std::fs::File>,
    pub(super) pending: PathBuf,
    directory: PathBuf,
    completion_started: bool,
}

impl CreationReservation {
    pub(super) fn begin(directory: &Path, record: &RecoveryRecord) -> io::Result<Self> {
        Self::begin_with_batch(directory, record, None)
    }

    pub(super) fn begin_with_batch(
        directory: &Path,
        record: &RecoveryRecord,
        batch: Option<&mut BatchReservation>,
    ) -> io::Result<Self> {
        if record.version != 2 || !record.original_absent {
            return Err(invalid());
        }
        let directory = directory.canonicalize()?;
        let encrypted = encode(record)?;
        let budget = (encrypted.len() as u64)
            .checked_add(CREATION_COMPLETION_BUDGET)
            .ok_or_else(invalid)?;
        let lock = if let Some(batch) = batch {
            batch.charge(&directory, budget, 2)?;
            None
        } else {
            Some(reserve(&directory, budget, 2)?)
        };
        let pending = persist_reserved(&directory, &encrypted)?;
        Ok(Self {
            _lock: lock,
            pending,
            directory,
            completion_started: false,
        })
    }

    // Single-use publication; retain the lock through cleanup.
    pub(super) fn complete(&mut self, record: &RecoveryRecord) -> io::Result<PathBuf> {
        if self.completion_started || record.version != 8 {
            return Err(invalid());
        }
        self.completion_started = true;
        let encrypted = encode(record)?;
        if encrypted.len() as u64 > CREATION_COMPLETION_BUDGET {
            return Err(invalid());
        }
        persist_reserved(&self.directory, &encrypted)
    }
}

fn persist_reserved(directory: &Path, encrypted: &[u8]) -> io::Result<PathBuf> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
    plain_directory(directory)?;
    let directory = directory.canonicalize()?;
    let _directory = super::source::open_checked(&directory, true)?;
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce)
        .map_err(|_| io::Error::other("Cannot generate recovery journal name"))?;
    let path = directory.join(format!("loors-recovery-{}.bin", hex::encode(nonce)));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .access_mode(0x80000000 | 0x40000000 | 0x00010000)
        .create_new(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)?;
    if let Err(error) =
        super::source::write_verified(&mut file, &path, encrypted, MAX_JOURNAL_BYTES)
    {
        // Publication failed before any project write was allowed.
        if super::source::remove_new_file(&file, &path).is_err() {
            return Err(io::Error::other(
                "Journal publication and cleanup failed; recovery review required",
            ));
        }
        return Err(error);
    }
    Ok(path)
}

pub(super) fn decode(encrypted: &[u8]) -> io::Result<RecoveryRecord> {
    let payload = transform(encrypted, false)?;
    let record: RecoveryRecord = serde_json::from_slice(&payload).map_err(|_| invalid())?;
    record.original_state()?;
    Ok(record)
}
