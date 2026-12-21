use parking_lot::Mutex;
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use tauri::{AppHandle, Emitter};

#[derive(Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PtyStatus {
    Running,
    Idle,
    Exited,
    Error,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct PtyStatusEvent {
    session_id: String,
    status: PtyStatus,
}

pub struct PtySession {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    reader_handle: Option<std::thread::JoinHandle<()>>,
    idle_handle: Option<std::thread::JoinHandle<()>>,
}

pub struct PtyManager {
    sessions: HashMap<String, Arc<Mutex<PtySession>>>,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct PtyOutput {
    session_id: String,
    data: String,
}

impl PtyManager {
    pub fn new() -> Self {
        Self {
            sessions: HashMap::new(),
        }
    }

    pub fn create_session(
        &mut self,
        id: &str,
        cwd: &str,
        cols: u16,
        rows: u16,
        app: AppHandle,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let pty_system = native_pty_system();

        let pair = pty_system.openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;

        // Determine shell
        let shell = Self::get_shell();

        let mut cmd = CommandBuilder::new(&shell);
        cmd.cwd(cwd);

        // Set environment
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");

        // Suppress macOS zsh session save/restore prompts
        cmd.env("SHELL_SESSIONS_DISABLE", "1");

        // Remove CLAUDECODE so Claude Code CLI works inside GlassWork terminals
        cmd.env_remove("CLAUDECODE");

        let child = pair.slave.spawn_command(cmd)?;

        // Shared state for status tracking
        let last_output_at = Arc::new(Mutex::new(Instant::now()));
        let status = Arc::new(Mutex::new(PtyStatus::Idle));

        // Create reader for PTY output
        let mut reader = pair.master.try_clone_reader()?;
        let session_id = id.to_string();
        let app_clone = app.clone();
        let last_output_reader = last_output_at.clone();
        let status_reader = status.clone();

        let reader_handle = std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => {
                        // EOF — process exited
                        *status_reader.lock() = PtyStatus::Exited;
                        let _ = app_clone.emit(
                            "pty:status",
                            PtyStatusEvent {
                                session_id: session_id.clone(),
                                status: PtyStatus::Exited,
                            },
                        );
                        break;
                    }
                    Ok(n) => {
                        *last_output_reader.lock() = Instant::now();
                        let prev = status_reader.lock().clone();
                        if prev != PtyStatus::Running {
                            *status_reader.lock() = PtyStatus::Running;
                            let _ = app_clone.emit(
                                "pty:status",
                                PtyStatusEvent {
                                    session_id: session_id.clone(),
                                    status: PtyStatus::Running,
                                },
                            );
                        }

                        let data = String::from_utf8_lossy(&buf[..n]).to_string();
                        let _ = app_clone.emit(
                            "pty:output",
                            PtyOutput {
                                session_id: session_id.clone(),
                                data,
                            },
                        );
                    }
                    Err(e) => {
                        tracing::error!("PTY read error: {}", e);
                        *status_reader.lock() = PtyStatus::Error;
                        let _ = app_clone.emit(
                            "pty:status",
                            PtyStatusEvent {
                                session_id: session_id.clone(),
                                status: PtyStatus::Error,
                            },
                        );
                        break;
                    }
                }
            }
            tracing::debug!("PTY reader thread exiting for session");
        });

        // Idle detection thread
        let idle_session_id = id.to_string();
        let idle_app = app.clone();
        let last_output_idle = last_output_at;
        let status_idle = status;

        let idle_handle = std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(2));

            let current = status_idle.lock().clone();
            if current == PtyStatus::Exited || current == PtyStatus::Error {
                break;
            }

            if current == PtyStatus::Running
                && last_output_idle.lock().elapsed() >= std::time::Duration::from_secs(2)
            {
                *status_idle.lock() = PtyStatus::Idle;
                let _ = idle_app.emit(
                    "pty:status",
                    PtyStatusEvent {
                        session_id: idle_session_id.clone(),
                        status: PtyStatus::Idle,
                    },
                );
            }
        });

        // Take the writer ONCE and store it
        let writer = pair.master.take_writer()?;

        let session = PtySession {
            master: pair.master,
            writer,
            child,
            reader_handle: Some(reader_handle),
            idle_handle: Some(idle_handle),
        };

        self.sessions
            .insert(id.to_string(), Arc::new(Mutex::new(session)));
        tracing::info!("Created PTY session: {}", id);

        // Emit initial idle status so frontend is in sync
        let _ = app.emit(
            "pty:status",
            PtyStatusEvent {
                session_id: id.to_string(),
                status: PtyStatus::Idle,
            },
        );

        Ok(())
    }

    /// True only when the shell process is still running. Reconnecting to a
    /// map entry whose child exited leaves the UI attached to a dead writer:
    /// a blank terminal that cannot accept input.
    pub fn has_live_session(&mut self, session_id: &str) -> bool {
        let Some(session) = self.sessions.get(session_id) else {
            return false;
        };
        let live = session
            .lock()
            .child
            .try_wait()
            .map(|status| status.is_none())
            .unwrap_or(false);
        if !live {
            let _ = self.close_session(session_id);
        }
        live
    }

    pub fn write(
        &self,
        session_id: &str,
        data: &[u8],
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let session = self
            .sessions
            .get(session_id)
            .ok_or_else(|| format!("Session not found: {}", session_id))?;

        let mut session = session.lock();

        // Chunk large writes to avoid overflowing the OS PTY input buffer (~4096 bytes on macOS).
        for chunk in data.chunks(1024) {
            session.writer.write_all(chunk)?;
            session.writer.flush()?;
        }

        Ok(())
    }

    pub fn resize(
        &self,
        session_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let session = self
            .sessions
            .get(session_id)
            .ok_or_else(|| format!("Session not found: {}", session_id))?;

        let session = session.lock();
        session.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;

        tracing::debug!("Resized PTY {} to {}x{}", session_id, cols, rows);
        Ok(())
    }

    pub fn close_session(
        &mut self,
        session_id: &str,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        if let Some(session) = self.sessions.remove(session_id) {
            let mut session = session.lock();

            // Kill the child process
            // Killing an already-exited child is harmless. Still join both
            // worker threads and retire the session entry.
            let _ = session.child.kill();

            // Wait for reader thread to finish
            if let Some(handle) = session.reader_handle.take() {
                let _ = handle.join();
            }

            // Wait for idle detection thread to finish
            if let Some(handle) = session.idle_handle.take() {
                let _ = handle.join();
            }

            tracing::info!("Closed PTY session: {}", session_id);
        }

        Ok(())
    }

    fn get_shell() -> String {
        // Try to get user's preferred shell
        std::env::var("SHELL").unwrap_or_else(|_| {
            if cfg!(target_os = "windows") {
                "powershell.exe".to_string()
            } else {
                "/bin/bash".to_string()
            }
        })
    }
}

