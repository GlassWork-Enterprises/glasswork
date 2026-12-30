use crate::utils::atomic_file::write_private_file_atomically;
use aes_gcm::{
    aead::{rand_core::RngCore, Aead, KeyInit, OsRng},
    Aes256Gcm, Nonce,
};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

type StoreResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The OS-vault service every GlassWork secret is filed under. The file
/// sandbox refuses agent commands that name it (`security::sandbox`).
pub const SERVICE_NAME: &str = "com.glasswork.api_keys";

/// Packaged smoke tests use a private encrypted store for their entire
/// process lifetime, including crash recovery. HOME does not isolate the
/// logged-in user's OS credential vault.
const SMOKE_STATE_DIR_ENV: &str = "GLASSWORK_SMOKE_STATE_DIR";

fn parse_smoke_storage_dir(
    value: Option<&OsStr>,
) -> Result<Option<PathBuf>, Box<dyn std::error::Error + Send + Sync>> {
    let Some(value) = value else { return Ok(None) };
    let path = PathBuf::from(value);
    if !path.is_absolute() {
        return Err(format!("{SMOKE_STATE_DIR_ENV} must be an absolute directory path").into());
    }
    Ok(Some(path))
}

fn smoke_storage_dir() -> Result<Option<PathBuf>, Box<dyn std::error::Error + Send + Sync>> {
    parse_smoke_storage_dir(std::env::var_os(SMOKE_STATE_DIR_ENV).as_deref())
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn account_name(provider: &str) -> String {
    format!("glasswork:{provider}")
}

/// macOS `security` reports a missing item with exit status 44
/// (errSecItemNotFound) and "could not be found"; any other failure is real.
#[cfg(any(target_os = "macos", test))]
fn macos_item_not_found(status: Option<i32>, stderr: &[u8]) -> bool {
    status == Some(44)
        || String::from_utf8_lossy(stderr)
            .to_lowercase()
            .contains("could not be found")
}

#[cfg(target_os = "macos")]
fn get_os_keychain_secret(
    provider: &str,
) -> Result<Option<String>, Box<dyn std::error::Error + Send + Sync>> {
    let account = account_name(provider);
    // `-g`, not `-w` (see `macos_password_line`). Both make the same
    // keychain call, so the item's access list answers as before. The
    // attribute dump `-g` prints on stdout is unused.
    let output = std::process::Command::new("/usr/bin/security")
        .args([
            "find-generic-password",
            "-a",
            &account,
            "-s",
            SERVICE_NAME,
            "-g",
        ])
        .stdout(std::process::Stdio::null())
        .output()?;
    macos_read_outcome(output.status.code(), &output.stderr)
}

/// Classifies a `find-generic-password -g` run. Only a successful run
/// prints the password line, but a failure's stderr goes into a logged
/// error, so that line is dropped from it all the same.
#[cfg(any(target_os = "macos", test))]
fn macos_read_outcome(
    status: Option<i32>,
    stderr: &[u8],
) -> Result<Option<String>, Box<dyn std::error::Error + Send + Sync>> {
    if status == Some(0) {
        return macos_password_line(stderr).map(Some);
    }
    if macos_item_not_found(status, stderr) {
        return Ok(None);
    }
    let stderr = String::from_utf8_lossy(stderr);
    let reason: Vec<&str> = stderr
        .lines()
        .filter(|line| !line.starts_with("password:"))
        .collect();
    Err(format!("macOS Keychain read failed: {}", reason.join("\n").trim()).into())
}

/// The key in the `password:` line that `find-generic-password -g` prints
/// last on stderr.
///
/// `-w` cannot be read back exactly: it prints the key as hex when any byte
/// fails C `isprint()` (all non-ASCII UTF-8, tab, CR) and prints an
/// all-hex-digit key raw, so the two look alike. `-g` prints the key with
/// `print_buffer` (Apple's SecurityTool/macOS/keychain_utilities.c), whose
/// shapes cannot be confused: `"<key>"` when every byte is printable ASCII
/// other than `\`, else `0x<HEX> `, followed by ` "<key, octal-escaped>"`
/// when some byte is. Errors never quote the line: it holds the key.
#[cfg(any(target_os = "macos", test))]
fn macos_password_line(stderr: &[u8]) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    const UNREADABLE: &str =
        "macOS Keychain read failed: `security` printed no password line GlassWork can read";
    // Attribute warnings can come first; the password line is always last.
    let line = stderr
        .strip_suffix(b"\n")
        .and_then(|text| text.rsplit(|&byte| byte == b'\n').next())
        .and_then(|line| line.strip_prefix(b"password: "))
        .ok_or(UNREADABLE)?;

    let key = if let Some(hex_and_copy) = line.strip_prefix(b"0x") {
        // The hex holds every byte; the quoted copy after it is redundant.
        let end = hex_and_copy
            .iter()
            .position(|&byte| byte == b' ')
            .ok_or(UNREADABLE)?;
        let (pairs, odd) = hex_and_copy[..end].as_chunks::<2>();
        if end == 0 || !odd.is_empty() {
            return Err(UNREADABLE.into());
        }
        pairs
            .iter()
            .map(|&[high, low]| {
                let high = char::from(high).to_digit(16)?;
                let low = char::from(low).to_digit(16)?;
                Some((high * 16 + low) as u8)
            })
            .collect::<Option<Vec<u8>>>()
            .ok_or(UNREADABLE)?
    } else if line.is_empty() {
        // `print_buffer` prints nothing for an empty key.
        Vec::new()
    } else {
        let quoted = line
            .strip_prefix(b"\"")
            .and_then(|rest| rest.strip_suffix(b"\""))
            .ok_or(UNREADABLE)?;
        // Any other byte would have sent the key down the hex path.
        if !quoted
            .iter()
            .all(|&byte| (b' '..=b'~').contains(&byte) && byte != b'\\')
        {
            return Err(UNREADABLE.into());
        }
        quoted.to_vec()
    };
    String::from_utf8(key)
        .map_err(|_| "macOS Keychain read failed: the stored key is not UTF-8".into())
}

