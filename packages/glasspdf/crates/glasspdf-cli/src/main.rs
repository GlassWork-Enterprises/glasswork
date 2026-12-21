//! `glasspdf`: GlassPDF from a shell, and with `mcp` an MCP server on stdio
//! confined to one directory. A filesystem adapter only: it reads files,
//! parses arguments and publishes new files without replacing any. Every
//! document semantic (opening, reading, editing, verifying) is
//! glasspdf-core's, and every tool is glasspdf-agent's.
//!
//! A failure prints one JSON line on stderr, `{"error": {"code",
//! "message"}}` with the tool contract's codes, and exits 1. A password
//! is read from the environment variable `--password-env` names, never
//! from the command line, which `ps` shows to every user.

mod host;
#[cfg(test)]
mod tests;

use std::io::{self, BufRead, Read, Write};
use std::path::Path;
use std::sync::Arc;

use glasspdf_agent::{
    tool_catalog, McpSession, PdfToolError, PdfToolErrorCode, PdfToolHost, PdfToolLimits,
    PdfToolServer,
};
use glasspdf_core::{
    verify_transaction, PdfDocument, PdfLimits, PdfPassword, PdfRevision, PdfTransaction,
    PdfVerificationStatus, SystemHooks,
};
use serde::Serialize;
use serde_json::json;

use host::{has_extension, max_source_bytes, publish, read_capped, FsHost};

const USAGE: &str = "Usage: glasspdf inspect FILE [--password-env NAME] | render FILE PAGE \
WIDTH OUT.png [--password-env NAME] | content FILE PAGE [--password-env NAME] | apply SOURCE \
TRANSACTION.json OUTPUT.pdf | verify SOURCE TRANSACTION.json OUTPUT.pdf | tools | mcp --root \
DIRECTORY [--password-env NAME]. Pages count from 1. apply and verify exit 0 only when OUTPUT \
verifies, and 3 when a check could not run (apply has then written OUTPUT, unverified); verify \
exits 2 when OUTPUT fails. apply and verify refuse (exit 1, unsupported) a transaction with an \
edit other than an overlay whose checks address pages before an edit that moves pages: apply those as \
separate transactions. Overlay checks follow reorders, insertions and deletions.";

/// A JSON file a command reads (a transaction), and one MCP line with its
/// newline.
const MAX_JSON_BYTES: usize = 8 * 1024 * 1024;

/// `verify`'s exit status when OUTPUT fails verification, and `apply`'s and
/// `verify`'s when a check could not run. Any error exits 1.
const EXIT_VERIFY_FAILED: i32 = 2;
const EXIT_VERIFY_INCOMPLETE: i32 = 3;

fn main() {
    let status = match run(std::env::args().skip(1).collect()) {
        Ok(status) => status,
        Err(error) => {
            eprintln!("{}", json!({ "error": error }));
            1
        }
    };
    std::process::exit(status);
}

fn run(mut args: Vec<String>) -> Result<i32, PdfToolError> {
    let password = take_password_env(&mut args)?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if password.is_some()
        && !matches!(
            args.first(),
            Some(&("inspect" | "render" | "content" | "mcp"))
        )
    {
        return Err(invalid(USAGE));
    }
    match args.as_slice() {
        ["inspect", file] => inspect(Path::new(file), password),
        ["render", file, page, width, output] => render(
            Path::new(file),
            number(page, "PAGE")?,
            number(width, "WIDTH")?,
            Path::new(output),
            password,
        ),
        ["content", file, page] => {
            let document = open(Path::new(file), password)?;
            print_json(&document.page_content(number(page, "PAGE")?)?)
        }
        ["apply", source, transaction, output] => {
            apply(Path::new(source), Path::new(transaction), Path::new(output))
        }
        ["verify", source, transaction, output] => {
            verify(Path::new(source), Path::new(transaction), Path::new(output))
        }
        ["tools"] => print_json(&tool_catalog()),
        ["mcp", "--root", root] => {
            let host = FsHost::new(Path::new(root), password).map_err(invalid)?;
            let mut session = McpSession::new(PdfToolServer::new(host, PdfToolLimits::default()));
            serve(&mut session, io::stdin().lock(), io::stdout().lock()).map_err(io_error)?;
            Ok(0)
        }
        _ => Err(invalid(USAGE)),
    }
}

