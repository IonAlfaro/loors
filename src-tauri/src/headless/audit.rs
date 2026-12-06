use super::*;

pub(super) static AUDIT_LOG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
pub(super) const MAX_AUDIT_LOG_BYTES: u64 = 10 * 1024 * 1024;

pub(super) struct AuditRecord<'a> {
    pub(super) principal: &'a str,
    pub(super) role: &'a str,
    pub(super) peer: &'a str,
    pub(super) method: &'a str,
    pub(super) path: &'a str,
    pub(super) cmd: Option<&'a str>,
    pub(super) status: u16,
    pub(super) duration_ms: u64,
    pub(super) ok: bool,
}

pub(super) fn audit_log_path() -> Option<PathBuf> {
    if let Some(raw) = std::env::var_os("LOORS_AUDIT_LOG") {
        let trimmed = raw.to_string_lossy().trim().to_string();
        if trimmed.is_empty()
            || matches!(
                trimmed.to_ascii_lowercase().as_str(),
                "off" | "none" | "0" | "false"
            )
        {
            return None;
        }
        return Some(PathBuf::from(trimmed));
    }
    Some(crate::loors_data_dir().join("audit.jsonl"))
}

pub(super) fn append_audit_event_to(path: &Path, record: &AuditRecord<'_>) {
    use std::io::Write;
    let _guard = match AUDIT_LOG_LOCK.lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    if path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .is_some_and(|parent| fs::create_dir_all(parent).is_err())
    {
        return;
    }
    if let Ok(meta) = fs::symlink_metadata(path) {
        if !meta.is_file() {
            return;
        }
        if meta.len() >= MAX_AUDIT_LOG_BYTES {
            let mut rotated = path.as_os_str().to_os_string();
            rotated.push(".1");
            let _ = fs::rename(path, PathBuf::from(rotated));
        }
    }
    let mut opts = fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let Ok(mut file) = opts.open(path) else {
        return;
    };
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let entry = json!({
        "ts": ts,
        "principal": record.principal,
        "role": record.role,
        "peer": record.peer,
        "method": record.method,
        "path": record.path,
        "cmd": record.cmd,
        "status": record.status,
        "durationMs": record.duration_ms,
        "ok": record.ok,
    });
    if let Ok(line) = serde_json::to_string(&entry) {
        let _ = writeln!(file, "{line}");
    }
}

pub(super) fn append_audit_event(record: &AuditRecord<'_>) {
    if let Some(path) = audit_log_path() {
        append_audit_event_to(&path, record);
    }
}