#[cfg(target_os = "macos")]
fn set_os_keychain_secret(
    provider: &str,
    api_key: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    macos_add_generic_password(
        std::path::Path::new("/usr/bin/security"),
        &account_name(provider),
        api_key,
    )
}

/// The longest line `security -i` runs whole, newline included. It reads
/// each line into a 4096-byte buffer (`MAX_LINE_LEN` in Apple's
/// SecurityTool/macOS/security.c) that also holds the closing NUL, and runs
/// the tail of a longer line as a second command.
#[cfg(any(target_os = "macos", test))]
const SECURITY_LINE_MAX: usize = 4095;

/// One argument for the `security -i` line parser: single-quoted, with a
/// backslash before each backslash or quote.
#[cfg(any(target_os = "macos", test))]
fn security_quote(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('\'');
    for ch in value.chars() {
        if matches!(ch, '\\' | '\'') {
            quoted.push('\\');
        }
        quoted.push(ch);
    }
    quoted.push('\'');
    quoted
}

/// The `add-generic-password` command as one `security -i` stdin line.
/// Errors never quote the key: callers log them.
#[cfg(any(target_os = "macos", test))]
fn add_generic_password_line(
    account: &str,
    secret: &str,
) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    // A newline would end the line early, and a NUL ends a C string.
    if [account, secret]
        .iter()
        .any(|value| value.contains(['\n', '\0']))
    {
        return Err(
            "macOS Keychain write refused: the account or key contains a newline or NUL".into(),
        );
    }
    // The newline is load-bearing: `security -i` silently drops an
    // unterminated last line and still exits 0.
    let line = format!(
        "add-generic-password -a {} -s {} -w {} -U\n",
        security_quote(account),
        security_quote(SERVICE_NAME),
        security_quote(secret),
    );
    if line.len() > SECURITY_LINE_MAX {
        return Err(format!(
            "macOS Keychain write refused: a {}-byte key is longer than `security -i` reads in one line",
            secret.len()
        )
        .into());
    }
    Ok(line)
}

/// Stores a key with `security -i`, which reads the command from stdin.
/// The key never enters argv, which `ps` shows to every process of the
/// user and exec auditing (EDR, `eslogger`) records.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn macos_add_generic_password(
    security: &std::path::Path,
    account: &str,
    secret: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use std::io::Write;
    use std::process::Stdio;

    let line = add_generic_password_line(account, secret)?;
    let mut child = std::process::Command::new(security)
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // Closing stdin ends the session; the child is reaped either way.
    let mut stdin = child.stdin.take().ok_or("security -i has no stdin")?;
    let written = stdin.write_all(line.as_bytes());
    drop(stdin);
    let output = child.wait_with_output()?;
    written?;

    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "macOS Keychain write failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into())
    }
}

