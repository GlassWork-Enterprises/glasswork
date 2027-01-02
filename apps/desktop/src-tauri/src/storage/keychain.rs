use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

type StoreResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The OS-vault service every GlassWork secret is filed under. The file
/// sandbox refuses agent commands that name it (`security::sandbox`).
pub const SERVICE_NAME: &str = if crate::identity::DEVELOPMENT {
    crate::identity::DEV_SERVICE
} else {
    crate::identity::PRODUCTION_SERVICE
};

/// Packaged smoke tests disable credential access for their entire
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

#[cfg(any(target_os = "macos", all(test, unix)))]
fn macos_has_item(security: &Path, provider: &str) -> StoreResult<bool> {
    // Omit both password output switches (-g and -w).
    let output = std::process::Command::new(security)
        .args([
            "find-generic-password",
            "-a",
            &account_name(provider),
            "-s",
            SERVICE_NAME,
        ])
        .stdout(std::process::Stdio::null())
        .output()?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(44) => Ok(false),
        _ => Err(VAULT_ERROR.into()),
    }
}

#[cfg(target_os = "macos")]
fn has_os_keychain_item(provider: &str) -> StoreResult<bool> {
    macos_has_item(Path::new("/usr/bin/security"), provider)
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
    macos_read_outcome(output.status.code(), &Zeroizing::new(output.stderr))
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
        Zeroizing::new(security_quote(secret)).as_str(),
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

    let line = Zeroizing::new(add_generic_password_line(account, secret)?);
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
    stderr.trim().is_empty() || stderr.to_lowercase().contains("no such secret item")
}

#[cfg(any(target_os = "linux", test))]
fn search_result(unlocked: bool, locked: bool) -> StoreResult<bool> {
    match (unlocked, locked) {
        (true, _) => Ok(true),
        (false, false) => Ok(false),
        (false, true) => Err(VAULT_ERROR.into()),
    }
}

#[cfg(target_os = "linux")]
fn has_os_keychain_item(provider: &str) -> StoreResult<bool> {
    // SearchItems returns only object paths. Never unlock or call GetSecret here.
    type Items = Vec<dbus::Path<'static>>;
    let bus = dbus::blocking::Connection::new_session()?;
    let proxy = bus.with_proxy(
        "org.freedesktop.secrets",
        "/org/freedesktop/secrets",
        std::time::Duration::from_secs(5),
    );
    let account = account_name(provider);
    let attributes = HashMap::from([("service", SERVICE_NAME), ("account", account.as_str())]);
    let (unlocked, locked): (Items, Items) = proxy.method_call(
        "org.freedesktop.Secret.Service",
        "SearchItems",
        (attributes,),
    )?;
    search_result(!unlocked.is_empty(), !locked.is_empty())
}