impl Default for PtyManager {
    fn default() -> Self {
        Self::new()
    }
}

pub fn resolve_working_directory(working_directory: Option<&str>) -> Result<String, String> {
    let path = match working_directory
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value) => PathBuf::from(value),
        None => dirs::home_dir().ok_or_else(|| "Home directory not available".to_string())?,
    };

    if !path.exists() {
        return Err(format!(
            "Terminal working directory does not exist: {}",
            path.display()
        ));
    }
    if !path.is_dir() {
        return Err(format!(
            "Terminal working directory is not a directory: {}",
            path.display()
        ));
    }

    Ok(path.to_string_lossy().to_string())
}

#[cfg(test)]
mod tests {
    use super::resolve_working_directory;
    use std::path::Path;

    #[test]
    fn resolves_home_for_empty_request() {
        let cwd = resolve_working_directory(None).expect("home directory should resolve");
        assert!(Path::new(&cwd).is_dir());

        let empty = resolve_working_directory(Some("   ")).expect("empty cwd should use home");
        assert_eq!(cwd, empty);
    }

    #[test]
    fn accepts_existing_directory() {
        let temp_dir = std::env::temp_dir();
        let cwd = resolve_working_directory(Some(&temp_dir.to_string_lossy()))
            .expect("temp directory should resolve");
        assert_eq!(cwd, temp_dir.to_string_lossy().to_string());
    }

    #[test]
    fn rejects_missing_directory() {
        let missing = std::env::temp_dir().join(format!(
            "glasswork-missing-terminal-cwd-{}",
            uuid::Uuid::new_v4()
        ));
        let error = resolve_working_directory(Some(&missing.to_string_lossy()))
            .expect_err("missing directory should fail");
        assert!(error.contains("does not exist"));
    }

    #[test]
    fn rejects_file_path() {
        let file = std::env::temp_dir().join(format!(
            "glasswork-terminal-cwd-file-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(&file, b"not a directory").expect("failed to create temp file");

        let error = resolve_working_directory(Some(&file.to_string_lossy()))
            .expect_err("file path should fail");
        let _ = std::fs::remove_file(&file);

        assert!(error.contains("not a directory"));
    }
}