#[cfg(target_os = "macos")]
fn delete_os_keychain_secret(
    provider: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let account = account_name(provider);
    let output = std::process::Command::new("/usr/bin/security")
        .args([
            "delete-generic-password",
            "-a",
            &account,
            "-s",
            SERVICE_NAME,
        ])
        .output()?;

    if output.status.success() || macos_item_not_found(output.status.code(), &output.stderr) {
        Ok(())
    } else {
        Err(format!(
            "macOS Keychain delete failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into())
    }
}

/// `secret-tool` reports a missing item silently (lookup exits 1 with no
/// output) or with "not found"; any other stderr is a real failure.
#[cfg(any(target_os = "linux", test))]
fn secret_tool_item_not_found(stderr: &[u8]) -> bool {
    let stderr = String::from_utf8_lossy(stderr);
    stderr.trim().is_empty() || stderr.to_lowercase().contains("not found")
}

/// A Secret Service this session cannot reach (no D-Bus session, no
/// `org.freedesktop.secrets` provider). It is as absent as a missing
/// `secret-tool`: `set_api_key` stores into the encrypted fallback
/// instead, so a delete there has nothing to remove from the vault.
#[cfg(any(target_os = "linux", test))]
fn secret_service_unreachable(stderr: &[u8]) -> bool {
    let stderr = String::from_utf8_lossy(stderr).to_lowercase();
    stderr.contains("cannot autolaunch d-bus")
        || stderr.contains("org.freedesktop.secrets")
        || stderr.contains("was not provided by any .service files")
}

#[cfg(target_os = "linux")]
fn secret_tool_available() -> bool {
    std::process::Command::new("secret-tool")
        .arg("--version")
        .output()
        .map(|output| {
            output.status.success() || !output.stdout.is_empty() || !output.stderr.is_empty()
        })
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn get_os_keychain_secret(
    provider: &str,
) -> Result<Option<String>, Box<dyn std::error::Error + Send + Sync>> {
    if !secret_tool_available() {
        return Ok(None);
    }

    let account = account_name(provider);
    let output = std::process::Command::new("secret-tool")
        .args(["lookup", "service", SERVICE_NAME, "account", &account])
        .output()?;

    if output.status.success() {
        let secret = String::from_utf8(output.stdout)?
            .trim_end_matches(['\n', '\r'])
            .to_string();
        return Ok((!secret.is_empty()).then_some(secret));
    }

    if secret_tool_item_not_found(&output.stderr) {
        return Ok(None);
    }

    Err(format!(
        "Linux Secret Service read failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    )
    .into())
}

#[cfg(target_os = "linux")]
fn set_os_keychain_secret(
    provider: &str,
    api_key: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if !secret_tool_available() {
        return Err("Linux Secret Service command `secret-tool` is not available".into());
    }

    let account = account_name(provider);
    let label = format!("GlassWork API key ({provider})");
    let mut child = std::process::Command::new("secret-tool")
        .args([
            "store",
            "--label",
            &label,
            "service",
            SERVICE_NAME,
            "account",
            &account,
        ])
        .stdin(std::process::Stdio::piped())
        .spawn()?;

    if let Some(stdin) = child.stdin.as_mut() {
        use std::io::Write;
        stdin.write_all(api_key.as_bytes())?;
    }

    let output = child.wait_with_output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "Linux Secret Service write failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into())
    }
}

#[cfg(target_os = "linux")]
fn delete_os_keychain_secret(
    provider: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if !secret_tool_available() {
        return Ok(());
    }

    let account = account_name(provider);
    let output = std::process::Command::new("secret-tool")
        .args(["clear", "service", SERVICE_NAME, "account", &account])
        .output()?;

    if output.status.success()
        || secret_tool_item_not_found(&output.stderr)
        || secret_service_unreachable(&output.stderr)
    {
        Ok(())
    } else {
        Err(format!(
            "Linux Secret Service delete failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into())
    }
}

#[cfg(target_os = "windows")]
fn wide_string(value: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;

    std::ffi::OsStr::new(value)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(target_os = "windows")]
fn credential_target(provider: &str) -> String {
    format!("{SERVICE_NAME}/{}", account_name(provider))
}

#[cfg(target_os = "windows")]
fn get_os_keychain_secret(
    provider: &str,
) -> Result<Option<String>, Box<dyn std::error::Error + Send + Sync>> {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_FOUND};
    use windows_sys::Win32::Security::Credentials::{
        CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC,
    };

    let target = wide_string(&credential_target(provider));
    let mut credential: *mut CREDENTIALW = std::ptr::null_mut();
    let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) };

    if ok == 0 {
        let code = unsafe { GetLastError() };
        if code == ERROR_NOT_FOUND {
            return Ok(None);
        }
        return Err(format!(
            "Windows Credential Manager read failed: {}",
            std::io::Error::from_raw_os_error(code as i32)
        )
        .into());
    }

    let bytes = unsafe {
        let credential_ref = &*credential;
        if credential_ref.CredentialBlob.is_null() || credential_ref.CredentialBlobSize == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(
                credential_ref.CredentialBlob,
                credential_ref.CredentialBlobSize as usize,
            )
            .to_vec()
        }
    };
    unsafe { CredFree(credential.cast()) };

    if bytes.is_empty() {
        return Ok(None);
    }
    Ok(Some(String::from_utf8(bytes)?))
}

#[cfg(target_os = "windows")]
fn set_os_keychain_secret(
    provider: &str,
    api_key: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Security::Credentials::{
        CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };

    let mut target = wide_string(&credential_target(provider));
    let mut username = wide_string(&account_name(provider));
    let mut blob = api_key.as_bytes().to_vec();
    let credential = CREDENTIALW {
        Flags: 0,
        Type: CRED_TYPE_GENERIC,
        TargetName: target.as_mut_ptr(),
        Comment: std::ptr::null_mut(),
        LastWritten: unsafe { std::mem::zeroed() },
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        AttributeCount: 0,
        Attributes: std::ptr::null_mut(),
        TargetAlias: std::ptr::null_mut(),
        UserName: username.as_mut_ptr(),
    };

    let ok = unsafe { CredWriteW(&credential, 0) };
    if ok != 0 {
        return Ok(());
    }

    let code = unsafe { GetLastError() };
    Err(format!(
        "Windows Credential Manager write failed: {}",
        std::io::Error::from_raw_os_error(code as i32)
    )
    .into())
}

#[cfg(target_os = "windows")]
fn delete_os_keychain_secret(
    provider: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_FOUND};
    use windows_sys::Win32::Security::Credentials::{CredDeleteW, CRED_TYPE_GENERIC};

    let target = wide_string(&credential_target(provider));
    let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
    if ok != 0 {
        return Ok(());
    }

    let code = unsafe { GetLastError() };
    if code == ERROR_NOT_FOUND {
        return Ok(());
    }
    Err(format!(
        "Windows Credential Manager delete failed: {}",
        std::io::Error::from_raw_os_error(code as i32)
    )
    .into())
}

fn storage_dir() -> Result<PathBuf, Box<dyn std::error::Error + Send + Sync>> {
    let dir = match smoke_storage_dir()? {
        Some(dir) => dir,
        None => dirs::home_dir()
            .ok_or("Could not determine home directory")?
            .join(".glasswork"),
    };
    if !dir.exists() {
        fs::create_dir_all(&dir)?;
    }
    Ok(dir)
}

