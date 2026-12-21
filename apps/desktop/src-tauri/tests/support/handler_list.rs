//! Shared source boundary for the two command-registration locks.
//! All callers consume the same comment-aware entries, never whole-file matches.
fn handler_body(source: &str) -> Result<(String, String), &'static str> {
    let bytes = source.as_bytes();
    let mut code = bytes.to_vec();
    let mut without_comments = bytes.to_vec();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        let comment = bytes[i..].starts_with(b"//") || bytes[i..].starts_with(b"/*");
        if bytes[i..].starts_with(b"//") {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes[i..].starts_with(b"/*") {
            i += 2;
            let mut depth = 1;
            while i < bytes.len() && depth > 0 {
                if bytes[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if bytes[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if depth != 0 {
                return Err("unclosed block comment");
            }
        } else if bytes[i] == b'"' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
        } else if bytes[i] == b'r' && {
            let mut end = i + 1;
            while end < bytes.len() && bytes[end] == b'#' {
                end += 1;
            }
            end < bytes.len() && bytes[end] == b'"'
        } {
            let mut quote = i + 1;
            while bytes[quote] == b'#' {
                quote += 1;
            }
            let hashes = quote - i - 1;
            i = quote + 1;
            loop {
                if i >= bytes.len() {
                    return Err("unclosed raw string");
                }
                if bytes[i] == b'"'
                    && bytes
                        .get(i + 1..i + 1 + hashes)
                        .is_some_and(|s| s.iter().all(|b| *b == b'#'))
                {
                    i += 1 + hashes;
                    break;
                }
                i += 1;
            }
        } else {
            i += 1;
            continue;
        }
        if comment {
            for byte in &mut without_comments[start..i] {
                if *byte != b'\n' {
                    *byte = b' ';
                }
            }
        }
        for byte in &mut code[start..i] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    let masked = std::str::from_utf8(&code).map_err(|_| "invalid source mask")?;
    let marker = "tauri::generate_handler![";
    let start = masked.find(marker).ok_or("generate_handler! must exist")? + marker.len();
    let mut depth = 1;
    for (offset, byte) in code[start..].iter().enumerate() {
        match byte {
            b'[' => depth += 1,
            b']' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            let body = String::from_utf8(without_comments[start..start + offset].to_vec())
                .map_err(|_| "invalid comment mask")?;
            return Ok((body, masked[start..start + offset].to_string()));
        }
    }
    Err("generate_handler! must close")
}

/// A live path in the handler list, with the cfg-placement information the
/// registration gate checks. Comments cannot create entries or satisfy callers.
#[derive(Debug, PartialEq)]
pub struct HandlerEntry {
    pub module: String,
    pub function: String,
    pub cfg: Option<String>,
    pub cfg_separated_by_comment: bool,
}

pub fn handler_entries(source: &str) -> Result<Vec<HandlerEntry>, &'static str> {
    let (body, code) = handler_body(source)?;
    let mut out = Vec::new();
    let mut pending_cfg: Option<(String, bool)> = None;
    for (line, code) in body.lines().zip(code.lines()) {
        let trimmed = code.trim();
        if trimmed.starts_with("#[cfg") {
            pending_cfg = Some((line.trim().to_string(), false));
            continue;
        }
        if trimmed.is_empty() {
            if let Some((_, separated)) = pending_cfg.as_mut() {
                *separated = true;
            }
            continue;
        }
        let Some(path) = trimmed.trim_end_matches(',').strip_prefix("commands::") else {
            continue;
        };
        let Some((module, function)) = path.rsplit_once("::") else {
            continue;
        };
        let (cfg, cfg_separated_by_comment) = pending_cfg
            .take()
            .map(|(cfg, separated)| (Some(cfg), separated))
            .unwrap_or((None, false));
        out.push(HandlerEntry {
            module: module.to_string(),
            function: function.to_string(),
            cfg,
            cfg_separated_by_comment,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_call_and_helper_syntax_preserve_the_same_body() {
        let body = "\n#[cfg(feature = \"contains ]\")]\n// ] ignored\ncommands::session::open,\n";
        for suffix in ["])", "]\n}\ncommands::outside::ignored,"] {
            let source = format!("tauri::generate_handler![{body}{suffix}");
            let entries = handler_entries(&source).unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].function, "open");
            assert_eq!(
                entries[0].cfg.as_deref(),
                Some(r#"#[cfg(feature = "contains ]")]"#)
            );
        }
    }
    #[test]
    fn comments_strings_and_nested_attributes_cannot_end_or_start_the_list() {
        let source = "/* tauri::generate_handler![ /* nested */ ] */\nlet text = r###\"tauri::generate_handler![]\"###;\ntauri::generate_handler![\n#[cfg(any(feature = r#\"]\"#, unix))]\ncommands::session::open, /* ] */\n]";
        let (body, _) = handler_body(source).unwrap();
        assert!(body.contains("commands::session::open"));
        assert!(!body.contains("let text"));
    }
    #[test]
    fn an_unclosed_list_fails_instead_of_reading_trailing_commands() {
        assert_eq!(
            handler_body("tauri::generate_handler![\n#[cfg(unix)]\ncommands::a::b,"),
            Err("generate_handler! must close")
        );
        assert_eq!(
            handler_body("// tauri::generate_handler![]"),
            Err("generate_handler! must exist")
        );
    }
}

#[cfg(test)]
mod registration_regressions {
    use super::*;
    #[test]
    fn block_commented_and_outside_paths_are_not_registered() {
        let source = r##"
commands::outside::before,
tauri::generate_handler![
/*
commands::commented::missing,
/* nested commands::nested::also_missing, */
*/
#[cfg(feature = r#"
commands::inside_string::not_a_handler,
"#)]
commands::live::present,
]
commands::outside::after,
"##;
        let entries = handler_entries(source).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].module, "live");
        assert_eq!(entries[0].function, "present");
        for missing in [
            "before",
            "missing",
            "also_missing",
            "after",
            "not_a_handler",
        ] {
            assert!(!entries.iter().any(|entry| entry.function == missing));
        }
    }
}
