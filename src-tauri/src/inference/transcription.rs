//! Dictation: turns a short recording into text with a small speech model, on this machine.
//!
//! It runs on the llama.cpp runtime Loors already manages, in a process of its own that lives
//! as long as one transcription and stays on the CPU, so the chat model loaded on the GPU is
//! neither unloaded nor squeezed.

use base64::Engine as _;
use serde::Serialize;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::Notify;

const REPO: &str = "ggml-org/Qwen3-ASR-0.6B-GGUF";
/// A fixed commit: everyone runs the files this was tested with.
const REVISION: &str = "b98bf4381df3b400b929dcaff0dc83b6dafe221b";
const MODEL: SpeechFile = SpeechFile {
    filename: "Qwen3-ASR-0.6B-Q8_0.gguf",
    size_bytes: 804_749_536,
};
const AUDIO_ENCODER: SpeechFile = SpeechFile {
    filename: "mmproj-Qwen3-ASR-0.6B-Q8_0.gguf",
    size_bytes: 214_392_544,
};

/// Five minutes of 16 kHz mono 16-bit audio, which is where the interface stops, plus margin.
const MAX_WAV_BYTES: usize = 11 * 1024 * 1024;
/// Holds those five minutes and their transcript.
const CONTEXT_TOKENS: &str = "8192";
const LOAD_TIMEOUT: Duration = Duration::from_secs(90);
const TRANSCRIBE_TIMEOUT: Duration = Duration::from_secs(300);

/// One at a time: each one loads the model.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// How to cancel each transcription, by the id its client gave it.
static CANCELS: Mutex<Option<HashMap<String, Arc<Notify>>>> = Mutex::new(None);
/// Cancellations kept for requests that have not arrived, or that had already ended.
const MAX_IDLE_CANCELS: usize = 32;

fn cancels() -> MutexGuard<'static, Option<HashMap<String, Arc<Notify>>>> {
    CANCELS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A transcription that can be cancelled for as long as this lives.
struct Cancellable {
    id: String,
    cancelled: Arc<Notify>,
}

impl Cancellable {
    fn new(id: &str) -> Self {
        let cancelled = cancels()
            .get_or_insert_default()
            .entry(id.to_owned())
            .or_default()
            .clone();
        Self {
            id: id.to_owned(),
            cancelled,
        }
    }
}

impl Drop for Cancellable {
    fn drop(&mut self) {
        cancels().get_or_insert_default().remove(&self.id);
    }
}

/// Stops a transcription nobody waits for any more. It may overtake the request it cancels,
/// whose recording takes longer to arrive: that one then ends as soon as it starts.
pub fn cancel_transcription(id: &str) {
    let mut guard = cancels();
    let known = guard.get_or_insert_default();
    if !known.contains_key(id) && known.len() >= MAX_IDLE_CANCELS {
        known.retain(|_, cancelled| Arc::strong_count(cancelled) > 1);
    }
    known.entry(id.to_owned()).or_default().notify_one();
}

/// Waits for the transcription under way and holds back the next ones, so the runtime files
/// they run on can be replaced: Windows refuses while a llama-server has them open.
pub async fn hold_transcriptions() -> tokio::sync::MutexGuard<'static, ()> {
    TURN.lock().await
}

/// Whether a file belongs to the speech model, which cannot hold a chat.
pub fn is_speech_file(filename: &str) -> bool {
    filename.to_ascii_lowercase().contains("qwen3-asr")
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechFile {
    filename: &'static str,
    size_bytes: u64,
}

/// What dictation needs and what of it is already here.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechStatus {
    runtime_installed: bool,
    model_installed: bool,
    repo_id: &'static str,
    revision: &'static str,
    files: [SpeechFile; 2],
}

fn installed(folder: &Path, file: SpeechFile) -> Option<PathBuf> {
    let path = folder.join(file.filename);
    std::fs::metadata(&path)
        .is_ok_and(|meta| meta.is_file() && meta.len() == file.size_bytes)
        .then_some(path)
}

/// The model and its audio encoder, when both are complete.
fn installed_model() -> Option<(PathBuf, PathBuf)> {
    let folder = crate::models::models_dir().join(REPO).join(REVISION);
    Some((
        installed(&folder, MODEL)?,
        installed(&folder, AUDIO_ENCODER)?,
    ))
}

fn runtime_binary() -> Option<PathBuf> {
    crate::runtime::find_installed_binary(crate::hardware::RuntimeBackendKind::Auto)
        .map(|runtime| PathBuf::from(runtime.binary_path))
        .filter(|path| path.is_file())
}

pub fn speech_status() -> SpeechStatus {
    SpeechStatus {
        runtime_installed: runtime_binary().is_some(),
        model_installed: installed_model().is_some(),
        repo_id: REPO,
        revision: REVISION,
        // The encoder first: once it is on its way, the model does not look for another one.
        files: [AUDIO_ENCODER, MODEL],
    }
}