/// Serializes every read-modify-write of the fallback store. Without it two
/// saves read the same map and the second write drops the first one's key.
static FALLBACK_STORE: Mutex<()> = Mutex::new(());

type Secrets = HashMap<String, String>;

/// Runs `body` on the decrypted fallback store and writes it back if the
/// store changed, all under one lock.
fn with_fallback_store<T>(body: impl FnOnce(&mut Secrets) -> T) -> StoreResult<T> {
    with_fallback_store_in(&storage_dir()?, body)
}

fn with_fallback_store_in<T>(dir: &Path, body: impl FnOnce(&mut Secrets) -> T) -> StoreResult<T> {
    let _guard = FALLBACK_STORE.lock();
    let before = read_encrypted_store(dir)?;
    let mut store = before.clone();
    let value = body(&mut store);
    if store != before {
        write_encrypted_store(dir, &store)?;
    }
    Ok(value)
}

fn key_file_path(dir: &Path) -> PathBuf {
    dir.join(".encryption_key")
}

fn store_file_path(dir: &Path) -> PathBuf {
    dir.join("api_keys.enc")
}

/// Moves an unreadable file aside so the next write cannot destroy what may
/// still be recoverable (with a backup of the other file, for instance).
/// Fails rather than let the caller overwrite it.
fn quarantine(path: &Path, reason: &str) -> StoreResult<()> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".corrupt-{}", uuid::Uuid::new_v4()));
    let kept = path.with_file_name(name);
    fs::rename(path, &kept)
        .map_err(|error| format!("{reason}, and it could not be moved aside: {error}"))?;
    tracing::error!("{reason}. Kept it at {}", kept.display());
    Ok(())
}

fn read_encryption_key(dir: &Path) -> StoreResult<Option<[u8; 32]>> {
    let path = key_file_path(dir);
    if !path.exists() {
        return Ok(None);
    }
    match fs::read(&path)?.try_into() {
        Ok(key) => Ok(Some(key)),
        Err(_) => {
            quarantine(&path, "The credential encryption key has the wrong length")?;
            Ok(None)
        }
    }
}

fn get_or_create_encryption_key(dir: &Path) -> StoreResult<[u8; 32]> {
    if let Some(key) = read_encryption_key(dir)? {
        return Ok(key);
    }
    let mut key = [0u8; 32];
    OsRng.fill_bytes(&mut key);
    write_private_file_atomically(&key_file_path(dir), &key)?;
    tracing::info!("Generated new encryption key");
    Ok(key)
}

/// A store that cannot be decrypted is quarantined and read as empty: the
/// user can save keys again, and the old file is still there. A failed read
/// is an error, since the file itself may be fine.
fn read_encrypted_store(dir: &Path) -> StoreResult<Secrets> {
    let path = store_file_path(dir);
    if !path.exists() {
        return Ok(Secrets::new());
    }
    let data = fs::read(&path)?;
    let opened = match read_encryption_key(dir)? {
        Some(key) => decrypt_store(&key, &data),
        None => Err("its encryption key is missing or damaged"),
    };
    match opened {
        Ok(store) => Ok(store),
        Err(reason) => {
            quarantine(
                &path,
                &format!("The encrypted API key store is unreadable: {reason}"),
            )?;
            Ok(Secrets::new())
        }
    }
}

fn decrypt_store(key: &[u8; 32], data: &[u8]) -> Result<Secrets, &'static str> {
    // 12 (nonce) + 16 (auth tag)
    if data.len() < 28 {
        return Err("the file is truncated");
    }
    let (nonce, ciphertext) = data.split_at(12);
    let plaintext = Aes256Gcm::new(key.into())
        .decrypt(Nonce::from_slice(nonce), ciphertext)
        .map_err(|_| "it does not decrypt with the current key")?;
    serde_json::from_slice(&plaintext).map_err(|_| "its contents are not valid")
}

fn write_encrypted_store(dir: &Path, store: &Secrets) -> StoreResult<()> {
    let key = get_or_create_encryption_key(dir)?;
    let mut nonce = [0u8; 12];
    OsRng.fill_bytes(&mut nonce);
    let ciphertext = Aes256Gcm::new(&key.into())
        .encrypt(
            Nonce::from_slice(&nonce),
            serde_json::to_string(store)?.as_bytes(),
        )
        .map_err(|e| format!("Failed to encrypt API key store: {}", e))?;
    let output = [nonce.as_slice(), &ciphertext].concat();
    write_private_file_atomically(&store_file_path(dir), &output)?;
    Ok(())
}

/// Every value this store reads or writes, provider keys and connector
/// secrets alike, is remembered for redaction by value in files that can
/// leave the machine (`llm::redact::redact_export_text`).
pub fn get_api_key(
    provider: &str,
) -> Result<Option<String>, Box<dyn std::error::Error + Send + Sync>> {
    let key = read_api_key(provider)?;
    if let Some(key) = key.as_deref() {
        crate::llm::redact::remember_stored_secret(key);
    }
    Ok(key)
}

