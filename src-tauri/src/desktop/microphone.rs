//! Linux: let the interface use the microphone, for dictation.
//!
//! WebKitGTK ships with media capture off and refuses every permission request nobody answers.
//! The page is Loors' own interface and only records after a click on the microphone button.
use webkit2gtk::glib::prelude::Cast;
use webkit2gtk::{
    PermissionRequestExt, SettingsExt, UserMediaPermissionRequest, UserMediaPermissionRequestExt,
    WebViewExt,
};

pub(super) fn install(app: &tauri::App) {
    use tauri::Manager;
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let installed = window.with_webview(|platform| {
        let view = platform.inner();
        if let Some(settings) = WebViewExt::settings(&view) {
            settings.set_enable_media_stream(true);
        }
        view.connect_permission_request(|_, request| {
            let Some(media) = request.downcast_ref::<UserMediaPermissionRequest>() else {
                return false;
            };
            if media.is_for_audio_device() && !media.is_for_video_device() {
                request.allow();
            } else {
                request.deny();
            }
            true
        });
    });
    if let Err(e) = installed {
        let _ = crate::diagnostics::record(
            "WARN",
            "desktop",
            &format!("The microphone could not be enabled: {e}"),
        );
    }
}

// PulseAudio's simple API also works with PipeWire's PulseAudio server.
// Keeping capture in the desktop process avoids WebKitGTK's GStreamer plugins.
mod capture {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use libloading::Library;
    use std::ffi::{c_char, c_int, c_void};
    use std::sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc, Mutex, OnceLock,
    };
    use tokio::sync::oneshot;

    #[repr(C)]
    struct SampleSpec {
        format: c_int,
        rate: u32,
        channels: u8,
    }
    #[repr(C)]
    struct BufferAttr {
        maxlength: u32,
        tlength: u32,
        prebuf: u32,
        minreq: u32,
        fragsize: u32,
    }
    type Open = unsafe extern "C" fn(
        *const c_char,
        *const c_char,
        c_int,
        *const c_char,
        *const c_char,
        *const SampleSpec,
        *const c_void,
        *const c_void,
        *mut c_int,
    ) -> *mut c_void;
    type Read = unsafe extern "C" fn(*mut c_void, *mut c_void, usize, *mut c_int) -> c_int;
    type Free = unsafe extern "C" fn(*mut c_void);

    struct Session {
        stop: Arc<AtomicBool>,
        level: Arc<AtomicU32>,
        result: oneshot::Receiver<Result<String, String>>,
    }
    impl Drop for Session {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
        }
    }
    fn sessions() -> &'static Mutex<std::collections::HashMap<String, Session>> {
        static SESSIONS: OnceLock<Mutex<std::collections::HashMap<String, Session>>> =
            OnceLock::new();
        SESSIONS.get_or_init(Default::default)
    }

    fn wav(pcm: Vec<u8>) -> String {
        let len = pcm.len() as u32;
        let mut bytes = Vec::with_capacity(44 + pcm.len());
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&16000u32.to_le_bytes());
        bytes.extend_from_slice(&32000u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&len.to_le_bytes());
        bytes.extend_from_slice(&pcm);
        STANDARD.encode(bytes)
    }

    pub async fn start(id: String) -> Result<(), String> {
        let stop = Arc::new(AtomicBool::new(false));
        let level = Arc::new(AtomicU32::new(0));
        let (ready_tx, ready_rx) = oneshot::channel();
        let (result_tx, result_rx) = oneshot::channel();
        {
            let mut sessions = sessions()
                .lock()
                .map_err(|_| "Microphone lock unavailable")?;
            if !sessions.is_empty() {
                return Err("A microphone recording is already active".into());
            }
            sessions.insert(
                id.clone(),
                Session {
                    stop: stop.clone(),
                    level: level.clone(),
                    result: result_rx,
                },
            );
        }
        std::thread::spawn(move || {
            let record = || -> Result<String, String> {
                // SAFETY: Load the system PulseAudio simple library and keep it alive
                // until the stream has been freed.
                let lib = unsafe { Library::new("libpulse-simple.so.0") }
                    .map_err(|e| format!("PulseAudio capture is unavailable: {e}"))?;
                // SAFETY: These symbols have the signatures declared by pulse/simple.h.
                let (open, read, free): (Open, Read, Free) = unsafe {
                    (
                        *lib.get(b"pa_simple_new\0").map_err(|e| e.to_string())?,
                        *lib.get(b"pa_simple_read\0").map_err(|e| e.to_string())?,
                        *lib.get(b"pa_simple_free\0").map_err(|e| e.to_string())?,
                    )
                };
                let spec = SampleSpec {
                    format: 3,
                    rate: 16000,
                    channels: 1,
                };
                let buffers = BufferAttr {
                    maxlength: u32::MAX,
                    tlength: u32::MAX,
                    prebuf: u32::MAX,
                    minreq: u32::MAX,
                    fragsize: 640,
                };
                let mut error = 0;
                // SAFETY: All pointers are valid for the call; null selects the default
                // server, device and channel map. The returned stream is freed below.
                let handle = unsafe {
                    open(
                        std::ptr::null(),
                        c"Loors".as_ptr(),
                        2,
                        std::ptr::null(),
                        c"Dictation".as_ptr(),
                        &spec,
                        std::ptr::null(),
                        (&buffers as *const BufferAttr).cast(),
                        &mut error,
                    )
                };
                if handle.is_null() {
                    return Err(format!(
                        "Could not open the default microphone (PulseAudio error {error})"
                    ));
                }
                // Signal readiness only after the device has opened.
                let _ = ready_tx.send(Ok(()));
                let mut pcm = Vec::new();
                let mut block = [0u8; 640];
                let mut failure = None;
                while !stop.load(Ordering::Acquire) && pcm.len() < 16000 * 2 * 300 {
                    // SAFETY: The stream is live and block is writable for its full length.
                    let status =
                        unsafe { read(handle, block.as_mut_ptr().cast(), block.len(), &mut error) };
                    if status < 0 {
                        failure = Some(format!(
                            "Microphone capture failed (PulseAudio error {error})"
                        ));
                        break;
                    }
                    // Publish only the signal level, never the audio samples.
                    let mean_square = block
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|sample| {
                            let value = f32::from(i16::from_le_bytes(*sample)) / 32768.0;
                            value * value
                        })
                        .sum::<f32>()
                        / (block.len() / 2) as f32;
                    level.fetch_max(mean_square.sqrt().to_bits(), Ordering::Relaxed);
                    pcm.extend_from_slice(&block);
                }
                level.store(0, Ordering::Relaxed);
                // SAFETY: This is the live stream returned by open, freed exactly once.
                unsafe { free(handle) };
                if let Some(error) = failure {
                    return Err(error);
                }
                let audible = pcm
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .any(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs() > 66);
                Ok(if audible { wav(pcm) } else { String::new() })
            };
            let result = record();
            // If opening failed, dropping ready_tx signals the error via result.
            let _ = result_tx.send(result);
        });
        match tokio::time::timeout(std::time::Duration::from_secs(15), ready_rx).await {
            Ok(Ok(result)) => result,
            Err(_) => {
                sessions()
                    .lock()
                    .map_err(|_| "Microphone lock unavailable")?
                    .remove(&id);
                Err("The microphone service did not respond".into())
            }
            Ok(Err(_)) => {
                let session = sessions()
                    .lock()
                    .map_err(|_| "Microphone lock unavailable")?
                    .remove(&id);
                if let Some(mut session) = session {
                    // Session has a Drop implementation, so await by mutable reference.
                    (&mut session.result)
                        .await
                        .unwrap_or_else(|_| Err("Microphone worker stopped".into()))
                        .map(|_| ())
                } else {
                    Err("Microphone recording was cancelled".into())
                }
            }
        }
    }

    pub fn current_level(id: &str) -> f32 {
        sessions()
            .lock()
            .ok()
            .and_then(|sessions| {
                sessions
                    .get(id)
                    .map(|session| f32::from_bits(session.level.swap(0, Ordering::Relaxed)))
            })
            .unwrap_or(0.0)
    }

    pub async fn finish(id: String, discard: bool) -> Result<String, String> {
        let mut session = sessions()
            .lock()
            .map_err(|_| "Microphone lock unavailable")?
            .remove(&id)
            .ok_or("Microphone recording not found")?;
        session.stop.store(true, Ordering::Release);
        if discard {
            return Ok(String::new());
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), &mut session.result)
            .await
            .map_err(|_| "Microphone did not stop in time".to_owned())?
            .map_err(|_| "Microphone worker stopped".to_owned())?
    }
    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn recording_is_a_mono_16khz_wav() {
            let bytes = STANDARD
                .decode(wav(vec![1, 0, 2, 0]))
                .expect("valid base64");
            assert_eq!(&bytes[..4], b"RIFF");
            assert_eq!(&bytes[8..16], b"WAVEfmt ");
            assert_eq!(&bytes[22..24], &1u16.to_le_bytes());
            assert_eq!(&bytes[24..28], &16000u32.to_le_bytes());
            assert_eq!(&bytes[40..44], &4u32.to_le_bytes());
            assert_eq!(&bytes[44..], &[1, 0, 2, 0]);
        }
    }
}

pub(super) use capture::{current_level, finish, start};