/// Transcribes a WAV recording, in whatever language is spoken in it. The text is empty when
/// `cancel_transcription` is called with the same id.
pub async fn transcribe_base64_wav(encoded: &str, id: &str) -> Result<String, String> {
    let request = Cancellable::new(id);
    if encoded.len() > MAX_WAV_BYTES / 3 * 4 + 4 {
        return Err("The recording is too long.".into());
    }
    let wav = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| "Invalid audio data.")?;
    if wav.len() <= 44 || !wav.starts_with(b"RIFF") || &wav[8..12] != b"WAVE" {
        return Err("The recording is not a WAV file.".into());
    }
    let _turn = tokio::select! {
        biased;
        () = request.cancelled.notified() => return Ok(String::new()),
        turn = TURN.lock() => turn,
    };
    // Looked up now: the runtime may have been replaced during the wait.
    let (binary, model) = tokio::task::spawn_blocking(|| (runtime_binary(), installed_model()))
        .await
        .map_err(|e| format!("Speech model lookup failed: {e}"))?;
    let binary = binary.ok_or("No llama.cpp runtime is installed.")?;
    let (model, encoder) = model.ok_or("The speech model is not downloaded.")?;

    // Not deleted or replaced while it is in use.
    let _model_use = crate::models::lock_model_use(&model, false)?;
    let mut server = SpeechServer::start(&binary, &model, &encoder)?;
    let work = async {
        server.wait_until_ready().await?;
        server.transcribe(&wav).await
    };
    let result = tokio::select! {
        biased;
        () = request.cancelled.notified() => Ok(String::new()),
        result = work => result,
    };
    let _ = server.child.kill().await;
    result
}

struct SpeechServer {
    child: tokio::process::Child,
    client: reqwest::Client,
    base_url: String,
    api_key: String,
    log: std::fs::File,
}

impl SpeechServer {
    fn start(binary: &Path, model: &Path, encoder: &Path) -> Result<Self, String> {
        let port = TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .map_err(|e| format!("Could not reserve a local port for dictation: {e}"))?
            .port();
        let api_key = random_hex()?;
        let log = tempfile::tempfile().map_err(|e| format!("Could not create a log file: {e}"))?;
        let stderr = log
            .try_clone()
            .map_err(|e| format!("Could not open the log file: {e}"))?;

        let mut cmd = crate::host_env::host(Command::new(binary));
        cmd.arg("--model")
            .arg(model)
            .arg("--mmproj")
            .arg(encoder)
            .args(["--host", "127.0.0.1", "--port", &port.to_string()])
            .args(["--device", "none", "--no-mmproj-offload"])
            .args(["--ctx-size", CONTEXT_TOKENS, "--parallel", "1", "--jinja"])
            // Not on the command line, where other programs could read it.
            .env("LLAMA_API_KEY", &api_key)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr))
            .kill_on_drop(true);
        #[cfg(target_os = "windows")]
        cmd.creation_flags(0x0800_0000);
        crate::process_guard::die_with_app(&mut cmd);
        let child = cmd
            .spawn()
            .map_err(|e| format!("Could not start llama-server for dictation: {e}"))?;
        crate::process_guard::bind_to_app_lifetime(&child);

        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .map_err(|e| format!("Could not create the local HTTP client: {e}"))?;
        Ok(Self {
            child,
            client,
            base_url: format!("http://127.0.0.1:{port}"),
            api_key,
            log,
        })
    }

    async fn wait_until_ready(&mut self) -> Result<(), String> {
        let deadline = tokio::time::Instant::now() + LOAD_TIMEOUT;
        while tokio::time::Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return Err(format!(
                    "The speech model did not load; updating the llama.cpp runtime may help. {}",
                    self.last_error()
                ));
            }
            let health = self
                .client
                .get(format!("{}/health", self.base_url))
                .timeout(Duration::from_secs(2))
                .send()
                .await;
            if health.is_ok_and(|response| response.status().is_success()) {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Err("The speech model took too long to load.".into())
    }

    async fn transcribe(&mut self, wav: &[u8]) -> Result<String, String> {
        let boundary = format!("loors-{}", random_hex()?);
        let response = self
            .client
            .post(format!("{}/v1/audio/transcriptions", self.base_url))
            .bearer_auth(&self.api_key)
            .header(
                reqwest::header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(multipart_body(&boundary, wav))
            .timeout(TRANSCRIBE_TIMEOUT)
            .send()
            .await
            .map_err(|e| format!("The transcription failed: {e}. {}", self.last_error()))?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(
                "This llama.cpp runtime cannot transcribe audio: update it to dictate.".into(),
            );
        }
        let answer: serde_json::Value = response
            .json()
            .await
            .map_err(|e| format!("The transcription failed (HTTP {status}): {e}"))?;
        if !status.is_success() {
            let reason = answer["error"]["message"].as_str().unwrap_or_default();
            return Err(format!(
                "The transcription failed (HTTP {status}). {reason}"
            ));
        }
        answer["text"]
            .as_str()
            .map(clean_transcript)
            .ok_or_else(|| "The runtime returned no transcription.".into())
    }

    /// The last thing llama-server complained about.
    fn last_error(&mut self) -> String {
        let mut log = Vec::new();
        let _ = self.log.seek(SeekFrom::Start(0));
        let _ = self.log.read_to_end(&mut log);
        last_error_line(&String::from_utf8_lossy(&log))
    }
}