fn read_api_key(
    provider: &str,
) -> Result<Option<String>, Box<dyn std::error::Error + Send + Sync>> {
    if smoke_storage_dir()?.is_some() {
        return with_fallback_store(|store| store.get(provider).cloned());
    }
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    match get_os_keychain_secret(provider) {
        Ok(Some(secret)) => return Ok(Some(secret)),
        Ok(None) => {}
        Err(error) => {
            tracing::warn!("Failed to read OS keychain for provider {provider}: {error}");
        }
    }

    let fallback = with_fallback_store(|store| store.get(provider).cloned())?;

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    if let Some(secret) = fallback.as_deref() {
        match set_os_keychain_secret(provider, secret) {
            Ok(()) => {
                // A save may have replaced the value since it was read; only
                // the copy that reached the vault may go.
                let pruned = with_fallback_store(|store| {
                    if store.get(provider).is_some_and(|kept| kept == secret) {
                        store.remove(provider);
                    }
                });
                if let Err(error) = pruned {
                    tracing::warn!(
                        "Migrated API key for {provider} to OS keychain but failed to prune fallback store: {error}"
                    );
                }
            }
            Err(error) => {
                tracing::warn!(
                    "Failed to migrate API key for {provider} into the OS keychain: {error}"
                );
            }
        }
    }

    Ok(fallback)
}

pub fn set_api_key(
    provider: &str,
    api_key: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    crate::llm::redact::remember_stored_secret(api_key);
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    if smoke_storage_dir()?.is_none() {
        match set_os_keychain_secret(provider, api_key) {
            Ok(()) => {
                let _ = with_fallback_store(|store| store.remove(provider));
                tracing::info!("Stored API key for provider in OS keychain: {}", provider);
                return Ok(());
            }
            Err(error) => {
                tracing::warn!(
                "Failed to store API key for provider {provider} in OS keychain; using encrypted fallback: {error}"
            );
                // get_api_key reads the vault first, so an older key left
                // there would shadow the one the fallback is about to hold.
                delete_os_keychain_secret(provider).map_err(|delete_error| {
                    format!(
                        "the OS credential vault refused the key for {provider} ({error}) and could not clear an older copy that would shadow it: {delete_error}"
                    )
                })?;
            }
        }
    }

    with_fallback_store(|store| store.insert(provider.to_string(), api_key.to_string()))?;
    tracing::info!(
        "Stored API key for provider in encrypted local fallback: {}",
        provider
    );
    Ok(())
}

pub fn delete_api_key(provider: &str) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    let vault = match smoke_storage_dir()? {
        None => delete_os_keychain_secret(provider),
        Some(_) => Ok(()),
    };
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    let vault = Ok(());

    // The fallback is pruned even when the vault failed, so a failed delete
    // never leaves a second copy behind.
    let fallback = with_fallback_store(|store| {
        if store.remove(provider).is_some() {
            tracing::info!("Deleting API key for provider: {}", provider);
        }
    });
    deletion_outcome(provider, vault, fallback)
}

/// A key is deleted only when neither store still holds it. Each vault
/// backend already answers Ok for an item that is not there, so a vault
/// error here means the key survived and the caller must say so.
fn deletion_outcome(
    provider: &str,
    vault: Result<(), Box<dyn std::error::Error + Send + Sync>>,
    fallback: Result<(), Box<dyn std::error::Error + Send + Sync>>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    fallback?;
    vault.map_err(|error| {
        format!("the OS credential vault still holds the key for {provider}: {error}").into()
    })
}

// ── Connector credential secrets ───────────────────────────────────
//
// Connector instances (Gmail, Slack bots, GitHub PATs, etc.) hold OAuth
// tokens, bot tokens, and API keys that used to be persisted in plaintext
// inside `connector_instances.config_json`. Block 3 of the tech-debt
// push moves them to the OS keychain (with the same encrypted-file
// fallback as `set_api_key`/`get_api_key`).
//
// Slot key format: `connector::{instance_id}::{field_name}`. The key
// space is namespaced separately from `provider` API keys so neither
// can clobber the other.

fn connector_slot(instance_id: &str, field: &str) -> String {
    format!("connector::{instance_id}::{field}")
}

pub fn set_connector_secret(
    instance_id: &str,
    field: &str,
    value: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    set_api_key(&connector_slot(instance_id, field), value)
}

pub fn get_connector_secret(
    instance_id: &str,
    field: &str,
) -> Result<Option<String>, Box<dyn std::error::Error + Send + Sync>> {
    get_api_key(&connector_slot(instance_id, field))
}

pub fn delete_connector_secret(
    instance_id: &str,
    field: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    delete_api_key(&connector_slot(instance_id, field))
}

#[cfg(test)]
mod connector_secret_tests {
    use super::*;

    #[test]
    fn absent_smoke_configuration_keeps_normal_credential_storage() {
        assert_eq!(parse_smoke_storage_dir(None).unwrap(), None);
    }

    #[test]
    fn smoke_configuration_selects_only_the_explicit_private_directory() {
        let directory = tempfile::tempdir().unwrap();
        assert_eq!(
            parse_smoke_storage_dir(Some(directory.path().as_os_str())).unwrap(),
            Some(directory.path().to_path_buf()),
        );
    }

    #[test]
    fn invalid_smoke_configuration_fails_instead_of_using_production_credentials() {
        for value in ["", ".", "credentials", "../credentials"] {
            assert!(parse_smoke_storage_dir(Some(OsStr::new(value))).is_err());
        }
    }