/// Remove `--password-env NAME` from `args` and return that variable's
/// value. The error names the variable, never a value.
fn take_password_env(args: &mut Vec<String>) -> Result<Option<String>, PdfToolError> {
    let Some(index) = args.iter().position(|arg| arg == "--password-env") else {
        return Ok(None);
    };
    if index + 1 >= args.len() {
        return Err(invalid(
            "--password-env needs the NAME of an environment variable",
        ));
    }
    let name = args.remove(index + 1);
    args.remove(index);
    let password = std::env::var(&name).map_err(|_| {
        invalid(format!(
            "The environment variable {name} that --password-env names is not set or is not UTF-8"
        ))
    })?;
    // Refuse here what PDFium cannot take, so no later open drops it.
    PdfPassword::new(password.clone())?;
    Ok(Some(password))
}

fn inspect(path: &Path, password: Option<String>) -> Result<i32, PdfToolError> {
    let document = open(path, password)?;
    print_json(&json!({
        "revision": document.revision()?,
        "page_count": document.page_count(),
        "capabilities": document.capabilities()?,
        "limits": PdfLimits::CURRENT,
        "permissions": document.permissions(),
        "pages": document.pages()?,
        "form_fields": document.form_fields()?,
    }))
}

fn render(
    path: &Path,
    page: usize,
    width: u32,
    output: &Path,
    password: Option<String>,
) -> Result<i32, PdfToolError> {
    new_output(output, "png")?;
    let png = open(path, password)?.render_page(page, width)?;
    publish(output, &png).map_err(|e| io_error(format!("{}: {e}", output.display())))?;
    // The core clamps the width to its limits and narrows a render over its
    // pixel budget, so report the size it drew (the PNG header's).
    let dimension = |at: usize| {
        png.get(at..at + 4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    };
    print_json(&json!({
        "output": output.display().to_string(),
        "page": page,
        "requested_width_px": width,
        "width_px": dimension(16),
        "height_px": dimension(20),
        "byte_size": png.len(),
    }))
}

/// Apply TRANSACTION to SOURCE, re-derive the result from SOURCE, and
/// publish it as the new file OUTPUT. The transaction must carry SOURCE's
/// exact `base_revision`, which `inspect` prints. Nothing is written when
/// the edit's own checks or the re-derivation fail, or when the core cannot
/// re-derive the transaction (`unsupported`, which the MCP `save_pdf`
/// publishes as `incomplete` instead: a direct apply writes only what it
/// could re-derive). An output whose checks could not all run is written,
/// reported `incomplete`, and exits [`EXIT_VERIFY_INCOMPLETE`], never 0.
fn apply(source_path: &Path, transaction: &Path, output: &Path) -> Result<i32, PdfToolError> {
    new_output(output, "pdf")?;
    let source = read_source(source_path)?;
    let transaction: PdfTransaction = read_json(transaction)?;
    if transaction.base_revision.is_none() {
        return Err(invalid(
            "apply requires transaction.base_revision: copy the revision `glasspdf inspect` prints",
        ));
    }
    // The core refuses any other base revision as stale.
    let (edited, receipt) = PdfDocument::open(source.clone())?.apply(&transaction)?;
    if receipt.verification.status == PdfVerificationStatus::Failed {
        return Err(PdfToolError::new(
            PdfToolErrorCode::VerificationFailed,
            format!(
                "The edit's own checks failed, so nothing was written: {}",
                serde_json::to_string(&receipt.verification).map_err(io_error)?
            ),
        ));
    }
    let bytes = edited.bytes()?.into_owned();
    let report = verify_transaction(&source, &transaction, &bytes)?;
    let (completion, status) = match report.status {
        PdfVerificationStatus::Passed => ("verified", 0),
        PdfVerificationStatus::Incomplete => ("incomplete", EXIT_VERIFY_INCOMPLETE),
        PdfVerificationStatus::Failed => {
            return Err(PdfToolError::new(
                PdfToolErrorCode::VerificationFailed,
                format!(
                    "The output does not re-derive from SOURCE, so nothing was written: {}",
                    report.differences.join("; ")
                ),
            ))
        }
    };
    if PdfRevision::of(&read_source(source_path)?) != PdfRevision::of(&source) {
        return Err(PdfToolError::new(
            PdfToolErrorCode::StaleRevision,
            "SOURCE changed while the edit ran, so nothing was written; inspect it again",
        ));
    }
    publish(output, &bytes).map_err(|e| io_error(format!("{}: {e}", output.display())))?;
    print_json(&json!({
        "output": output.display().to_string(),
        "revision": PdfRevision::of(&bytes),
        "completion": completion,
        "receipt": receipt,
        "verification": report,
    }))?;
    Ok(status)
}

fn verify(source: &Path, transaction: &Path, output: &Path) -> Result<i32, PdfToolError> {
    let report = verify_transaction(
        &read_source(source)?,
        &read_json(transaction)?,
        &read_source(output)?,
    )?;
    print_json(&report)?;
    Ok(match report.status {
        PdfVerificationStatus::Passed => 0,
        PdfVerificationStatus::Failed => EXIT_VERIFY_FAILED,
        PdfVerificationStatus::Incomplete => EXIT_VERIFY_INCOMPLETE,
    })
}

/// Serve newline-delimited JSON-RPC from `input` until it ends, one reply
/// line per request. A line over [`MAX_JSON_BYTES`] ends the session: a
/// caller cannot make it buffer an unbounded message.
fn serve<H: PdfToolHost>(
    session: &mut McpSession<H>,
    mut input: impl BufRead,
    mut output: impl Write,
) -> Result<(), String> {
    loop {
        let mut line = Vec::new();
        (&mut input)
            .take(MAX_JSON_BYTES as u64 + 1)
            .read_until(b'\n', &mut line)
            .map_err(|e| e.to_string())?;
        if line.is_empty() {
            return Ok(());
        }
        if line.len() > MAX_JSON_BYTES {
            return Err(format!(
                "An MCP message is over the {MAX_JSON_BYTES}-byte line limit"
            ));
        }
        if line.trim_ascii().is_empty() {
            continue;
        }
        let reply = match serde_json::from_slice(&line) {
            Ok(message) => session.handle(message),
            Err(_) => Some(json!({
                "jsonrpc": "2.0", "id": null,
                "error": {"code": -32700, "message": "Parse error"},
            })),
        };
        if let Some(reply) = reply {
            serde_json::to_writer(&mut output, &reply).map_err(|e| e.to_string())?;
            output
                .write_all(b"\n")
                .and_then(|()| output.flush())
                .map_err(|e| e.to_string())?;
        }
    }
}

fn open(path: &Path, password: Option<String>) -> Result<PdfDocument, PdfToolError> {
    let bytes = read_source(path)?;
    Ok(match password {
        Some(password) => PdfDocument::open_with_password(
            bytes,
            PdfPassword::new(password)?,
            Arc::new(SystemHooks),
        )?,
        None => PdfDocument::open(bytes)?,
    })
}

fn read_source(path: &Path) -> Result<Vec<u8>, PdfToolError> {
    read_capped(path, max_source_bytes(), "PDF").map_err(io_error)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, PdfToolError> {
    let bytes = read_capped(path, MAX_JSON_BYTES as u64, "JSON file").map_err(invalid)?;
    serde_json::from_slice(&bytes).map_err(|e| invalid(format!("{}: {e}", path.display())))
}

/// Refuse, before any work, an OUTPUT that lacks `extension` or already
/// exists (SOURCE among them). Publication refuses an existing file again.
fn new_output(output: &Path, extension: &str) -> Result<(), PdfToolError> {
    if !has_extension(output, &[extension]) {
        return Err(invalid(format!("The output must end in .{extension}")));
    }
    if std::fs::symlink_metadata(output).is_ok() {
        return Err(invalid(format!(
            "{} already exists; glasspdf never replaces a file",
            output.display()
        )));
    }
    Ok(())
}

fn number<T: std::str::FromStr>(value: &str, name: &str) -> Result<T, PdfToolError> {
    value
        .parse()
        .map_err(|_| invalid(format!("{name} must be a whole number, not {value:?}")))
}

fn print_json(value: &impl Serialize) -> Result<i32, PdfToolError> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer_pretty(&mut stdout, value).map_err(io_error)?;
    writeln!(stdout).map_err(io_error)?;
    Ok(0)
}

fn invalid(message: impl ToString) -> PdfToolError {
    PdfToolError::new(PdfToolErrorCode::InvalidRequest, message.to_string())
}

fn io_error(message: impl ToString) -> PdfToolError {
    PdfToolError::new(PdfToolErrorCode::Io, message.to_string())
}
