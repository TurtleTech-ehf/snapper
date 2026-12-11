use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::check::{DiagnosticKind, LineDiagnostic};

/// SARIF artifact URI: repo-relative when `path` is under `cwd`, else `file:`.
pub fn sarif_artifact_uri(path: &str, cwd: Option<&Path>) -> String {
    if path == "<stdin>" || path == "stdin" {
        return "stdin".to_string();
    }
    let given = Path::new(path);
    if let Some(cwd) = cwd {
        if let Ok(rel) = given.strip_prefix(cwd) {
            return uri_path(rel);
        }
        if given.is_relative() {
            return uri_path(given);
        }
        if let (Ok(abs), Ok(cwd_abs)) = (given.canonicalize(), cwd.canonicalize())
            && let Ok(rel) = abs.strip_prefix(cwd_abs)
        {
            return uri_path(rel);
        }
    }
    if given.is_relative() {
        return uri_path(given);
    }
    let abs = given.canonicalize().unwrap_or_else(|_| PathBuf::from(path));
    absolute_file_uri(&abs.to_string_lossy())
}

fn file_uri(path: &Path) -> String {
    let abs = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    absolute_file_uri(&abs.to_string_lossy())
}

/// `file:` URI for an absolute path, per RFC 8089.
///
/// A Windows drive path becomes `file:///C:/dir`, with the drive colon kept
/// literal, and a UNC path `\\server\share` becomes `file://server/share`.
/// `canonicalize` on Windows returns the verbatim `\\?\` form, which is
/// stripped first.
fn absolute_file_uri(abs: &str) -> String {
    let plain = if let Some(rest) = abs.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        abs.strip_prefix(r"\\?\").unwrap_or(abs).to_string()
    };
    let slashed = plain.replace('\\', "/");
    let bytes = slashed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return format!(
            "file:///{}:{}",
            &slashed[..1],
            encode_uri_path(&slashed[2..])
        );
    }
    if let Some(unc) = slashed.strip_prefix("//") {
        return format!("file://{}", encode_uri_path(unc));
    }
    format!("file://{}", encode_uri_path(&slashed))
}

/// A path as a URI path. Spaces, `#`, `?`, `%`, and non-ASCII bytes would
/// otherwise read as URI syntax or make the URI invalid.
fn uri_path(path: &Path) -> String {
    encode_uri_path(&path.to_string_lossy().replace('\\', "/"))
}

fn encode_uri_path(path: &str) -> String {
    let mut out = String::new();
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            out.push(byte as char);
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0xf) as usize] as char);
        }
    }
    out
}

/// Summary of a file inspected by `--check`, including line diagnostics.
pub struct CheckResult {
    pub file: String,
    pub original_lines: usize,
    pub formatted_lines: usize,
    pub would_reformat: bool,
    pub diagnostics: Vec<LineDiagnostic>,
}

/// Output check results in JSON format.
pub fn output_json(results: &[CheckResult]) {
    let arr: Vec<Value> = results
        .iter()
        .map(|r| {
            json!({
                "file": r.file,
                "original_lines": r.original_lines,
                "formatted_lines": r.formatted_lines,
                "would_reformat": r.would_reformat,
                "diagnostics": r.diagnostics,
            })
        })
        .collect();
    println!("{}", serde_json::to_string_pretty(&arr).unwrap_or_default());
}

/// Output check results in SARIF v2.1.0 format for GitHub Code Scanning.
pub fn output_sarif(results: &[CheckResult]) {
    let cwd = std::env::current_dir().ok();
    let cwd_ref = cwd.as_deref();
    let mut sarif_results: Vec<Value> = Vec::new();
    for r in results {
        let uri = sarif_artifact_uri(&r.file, cwd_ref);
        if r.would_reformat {
            sarif_results.push(json!({
                "ruleId": "snapper/needs-reformat",
                "level": "warning",
                "message": {
                    "text": format!(
                        "File needs semantic line break formatting ({} -> {} lines)",
                        r.original_lines, r.formatted_lines
                    )
                },
                "locations": [{
                    "physicalLocation": {
                        "artifactLocation": {
                            "uri": uri.clone()
                        }
                    }
                }]
            }));
        }
        for d in &r.diagnostics {
            let (rule_id, level) = match d.kind {
                DiagnosticKind::Fused => ("snapper/fused", "warning"),
                DiagnosticKind::Wrap => ("snapper/wrap", "warning"),
                DiagnosticKind::Long => ("snapper/long", "note"),
            };
            sarif_results.push(json!({
                "ruleId": rule_id,
                "level": level,
                "message": {
                    "text": format!("{}: {}", d.kind.as_str(), d.excerpt)
                },
                "locations": [{
                    "physicalLocation": {
                        "artifactLocation": {
                            "uri": uri.clone()
                        },
                        "region": {
                            "startLine": d.line,
                            "snippet": {
                                "text": d.excerpt
                            }
                        }
                    }
                }]
            }));
        }
    }

    let working_directory = cwd.as_ref().map(|p| json!({ "uri": file_uri(p) }));

    let sarif = json!({
        "$schema": "https://raw.githubusercontent.com/oasis-tcs/sarif-spec/main/sarif-2.1/schema/sarif-schema-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": {
                "driver": {
                    "name": "snapper",
                    "informationUri": "https://snapper.turtletech.us",
                    "rules": [
                        {
                            "id": "snapper/needs-reformat",
                            "shortDescription": {
                                "text": "File needs semantic line break formatting"
                            }
                        },
                        {
                            "id": "snapper/fused",
                            "shortDescription": {
                                "text": "Prose line contains more than one sentence"
                            }
                        },
                        {
                            "id": "snapper/wrap",
                            "shortDescription": {
                                "text": "Prose line continues a clause from the previous line"
                            }
                        },
                        {
                            "id": "snapper/long",
                            "shortDescription": {
                                "text": "Prose line exceeds the width threshold at a clause boundary"
                            }
                        }
                    ]
                }
            },
            "invocations": [{
                "executionSuccessful": true,
                "workingDirectory": working_directory
            }],
            "results": sarif_results
        }]
    });

    println!(
        "{}",
        serde_json::to_string_pretty(&sarif).unwrap_or_default()
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn relative_path_stays_relative() {
        assert_eq!(
            sarif_artifact_uri("fused.txt", Some(Path::new("/tmp/work"))),
            "fused.txt"
        );
    }

    #[test]
    fn stdin_uri_is_literal() {
        assert_eq!(sarif_artifact_uri("<stdin>", None), "stdin");
    }

    #[test]
    fn windows_drive_and_unc_paths_are_rfc_8089_file_uris() {
        assert_eq!(
            absolute_file_uri(r"C:\Users\a b\notes.md"),
            "file:///C:/Users/a%20b/notes.md"
        );
        assert_eq!(
            absolute_file_uri(r"\\?\D:\work\x.md"),
            "file:///D:/work/x.md"
        );
        assert_eq!(
            absolute_file_uri(r"\\?\UNC\server\share\x.md"),
            "file://server/share/x.md"
        );
        assert_eq!(
            absolute_file_uri(r"\\server\share\x.md"),
            "file://server/share/x.md"
        );
        assert_eq!(absolute_file_uri("/tmp/a b.md"), "file:///tmp/a%20b.md");
    }

    #[test]
    fn space_in_a_relative_path_is_percent_encoded() {
        assert_eq!(
            sarif_artifact_uri("my file.md", Some(Path::new("/tmp/work"))),
            "my%20file.md"
        );
    }
}