    #[test]
    fn slot_key_namespaces_separately_from_provider_keys() {
        // The slot key must be unique per (instance_id, field) and not
        // collide with provider API key slots.
        let slot = connector_slot("inst-abc", "access_token");
        assert!(slot.starts_with("connector::"));
        assert_ne!(slot, "openai");
        assert_ne!(slot, "access_token");
    }
}

#[cfg(test)]
mod fallback_store_tests {
    use super::*;

    fn save(dir: &Path, provider: &str, key: &str) {
        with_fallback_store_in(dir, |store| store.insert(provider.into(), key.into())).unwrap();
    }

    fn stored(dir: &Path, provider: &str) -> Option<String> {
        with_fallback_store_in(dir, |store| store.get(provider).cloned()).unwrap()
    }

    /// The one file in `dir` set aside for `name`.
    fn quarantined(dir: &Path, name: &str) -> Vec<u8> {
        let kept: Vec<PathBuf> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                let file = path.file_name().unwrap().to_string_lossy();
                file.starts_with(&format!("{name}.corrupt-"))
            })
            .collect();
        assert_eq!(kept.len(), 1, "{kept:?}");
        fs::read(&kept[0]).unwrap()
    }

    /// A reader holding the old file must never observe a partial rewrite.
    #[cfg(unix)]
    #[test]
    fn replacing_the_store_keeps_an_open_reader_on_the_whole_old_file() {
        use std::io::Read;
        let dir = tempfile::tempdir().unwrap();
        save(dir.path(), "openai", "first");
        let path = store_file_path(dir.path());
        let whole = fs::read(&path).unwrap();
        let mut reader = fs::File::open(&path).unwrap();
        save(dir.path(), "openai", "replacement");
        let mut previous = Vec::new();
        reader.read_to_end(&mut previous).unwrap();
        assert_eq!(previous, whole);
        assert_ne!(fs::read(path).unwrap(), whole);
        assert_eq!(stored(dir.path(), "openai").as_deref(), Some("replacement"));
    }

    #[cfg(unix)]
    #[test]
    fn a_write_that_never_finishes_leaves_the_saved_keys_readable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        save(dir.path(), "openai", "first");
        let whole = fs::read(store_file_path(dir.path())).unwrap();

        // The failure: the write cannot complete, and says so.
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();
        let failed = with_fallback_store_in(dir.path(), |store| {
            store.insert("anthropic".into(), "second".into())
        });
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        assert!(failed.is_err());
        assert_eq!(stored(dir.path(), "openai").as_deref(), Some("first"));
        assert_eq!(fs::read(store_file_path(dir.path())).unwrap(), whole);
    }

    /// A damaged store used to be read as empty, then overwritten.
    #[test]
    fn a_corrupt_store_is_set_aside_and_new_keys_can_be_saved() {
        for damage in ["truncated", "flipped"] {
            let dir = tempfile::tempdir().unwrap();
            save(dir.path(), "openai", "first");
            let mut bytes = fs::read(store_file_path(dir.path())).unwrap();
            match damage {
                "truncated" => bytes.truncate(10),
                _ => bytes[20] ^= 1,
            }
            fs::write(store_file_path(dir.path()), &bytes).unwrap();

            assert_eq!(stored(dir.path(), "openai"), None);
            save(dir.path(), "openai", "second");
            assert_eq!(stored(dir.path(), "openai").as_deref(), Some("second"));
            assert_eq!(quarantined(dir.path(), "api_keys.enc"), bytes);
        }
    }

    /// A damaged key used to be regenerated over, losing every secret. Both
    /// files are kept, so restoring the key restores the store.
    #[test]
    fn a_corrupt_encryption_key_never_costs_the_store_it_opens() {
        let dir = tempfile::tempdir().unwrap();
        save(dir.path(), "openai", "first");
        let key = fs::read(key_file_path(dir.path())).unwrap();
        fs::write(key_file_path(dir.path()), &key[..7]).unwrap();

        save(dir.path(), "openai", "second");
        assert_eq!(stored(dir.path(), "openai").as_deref(), Some("second"));

        assert_eq!(quarantined(dir.path(), ".encryption_key"), &key[..7]);
        let recovered = quarantined(dir.path(), "api_keys.enc");
        let recovered = decrypt_store(&key.try_into().unwrap(), &recovered).unwrap();
        assert_eq!(recovered["openai"], "first");
    }

    #[test]
    fn concurrent_saves_all_survive() {
        let dir = tempfile::tempdir().unwrap();
        std::thread::scope(|scope| {
            for index in 0..16 {
                let dir = dir.path();
                scope.spawn(move || save(dir, &format!("provider-{index}"), "key"));
            }
        });
        let count = with_fallback_store_in(dir.path(), |store| store.len()).unwrap();
        assert_eq!(count, 16);
    }

    #[cfg(unix)]
    #[test]
    fn the_store_and_its_key_are_owner_only_even_over_a_looser_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        save(dir.path(), "openai", "first");
        let paths = [store_file_path(dir.path()), key_file_path(dir.path())];
        fs::set_permissions(&paths[0], fs::Permissions::from_mode(0o644)).unwrap();
        save(dir.path(), "openai", "second");
        for path in paths {
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
}

#[cfg(test)]
mod deletion_tests {
    use super::*;