/// llama-server marks each line with its level: `0.12.345.678 E srv  load_model: …`.
fn last_error_line(log: &str) -> String {
    let is_error = |line: &&str| line.split_whitespace().take(3).any(|word| word == "E");
    log.lines()
        .rev()
        .find(is_error)
        .or_else(|| log.lines().rev().find(|line| !line.trim().is_empty()))
        .unwrap_or_default()
        .trim()
        .chars()
        .take(300)
        .collect()
}

fn random_hex() -> Result<String, String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|_| "No system randomness available.")?;
    Ok(hex::encode(bytes))
}

fn multipart_body(boundary: &str, wav: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(wav.len() + 512);
    for (name, value) in [("response_format", "json"), ("temperature", "0")] {
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
                .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"speech.wav\"\r\nContent-Type: audio/wav\r\n\r\n")
            .as_bytes(),
    );
    body.extend_from_slice(wav);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

/// The model answers `language Spanish<asr_text>Hola.`; some runtimes pass that on as it is.
fn clean_transcript(raw: &str) -> String {
    raw.rsplit("<asr_text>")
        .next()
        .unwrap_or(raw)
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_transcript_loses_the_language_mark_of_the_model() {
        assert_eq!(
            clean_transcript("language Spanish<asr_text> Hola, mundo.\n"),
            "Hola, mundo."
        );
        assert_eq!(clean_transcript(" Hello. "), "Hello.");
        assert_eq!(clean_transcript("language None<asr_text>"), "");
    }

    #[test]
    fn the_request_carries_the_audio_untouched() {
        let wav = b"RIFF\r\n--x\0WAVE";
        let body = multipart_body("b0", wav);
        assert!(body.windows(wav.len()).any(|part| part == wav));
        assert!(body.starts_with(b"--b0\r\n"));
        assert!(body.ends_with(b"\r\n--b0--\r\n"));
    }

    #[test]
    fn a_failure_quotes_the_error_and_not_what_came_after() {
        let log = "0.1 I srv start\n0.2 E srv load_model: unknown projector type\n0.3 I srv bye\n";
        assert_eq!(
            last_error_line(log),
            "0.2 E srv load_model: unknown projector type"
        );
        assert_eq!(
            last_error_line("error: bad argument\n\n"),
            "error: bad argument"
        );
        assert_eq!(last_error_line(""), "");
    }

    #[tokio::test]
    async fn only_wav_recordings_of_a_sane_size_are_accepted() {
        let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        for (audio, reason) in [
            ("%%%".to_owned(), "Invalid audio"),
            (encode(&[0; 100]), "not a WAV"),
            (encode(b"RIFF"), "not a WAV"),
            ("A".repeat(MAX_WAV_BYTES * 3 / 2), "too long"),
        ] {
            let error = transcribe_base64_wav(&audio, "sizes").await.unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
    }

    #[tokio::test]
    async fn a_cancelled_transcription_gives_up_its_place_in_the_queue() {
        let wav = [b"RIFF\0\0\0\0WAVE".as_slice(), &[0; 100]].concat();
        let encoded = base64::engine::general_purpose::STANDARD.encode(wav);
        let held = hold_transcriptions().await;
        // Cancelled before it arrives, and while it waits.
        cancel_transcription("early");
        assert_eq!(transcribe_base64_wav(&encoded, "early").await.unwrap(), "");
        let (text, ()) = tokio::join!(transcribe_base64_wav(&encoded, "late"), async {
            tokio::task::yield_now().await;
            cancel_transcription("late");
        });
        assert_eq!(text.unwrap(), "");
        drop(held);
        let known = cancels();
        let known = known.as_ref().unwrap();
        assert!(!known.contains_key("early") && !known.contains_key("late"));
    }

    #[test]
    fn the_speech_files_are_told_apart_from_chat_models() {
        assert!(is_speech_file(MODEL.filename));
        assert!(is_speech_file(AUDIO_ENCODER.filename));
        assert!(!is_speech_file("Qwen3-8B-Q4_K_M.gguf"));
    }

    /// With the runtime and the speech model installed:
    /// `LOORS_TEST_WAV=speech.wav cargo test --lib real_recording -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "needs the runtime, the speech model and a recording"]
    async fn a_real_recording_is_transcribed() {
        let wav = std::fs::read(std::env::var("LOORS_TEST_WAV").unwrap()).unwrap();
        let encoded = base64::engine::general_purpose::STANDARD.encode(wav);
        let started = std::time::Instant::now();
        let text = transcribe_base64_wav(&encoded, "real").await.unwrap();
        println!("{:?}: {text}", started.elapsed());
        assert!(!text.is_empty());
    }
}