#[cfg(target_os = "linux")]
fn get_os_keychain_secret(
    provider: &str,
) -> Result<Option<String>, Box<dyn std::error::Error + Send + Sync>> {
    let account = account_name(provider);
    let output = std::process::Command::new("secret-tool")
        .args(["lookup", "service", SERVICE_NAME, "account", &account])
        .output()?;

    if output.status.success() {
        let bytes = Zeroizing::new(output.stdout);
        let secret = std::str::from_utf8(&bytes)?
            .trim_end_matches(['\n', '\r'])
            .to_string();
        return Ok((!secret.is_empty()).then_some(secret));
    }

    if output.status.code() == Some(1) && secret_tool_item_not_found(&output.stderr) {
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
    let account = account_name(provider);
    let output = std::process::Command::new("secret-tool")
        .args(["clear", "service", SERVICE_NAME, "account", &account])
        .output()?;

    if output.status.success()
        || (output.status.code() == Some(1) && secret_tool_item_not_found(&output.stderr))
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
fn has_os_keychain_item(provider: &str) -> StoreResult<bool> {
    Ok(with_credential(provider, |_| ())?.is_some())
}

#[cfg(target_os = "windows")]
fn get_os_keychain_secret(provider: &str) -> StoreResult<Option<String>> {
    with_credential(provider, |bytes| {
        std::str::from_utf8(bytes).map(str::to_owned)
    })?
    .transpose()
    .map_err(Into::into)
}

// CredReadW returns the blob even for a presence check. Borrow it only
// inside the callback, then wipe and free the native allocation on drop.
#[cfg(target_os = "windows")]
fn with_credential<T>(provider: &str, read: impl FnOnce(&[u8]) -> T) -> StoreResult<Option<T>> {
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

    struct Credential(*mut CREDENTIALW);
    impl Drop for Credential {
        fn drop(&mut self) {
            use zeroize::Zeroize;
            // SAFETY: the successful CredReadW allocation is exclusively ours.
            unsafe {
                let item = &*self.0;
                if !item.CredentialBlob.is_null() {
                    std::slice::from_raw_parts_mut(
                        item.CredentialBlob,
                        item.CredentialBlobSize as usize,
                    )
                    .zeroize();
                }
                CredFree(self.0.cast());
            }
        }
    }
    let owned = Credential(credential);
    // SAFETY: the buffer remains live until the guard drops after read.
    let item = unsafe { &*owned.0 };
    if item.CredentialBlob.is_null() || item.CredentialBlobSize == 0 {
        return Ok(None);
    }
    let bytes = unsafe {
        std::slice::from_raw_parts(item.CredentialBlob, item.CredentialBlobSize as usize)
    };
    Ok(Some(read(bytes)))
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
    let mut blob = Zeroizing::new(api_key.as_bytes().to_vec());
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

pub(crate) fn storage_dir() -> Result<PathBuf, Box<dyn std::error::Error + Send + Sync>> {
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

type Secrets = HashMap<String, String>;

const VAULT_ERROR: &str = if cfg!(target_os = "linux") {
    "GlassWork couldn't access your system's credential vault. Install secret-tool if needed, start a Secret Service keyring, unlock it and try again."
} else if cfg!(target_os = "macos") {
    "GlassWork couldn't access your system's credential vault. Unlock your login keychain in Keychain Access, allow GlassWork access when prompted and try again."
} else {
    "GlassWork couldn't access your system's credential vault. Check Windows Credential Manager, then sign out of Windows and sign back in before trying again."
};

// Never expose stderr from a credential utility to callers.
fn vault<T>(result: StoreResult<T>) -> StoreResult<T> {
    result.map_err(|_| VAULT_ERROR.into())
}

// The legacy files are migration input only. Never return credentials from
// them, overwrite a newer vault value or delete either file on import failure.
fn migrate_legacy(
    dir: &Path,
    read: impl Fn(&str) -> StoreResult<Option<String>>,
    save: impl Fn(&str, &str) -> StoreResult<()>,
) -> StoreResult<()> {
    let store = dir.join("api_keys.enc");
    let key_path = dir.join(".encryption_key");
    if !store.try_exists()? {
        return Ok(());
    }
    if store.is_symlink() || key_path.is_symlink() {
        return Err("Refusing to import credentials through a symbolic link".into());
    }
    let key_bytes = Zeroizing::new(fs::read(&key_path)?);
    let key: &[u8; 32] = key_bytes
        .as_slice()
        .try_into()
        .map_err(|_| "Invalid legacy key")?;
    let entries = decrypt_store(key, &fs::read(&store)?)?;
    for (slot, secret) in entries {
        let secret = Zeroizing::new(secret);
        if vault(read(&slot))?.map(Zeroizing::new).is_none() {
            vault(save(&slot, &secret))?;
            if vault(read(&slot))?.map(Zeroizing::new).as_deref() != Some(&*secret) {
                return Err(VAULT_ERROR.into());
            }
        }
    }
    fs::remove_file(store)?;
    fs::remove_file(key_path)?;
    Ok(())
}

// Serialize migration before reads, replacements and deletes. A failed
// migration blocks changes until restart, so a stale key cannot reappear.
fn prepare_vault() -> StoreResult<()> {
    static MIGRATION: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    // Old builds used the production namespace. Never import or remove
    // those files when starting a development checkout.
    if cfg!(test) || crate::identity::DEVELOPMENT {
        return Ok(());
    }
    MIGRATION.get_or_init(|| {
        let home = dirs::home_dir().ok_or("Cannot locate the home directory")?;
        migrate_legacy(&home.join(".glasswork"), get_os_keychain_secret, set_os_keychain_secret)
            .map_err(|error| format!("Could not migrate previous GlassWork credentials. {error} Check access to ~/.glasswork and restart GlassWork."))
    }).clone().map_err(Into::into)
}

// Only synthetic unit-test credentials can use the in-process test double.
// Packaged smoke runs cannot read or write the developer's OS vault.
#[cfg(test)]
pub(crate) static TEST_SECRETS: std::sync::LazyLock<parking_lot::Mutex<Secrets>> =
    std::sync::LazyLock::new(Default::default);

fn isolated(provider: &str) -> StoreResult<bool> {
    Ok(smoke_storage_dir()?.is_some() || (cfg!(test) && provider.starts_with("connector::")))
}

/// Presence only. Legacy import can separately require a one-time verification read.
pub fn has_api_key(provider: &str) -> StoreResult<bool> {
    if isolated(provider)? {
        #[cfg(test)]
        return Ok(TEST_SECRETS.lock().contains_key(provider));
        #[cfg(not(test))]
        return Ok(false);
    }
    prepare_vault()?;
    vault(has_os_keychain_item(provider))
}

pub fn get_api_key(provider: &str) -> StoreResult<Option<String>> {
    let key = if isolated(provider)? {
        #[cfg(test)]
        {
            TEST_SECRETS.lock().get(provider).cloned()
        }
        #[cfg(not(test))]
        {
            None
        }
    } else {
        prepare_vault()?;
        vault(get_os_keychain_secret(provider))?
    };
    if let Some(key) = key.as_deref() {
        crate::llm::redact::remember_stored_secret(key);
    }
    Ok(key)
}

pub fn set_api_key(provider: &str, api_key: &str) -> StoreResult<()> {
    if isolated(provider)? {
        #[cfg(test)]
        {
            TEST_SECRETS.lock().insert(provider.into(), api_key.into());
        }
        #[cfg(not(test))]
        return Err(VAULT_ERROR.into());
    } else {
        prepare_vault()?;
        vault(set_os_keychain_secret(provider, api_key))?;
    }
    crate::llm::redact::remember_stored_secret(api_key);
    Ok(())
}

pub fn delete_api_key(provider: &str) -> StoreResult<()> {
    if isolated(provider)? {
        #[cfg(test)]
        {
            TEST_SECRETS.lock().remove(provider);
            return Ok(());
        }
        #[cfg(not(test))]
        return Err(VAULT_ERROR.into());
    }
    prepare_vault()?;
    vault(delete_os_keychain_secret(provider))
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
    serde_json::from_slice(&Zeroizing::new(plaintext)).map_err(|_| "its contents are not valid")
}

// Connector credentials use the same vault in a separate namespace.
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

pub fn has_connector_secret(instance_id: &str, field: &str) -> StoreResult<bool> {
    has_api_key(&connector_slot(instance_id, field))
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
mod migration_tests {
    use super::*;
    use std::cell::RefCell;

    fn legacy(dir: &Path) {
        let key = [42u8; 32];
        let nonce = [1u8; 12];
        let json = br#"{"openai":"old","connector::abc::bearer_token":"token"}"#;
        let data = Aes256Gcm::new(&key.into())
            .encrypt(Nonce::from_slice(&nonce), json.as_slice())
            .unwrap();
        fs::write(dir.join(".encryption_key"), key).unwrap();
        fs::write(dir.join("api_keys.enc"), [nonce.as_slice(), &data].concat()).unwrap();
    }

    #[test]
    fn vault_failures_surface_recovery_guidance_without_returning_a_secret() {
        let error = vault::<Option<String>>(Err("private diagnostic".into())).unwrap_err();
        assert!(error
            .to_string()
            .starts_with("GlassWork couldn't access your system's credential vault. "));
        assert!(!error.to_string().contains("private diagnostic"));
        assert!(vault::<()>(Err("write denied".into())).is_err());
        assert_eq!(vault(Ok(None::<String>)).unwrap(), None);
    }

    #[test]
    fn migration_preserves_vault_values_and_verifies_connector_secrets() {
        let dir = tempfile::tempdir().unwrap();
        legacy(dir.path());
        let store = RefCell::new(Secrets::from([("openai".into(), "new".into())]));
        migrate_legacy(
            dir.path(),
            |id| Ok(store.borrow().get(id).cloned()),
            |id, secret| {
                store.borrow_mut().insert(id.into(), secret.into());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(store.borrow()["openai"], "new");
        assert_eq!(store.borrow()["connector::abc::bearer_token"], "token");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn denied_or_unverified_imports_keep_both_files_and_hide_backend_details() {
        let dir = tempfile::tempdir().unwrap();
        legacy(dir.path());
        for deny in [true, false] {
            let error = migrate_legacy(
                dir.path(),
                |_| Ok(None),
                |_, _| {
                    if deny {
                        Err("sensitive diagnostic".into())
                    } else {
                        Ok(())
                    }
                },
            )
            .unwrap_err();
            assert_eq!(error.to_string(), VAULT_ERROR);
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        }
    }

    #[test]
    fn missing_or_corrupt_files_never_create_a_new_store() {
        let dir = tempfile::tempdir().unwrap();
        let migrate = || migrate_legacy(dir.path(), |_| unreachable!(), |_, _| unreachable!());
        migrate().unwrap();
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        legacy(dir.path());
        fs::write(dir.path().join("api_keys.enc"), b"broken").unwrap();
        assert!(migrate().is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}

#[cfg(test)]
mod deletion_tests {
    use super::*;

    #[test]
    fn secret_service_locked_only_is_unavailable() {
        assert!(search_result(false, true).is_err());
        assert!(!search_result(false, false).unwrap());
        assert!(search_result(true, false).unwrap());
        assert!(search_result(true, true).unwrap());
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

        assert!(!secret_tool_item_not_found(
            b"secret-tool: service not found"
        ));
        assert!(!secret_tool_item_not_found(
            b"secret-tool: Prompt dismissed"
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
            format!(
                "add-generic-password -a 'glasswork:openai' -s '{SERVICE_NAME}' -w 'sk-1' -U\n"
            )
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

    #[cfg(unix)]
    #[test]
    fn presence_never_requests_a_password_and_distinguishes_denial() {
        let dir = tempfile::tempdir().unwrap();
        for (status, expected) in [(0, Some(true)), (44, Some(false)), (1, None)] {
            let fake = fake_security(dir.path(), status, "");
            assert_eq!(macos_has_item(&fake, "sample").ok(), expected);
            assert_eq!(
                fs::read_to_string(dir.path().join("argv")).unwrap(),
                format!("find-generic-password\n-a\nglasswork:sample\n-s\n{SERVICE_NAME}\n")
            );
        }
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