    /// Settings reported a key deleted while the vault kept it: the vault
    /// error was logged and dropped.
    #[test]
    fn a_vault_delete_failure_is_reported_after_the_fallback_is_pruned() {
        let error = deletion_outcome(
            "openai",
            Err("User interaction is not allowed.".into()),
            Ok(()),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("still holds the key for openai"), "{error}");
        assert!(
            error.contains("User interaction is not allowed."),
            "{error}"
        );
        assert!(deletion_outcome("openai", Ok(()), Err("disk full".into())).is_err());
        assert!(deletion_outcome("openai", Ok(()), Ok(())).is_ok());
    }

    /// A missing item is already deleted; every other failure is real.
    #[test]
    fn each_backend_tells_a_missing_item_from_a_failure() {
        let missing = b"security: SecKeychainSearchCopyNext: The specified item could not be \
                        found in the keychain.";
        assert!(macos_item_not_found(Some(44), b""));
        assert!(macos_item_not_found(Some(1), missing));
        assert!(!macos_item_not_found(
            Some(36),
            b"security: SecKeychainItemDelete: User interaction is not allowed."
        ));
        assert!(!macos_item_not_found(None, b""));

        assert!(secret_tool_item_not_found(b""));
        assert!(secret_tool_item_not_found(
            b"secret-tool: No such secret item: not found"
        ));
        assert!(!secret_tool_item_not_found(
            b"secret-tool: Cannot autolaunch D-Bus without X11 $DISPLAY"
        ));

        // No reachable Secret Service: nothing was stored there, so a
        // delete is done. A refusal from a running service is not.
        assert!(secret_service_unreachable(
            b"secret-tool: Cannot autolaunch D-Bus without X11 $DISPLAY"
        ));
        assert!(secret_service_unreachable(
            b"secret-tool: The name org.freedesktop.secrets was not provided by any .service files"
        ));
        assert!(!secret_service_unreachable(
            b"secret-tool: Cannot delete item: Prompt dismissed"
        ));
    }
}

#[cfg(test)]
mod macos_read_tests {
    use super::*;

    /// Each line is what `security find-generic-password -g` printed on
    /// macOS 15.7 for the key beside it. `-w` printed the non-ASCII and
    /// tab keys as lowercase hex, so a stdio MCP env JSON with an accented
    /// value came back as `7b22…` and failed to parse.
    #[test]
    fn the_password_line_reads_back_byte_for_byte() {
        let cases: [(&[u8], &str); 8] = [
            (b"password: \"sk-1\"\n", "sk-1"),
            (b"password: \"deadbeef\"\n", "deadbeef"),
            (
                b"password: \"it's \"quoted\" $HOME\"\n",
                "it's \"quoted\" $HOME",
            ),
            (b"password: 0x636166C3A9  \"caf\\303\\251\"\n", "caf\u{e9}"),
            (b"password: 0xC3A9 \n", "\u{e9}"),
            (b"password: 0x615C62  \"a\\134b\"\n", "a\\b"),
            (b"password: 0x610962  \"a\\011b\"\n", "a\tb"),
            (b"password: \n", ""),
        ];
        for (stderr, key) in cases {
            assert_eq!(macos_password_line(stderr).unwrap(), key);
        }

        // Synthetic UTF-8 parser fixture, not a credential.
        let json = b"password: 0x7B22544F4B454E223A22636166C3A920E29895227D  \"{\"TOKEN\":\"caf\\303\\251 \\342\\230\\225\"}\"\n"; // gitleaks:allow
        assert_eq!(
            macos_password_line(json).unwrap(),
            "{\"TOKEN\":\"caf\u{e9} \u{2615}\"}"
        );

        // An attribute warning can precede the password line.
        assert_eq!(
            macos_password_line(
                b"security: SecKeychainItemCopyAccess: denied\npassword: \"sk-1\"\n"
            )
            .unwrap(),
            "sk-1"
        );
    }

    /// A line in no shape `print_buffer` prints is refused, never guessed
    /// at, and the refusal is logged, so it must not quote the key.
    #[test]
    fn an_unreadable_password_line_is_refused_without_quoting_it() {
        let lines: [&[u8]; 10] = [
            b"",
            b"canary\n",
            b"password: \"canary\"",
            b"password: \"canary\"\nsecurity: trailing\n",
            b"password: canary\n",
            b"password: \"canary\\134\"\n",
            b"password: \"canary\tkey\"\n",
            b"password: 0x63616E617279\n",
            b"password: 0x63616E61727 \n",
            b"password: 0xcanary \n",
        ];
        for stderr in lines {
            let error = macos_password_line(stderr).unwrap_err().to_string();
            assert!(!error.contains("canary"), "{error}");
        }
        assert!(macos_password_line(b"password: 0x \n").is_err());

        // Hex that is not UTF-8.
        let error = macos_password_line(b"password: 0xFF \n")
            .unwrap_err()
            .to_string();
        assert!(error.contains("not UTF-8"), "{error}");
    }

    #[test]
    fn a_read_tells_a_key_from_a_missing_item_from_a_failure() {
        assert_eq!(
            macos_read_outcome(Some(0), b"password: \"sk-1\"\n").unwrap(),
            Some("sk-1".to_string())
        );
        assert_eq!(
            macos_read_outcome(
                Some(44),
                b"security: SecKeychainSearchCopyNext: The specified item could not be \
                  found in the keychain.\n"
            )
            .unwrap(),
            None
        );

        let error = macos_read_outcome(
            Some(36),
            b"security: SecKeychainItemCopyContent: User interaction is not allowed.\n",
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("User interaction is not allowed."),
            "{error}"
        );

        // A run killed after it printed the key still logs only the reason.
        let error = macos_read_outcome(None, b"password: \"sk-canary\"\nsecurity: interrupted\n")
            .unwrap_err()
            .to_string();
        assert!(error.contains("interrupted"), "{error}");
        assert!(!error.contains("sk-canary"), "{error}");
    }
}

#[cfg(test)]
mod macos_write_tests {
    use super::*;

    #[test]
    fn the_write_line_quotes_each_argument_for_the_security_parser() {
        assert_eq!(security_quote(r"it's a \ key"), r"'it\'s a \\ key'");
        assert_eq!(security_quote(""), "''");
        assert_eq!(
            add_generic_password_line("glasswork:openai", "sk-1").unwrap(),
            "add-generic-password -a 'glasswork:openai' -s 'com.glasswork.api_keys' -w 'sk-1' -U\n"
        );
    }

    /// The refusals are logged, so they must not quote the key.
    #[test]
    fn a_key_one_security_line_cannot_carry_is_refused_without_quoting_it() {
        for key in ["canary\nadd-generic-password", "canary\0"] {
            let error = add_generic_password_line("glasswork:openai", key)
                .unwrap_err()
                .to_string();
            assert!(!error.contains("canary"), "{error}");
        }

        let overhead = add_generic_password_line("glasswork:openai", "")
            .unwrap()
            .len();
        let longest = "k".repeat(SECURITY_LINE_MAX - overhead);
        let line = add_generic_password_line("glasswork:openai", &longest).unwrap();
        assert_eq!(line.len(), SECURITY_LINE_MAX);

        let too_long = format!("canary{longest}");
        let error = add_generic_password_line("glasswork:openai", &too_long)
            .unwrap_err()
            .to_string();
        assert!(!error.contains("canary"), "{error}");
    }

    /// A stand-in `security` that records its argv and stdin, then exits
    /// with `status` after printing `stderr`.
    #[cfg(unix)]
    fn fake_security(dir: &std::path::Path, status: i32, stderr: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let fake = dir.join("security");
        fs::write(
            &fake,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat > '{}'\nprintf '%s' '{stderr}' >&2\nexit {status}\n",
                dir.join("argv").display(),
                dir.join("stdin").display(),
            ),
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        fake
    }

    /// The key went to `security` as an argument, where `ps` and exec
    /// auditing read it.
    #[cfg(unix)]
    #[test]
    fn the_macos_write_sends_the_key_on_stdin_never_in_argv() {
        let dir = tempfile::tempdir().unwrap();
        let fake = fake_security(dir.path(), 0, "");
        let key = "sk-canary-it's \"quoted\" \\ $HOME";

        macos_add_generic_password(&fake, "glasswork:openai", key).unwrap();

        let argv = fs::read_to_string(dir.path().join("argv")).unwrap();
        assert_eq!(argv, "-i\n");
        assert_eq!(
            fs::read_to_string(dir.path().join("stdin")).unwrap(),
            add_generic_password_line("glasswork:openai", key).unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_refused_macos_write_is_an_error_that_carries_the_reason() {
        let dir = tempfile::tempdir().unwrap();
        let fake = fake_security(dir.path(), 36, "User interaction is not allowed.");

        let error = macos_add_generic_password(&fake, "glasswork:openai", "sk-canary")
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("User interaction is not allowed."),
            "{error}"
        );
        assert!(!error.contains("sk-canary"), "{error}");
    }

    /// Writes, replaces, reads and deletes a probe item in the login
    /// keychain through the real `/usr/bin/security`:
    /// `cargo test --lib macos_write_tests -- --ignored`.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "writes a probe item to the login keychain"]
    fn live_security_round_trips_a_key_sent_on_stdin() {
        const PROBE: &str = "keychain-stdin-probe";
        struct Cleanup;
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = delete_os_keychain_secret(PROBE);
            }
        }
        let _cleanup = Cleanup;

        // The backslash makes `security` print this key as hex.
        let hostile = r#"it's "quoted" \ $HOME `id` ; -U -w"#;
        set_os_keychain_secret(PROBE, hostile).unwrap();
        assert_eq!(
            get_os_keychain_secret(PROBE).unwrap().as_deref(),
            Some(hostile)
        );

        // `-w` read the first two back as hex, which looks like the third.
        for key in [
            "{\"TOKEN\":\"caf\u{e9} \u{2615}\"}",
            "tab\there",
            "deadbeef",
        ] {
            set_os_keychain_secret(PROBE, key).unwrap();
            assert_eq!(get_os_keychain_secret(PROBE).unwrap().as_deref(), Some(key));
        }

        // `-U` replaces the item, and the longest line lands whole.
        let overhead = add_generic_password_line(&account_name(PROBE), "")
            .unwrap()
            .len();
        let longest = "k".repeat(SECURITY_LINE_MAX - overhead);
        set_os_keychain_secret(PROBE, &longest).unwrap();
        assert_eq!(
            get_os_keychain_secret(PROBE).unwrap(),
            Some(longest.clone())
        );

        // One byte more is refused before `security` runs.
        assert!(set_os_keychain_secret(PROBE, &format!("{longest}k")).is_err());
        assert_eq!(get_os_keychain_secret(PROBE).unwrap(), Some(longest));

        delete_os_keychain_secret(PROBE).unwrap();
        assert_eq!(get_os_keychain_secret(PROBE).unwrap(), None);
    }
}
