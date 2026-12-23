use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use tower::Service;
use tower_lsp::jsonrpc::Result;
use tower_lsp::lsp_types::*;
use tower_lsp::{Client, LanguageServer, LspService, Server};

use crate::check::{DiagnosticKind, collect_diagnostics, resolve_long_threshold};
use crate::config::ProjectConfig;
use crate::format::Format;
use crate::{FormatConfig, build_splitter, format_line_ranges, format_text, split_keep_endings};

pub struct SnapperLsp {
    client: Client,
    documents: Mutex<HashMap<Url, (String, Format)>>,
    project_config: Mutex<ProjectConfig>,
    root_path: Mutex<Option<PathBuf>>,
}

/// A panic elsewhere does not spoil what a lock holds here: every value is
/// replaced as a whole.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Run `work` on the text of one request. A panic in it is `None`.
///
/// The requests of all documents share one task. A panic that gets through
/// ends the server, and with it formatting for every open file.
fn guarded<T>(work: impl FnOnce() -> T) -> Option<T> {
    std::panic::catch_unwind(AssertUnwindSafe(work)).ok()
}

fn format_guarded(text: &str, config: &FormatConfig) -> Option<String> {
    guarded(|| format_text(text, config).ok()).flatten()
}

impl SnapperLsp {
    fn new(client: Client) -> Self {
        Self {
            client,
            documents: Mutex::new(HashMap::new()),
            project_config: Mutex::new(ProjectConfig::default()),
            root_path: Mutex::new(None),
        }
    }

    /// Returns the load error, if any. Defaults apply in that case.
    fn reload_config(&self) -> Option<String> {
        let root = lock(&self.root_path);
        let (config, error) = match root.as_deref().map(ProjectConfig::find_and_load) {
            Some(Ok(config)) => (config, None),
            Some(Err(err)) => (ProjectConfig::default(), Some(format!("{err:#}"))),
            None => (ProjectConfig::default(), None),
        };
        *lock(&self.project_config) = config;
        error
    }

    async fn report_config_error(&self, error: Option<String>) {
        if let Some(error) = error {
            self.client
                .show_message(
                    MessageType::WARNING,
                    format!("snapper uses its default settings: {error}"),
                )
                .await;
        }
    }

    fn make_config(&self, format: Format, uri: &Url) -> FormatConfig {
        let project = lock(&self.project_config);
        let path = uri.to_file_path().ok();
        let path_ref = path.as_deref();
        let format_str = format.config_key();
        FormatConfig {
            format,
            max_width: project
                .max_width_for_path(format_str, path_ref)
                .unwrap_or(0),
            neural_lang: project.lang.clone().unwrap_or_else(|| "en".to_string()),
            extra_abbreviations: project.abbreviations_for_path(format_str, path_ref),
            code: project.code.clone(),
            latex_verbatim_envs: project.latex_verbatim_envs(),
            latex_structure_envs: project.latex_structure_envs(),
            latex_verbatim_commands: project.latex_verbatim_commands(),
            clause_breaks: project.clause_breaks_for_path(path_ref),
            lowercase_starts: project.lowercase_starts_for_path(format_str, path_ref),
            // VS Code / Helix LSP stay native even if the CLI default flips.
            use_pandoc: false,
            ..Default::default()
        }
    }

    fn format_document(&self, uri: &Url) -> Option<Vec<TextEdit>> {
        if self.path_is_ignored(uri) {
            return None;
        }
        let (text, format) = self.document(uri)?;
        let config = self.make_config(format, uri);
        let formatted = format_guarded(&text, &config)?;
        whole_document_edit(&text, formatted)
    }

    /// A copy of the open document. No lock is held while it is formatted, so
    /// a long file does not hold up the other requests.
    fn document(&self, uri: &Url) -> Option<(String, Format)> {
        lock(&self.documents).get(uri).cloned()
    }

    fn compute_diagnostics(&self, uri: &Url) -> Vec<Diagnostic> {
        if self.path_is_ignored(uri) {
            return vec![];
        }
        let Some((text, format)) = self.document(uri) else {
            return vec![];
        };
        let config = self.make_config(format, uri);
        let Ok(splitter) = build_splitter(&config) else {
            return vec![];
        };
        let threshold = {
            let project = lock(&self.project_config);
            let path = uri.to_file_path().ok();
            resolve_long_threshold(
                config.max_width,
                project.long_threshold_for_path(path.as_deref()),
            )
        };

        let source_lines: Vec<&str> = text.lines().collect();
        let found = guarded(|| {
            collect_diagnostics(&text, format, splitter.as_ref(), threshold, Some(&config))
        });
        found
            .unwrap_or_default()
            .into_iter()
            .map(|d| {
                let line = d.line.saturating_sub(1) as u32;
                // Cover the whole source line in UTF-16 code units. The
                // excerpt is trimmed and counted in scalar values, which
                // stops short of the line and mis-counts an emoji.
                let end_col = source_lines
                    .get(line as usize)
                    .map(|source_line| line_end_column(source_line))
                    .unwrap_or(0);
                let severity = match d.kind {
                    DiagnosticKind::Long => DiagnosticSeverity::INFORMATION,
                    DiagnosticKind::Fused | DiagnosticKind::Wrap => DiagnosticSeverity::WARNING,
                };
                Diagnostic {
                    range: Range {
                        start: Position::new(line, 0),
                        end: Position::new(line, end_col),
                    },
                    severity: Some(severity),
                    source: Some("snapper".to_string()),
                    code: Some(NumberOrString::String(d.kind.as_str().to_string())),
                    message: format!("{}: {}", d.kind.as_str(), d.excerpt),
                    ..Default::default()
                }
            })
            .collect()
    }

    fn path_is_ignored(&self, uri: &Url) -> bool {
        let Ok(path) = uri.to_file_path() else {
            return false;
        };
        let project = lock(&self.project_config);
        project.file_skipped(&path)
    }
}

#[tower_lsp::async_trait]
impl LanguageServer for SnapperLsp {
    async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
        let root = params
            .workspace_folders
            .as_ref()
            .and_then(|folders| folders.first())
            .and_then(|f| f.uri.to_file_path().ok())
            .or_else(|| {
                #[allow(deprecated)]
                params.root_uri.as_ref().and_then(|u| u.to_file_path().ok())
            });

        if let Some(ref root) = root {
            *lock(&self.root_path) = Some(root.clone());
        }
        let config_error = self.reload_config();
        self.report_config_error(config_error).await;

        Ok(InitializeResult {
            capabilities: ServerCapabilities {
                text_document_sync: Some(TextDocumentSyncCapability::Kind(
                    TextDocumentSyncKind::FULL,
                )),
                document_formatting_provider: Some(OneOf::Left(true)),
                document_range_formatting_provider: Some(OneOf::Left(true)),
                code_action_provider: Some(CodeActionProviderCapability::Simple(true)),
                code_lens_provider: Some(CodeLensOptions {
                    resolve_provider: Some(false),
                }),
                document_on_type_formatting_provider: Some(DocumentOnTypeFormattingOptions {
                    first_trigger_character: ".".to_string(),
                    more_trigger_character: Some(vec![
                        " ".to_string(),
                        "?".to_string(),
                        "!".to_string(),
                        "\n".to_string(),
                    ]),
                }),
                hover_provider: Some(HoverProviderCapability::Simple(true)),
                execute_command_provider: Some(ExecuteCommandOptions {
                    commands: vec!["snapper.reloadConfig".to_string()],
                    ..Default::default()
                }),
                ..Default::default()
            },
            ..Default::default()
        })
    }

    async fn initialized(&self, _: InitializedParams) {
        let msg = {
            let config = lock(&self.project_config);
            format!(
                "snapper LSP initialized ({} extra abbreviations, max_width={})",
                config.extra_abbreviations.len(),
                config.max_width.unwrap_or(0),
            )
        };
        self.client.log_message(MessageType::INFO, msg).await;
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let uri = params.text_document.uri.clone();
        let text = params.text_document.text.clone();
        let Some(format) = detect_format_from_uri(&uri, &params.text_document.language_id) else {
            lock(&self.documents).remove(&uri);
            self.client.publish_diagnostics(uri, vec![], None).await;
            return;
        };

        lock(&self.documents).insert(uri.clone(), (text, format));

        let diagnostics = self.compute_diagnostics(&uri);
        self.client
            .publish_diagnostics(uri, diagnostics, None)
            .await;
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let uri = params.text_document.uri.clone();
        if let Some(change) = params.content_changes.into_iter().last() {
            let format = {
                let docs = lock(&self.documents);
                let Some((_, format)) = docs.get(&uri) else {
                    return;
                };
                *format
            };
            lock(&self.documents).insert(uri.clone(), (change.text, format));

            let diagnostics = self.compute_diagnostics(&uri);
            self.client
                .publish_diagnostics(uri, diagnostics, None)
                .await;
        }
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        lock(&self.documents).remove(&params.text_document.uri);
    }

    async fn did_change_watched_files(&self, _params: DidChangeWatchedFilesParams) {
        let config_error = self.reload_config();
        self.report_config_error(config_error).await;
        self.client
            .log_message(MessageType::INFO, "Reloaded .snapperrc.toml")
            .await;

        let uris: Vec<Url> = {
            let docs = lock(&self.documents);
            docs.keys().cloned().collect()
        };
        for uri in uris {
            let diagnostics = self.compute_diagnostics(&uri);
            self.client
                .publish_diagnostics(uri, diagnostics, None)
                .await;
        }
    }

    async fn formatting(&self, params: DocumentFormattingParams) -> Result<Option<Vec<TextEdit>>> {
        Ok(self.format_document(&params.text_document.uri))
    }

    async fn range_formatting(
        &self,
        params: DocumentRangeFormattingParams,
    ) -> Result<Option<Vec<TextEdit>>> {
        let uri = &params.text_document.uri;
        if self.path_is_ignored(uri) {
            return Ok(None);
        }
        let range = params.range;

        let Some((text, format)) = self.document(uri) else {
            return Ok(None);
        };

        let config = self.make_config(format, uri);
        // A range that already covers the whole buffer, final break
        // included, is the same edit as format document. Slicing through
        // `lines` drops that break and the replacement can put it back.
        if range_covers_document(&text, range) {
            return Ok(format_guarded(&text, &config)
                .and_then(|formatted| whole_document_edit(&text, formatted)));
        }

        // The end position is exclusive. A range that stops at column 0
        // selects nothing on that line, so a whole-line selection must
        // not touch the line after it. A range that covers the document
        // is handled above, before this adjustment.
        let start_line = range.start.line;
        let mut end_line = range.end.line;
        if range.end.character == 0 && end_line > start_line {
            end_line -= 1;
        }

        let lines = lines_between(start_line, end_line);
        let edit = line_edits(&text, vec![lines], &config).pop();
        Ok(edit.map(|(_, edit)| vec![edit]))
    }

    async fn code_action(&self, params: CodeActionParams) -> Result<Option<CodeActionResponse>> {
        let uri = &params.text_document.uri;
        if self.path_is_ignored(uri) {
            return Ok(None);
        }
        let mut actions = Vec::new();

        // Global Source Action: Format Document
        let wants_source_action = params.context.only.as_ref().is_none_or(|only| {
            only.contains(&CodeActionKind::SOURCE_FIX_ALL) || only.contains(&CodeActionKind::SOURCE)
        });

        if wants_source_action && let Some(edits) = self.format_document(uri) {
            let mut changes = HashMap::new();
            changes.insert(uri.clone(), edits);
            actions.push(CodeActionOrCommand::CodeAction(CodeAction {
                title: "Format document with snapper".to_string(),
                kind: Some(CodeActionKind::SOURCE_FIX_ALL),
                edit: Some(WorkspaceEdit {
                    changes: Some(changes),
                    ..Default::default()
                }),
                ..Default::default()
            }));
        }

        let snapper_diags: Vec<&Diagnostic> = params
            .context
            .diagnostics
            .iter()
            .filter(|d| d.source.as_deref() == Some("snapper"))
            .collect();

        let Some((text, format)) = self.document(uri) else {
            return Ok(if actions.is_empty() {
                None
            } else {
                Some(actions)
            });
        };

        let config = self.make_config(format, uri);

        let named = snapper_diags
            .iter()
            .map(|diag| lines_between(diag.range.start.line, diag.range.end.line))
            .collect();
        let edits = line_edits(&text, named, &config);

        for diag in &snapper_diags {
            let line = diag.range.start.line as usize;
            let at = edits.partition_point(|(lines, _)| lines.end <= line);
            let Some((_, edit)) = edits.get(at).filter(|(lines, _)| lines.start <= line) else {
                continue;
            };

            let mut changes = HashMap::new();
            changes.insert(uri.clone(), vec![edit.clone()]);

            actions.push(CodeActionOrCommand::CodeAction(CodeAction {
                title: "Apply semantic line break".to_string(),
                kind: Some(CodeActionKind::QUICKFIX),
                diagnostics: Some(vec![(*diag).clone()]),
                edit: Some(WorkspaceEdit {
                    changes: Some(changes),
                    ..Default::default()
                }),
                is_preferred: Some(true),
                ..Default::default()
            }));
        }

        if actions.is_empty() {
            Ok(None)
        } else {
            Ok(Some(actions))
        }
    }

    async fn code_lens(&self, params: CodeLensParams) -> Result<Option<Vec<CodeLens>>> {
        let uri = &params.text_document.uri;
        let format = lock(&self.documents).get(uri).map(|(_, format)| *format);
        let Some(format) = format else {
            return Ok(None);
        };

        let config = self.make_config(format, uri);
        let width_display = if config.max_width == 0 {
            "unlimited".to_string()
        } else {
            config.max_width.to_string()
        };

        let title = format!("snapper: {:?} | width: {}", config.format, width_display);

        Ok(Some(vec![CodeLens {
            range: Range {
                start: Position::new(0, 0),
                end: Position::new(0, 0),
            },
            command: Some(Command {
                title,
                command: "snapper.showOutputChannel".to_string(),
                arguments: None,
            }),
            data: None,
        }]))
    }

    async fn on_type_formatting(
        &self,
        params: DocumentOnTypeFormattingParams,
    ) -> Result<Option<Vec<TextEdit>>> {
        let position = params.text_document_position.position;
        let uri = params.text_document_position.text_document.uri.clone();
        let Some(mut edits) = self
            .range_formatting(DocumentRangeFormattingParams {
                text_document: params.text_document_position.text_document,
                range: Range {
                    start: Position::new(position.line, 0),
                    end: Position::new(position.line, position.character),
                },
                options: params.options,
                work_done_progress_params: Default::default(),
            })
            .await?
        else {
            return Ok(None);
        };

        // Formatting trims trailing blanks, which would eat the space the
        // user just typed.
        let (line, trailing) = {
            let docs = lock(&self.documents);
            let line = docs
                .get(&uri)
                .and_then(|(text, _)| text.lines().nth(position.line as usize))
                .unwrap_or("")
                .to_string();
            let trailing = line[line.trim_end().len()..].to_string();
            (line, trailing)
        };
        for edit in &mut edits {
            edit.new_text.push_str(&trailing);
        }
        if edits.iter().all(|edit| edit.new_text == line) {
            return Ok(None);
        }
        Ok(Some(edits))
    }

    async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        let uri = &params.text_document_position_params.text_document.uri;
        if self.path_is_ignored(uri) {
            return Ok(None);
        }
        let pos = params.text_document_position_params.position;

        let Some((text, format)) = self.document(uri) else {
            return Ok(None);
        };

        let config = self.make_config(format, uri);
        let line = lines_between(pos.line, pos.line);
        let edit = line_edits(&text, vec![line], &config).pop();

        // Show hover preview only if the line actually needs formatting
        Ok(edit
            .map(|(_, edit)| edit.new_text)
            .filter(|formatted| formatted.lines().count() > 1)
            .map(|formatted| Hover {
                contents: HoverContents::Markup(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: format!("**snapper preview:**\n```text\n{}\n```", formatted.trim()),
                }),
                range: None,
            }))
    }

    async fn execute_command(
        &self,
        params: ExecuteCommandParams,
    ) -> Result<Option<serde_json::Value>> {
        if params.command == "snapper.reloadConfig" {
            let config_error = self.reload_config();
            self.report_config_error(config_error).await;
            self.client
                .log_message(MessageType::INFO, "Manually reloaded .snapperrc.toml")
                .await;
        }
        Ok(None)
    }
}

/// LSP position just past the last byte of `text`.
///
/// A trailing `\n`, `\r\n`, or `\r` ends a line, so the position sits at
/// column 0 of the next line. Columns are UTF-16 code units, which is the
/// encoding used when the client does not negotiate another one. The
/// whole-document edit uses this position, so the final break stays inside
/// the range and a later reformat does not grow a blank line.
fn document_end(text: &str) -> Position {
    let mut line = 0u32;
    let mut character = 0u32;
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        if rest.starts_with("\r\n") {
            rest = &rest[2..];
            line += 1;
            character = 0;
        } else if matches!(ch, '\n' | '\r') {
            rest = &rest[1..];
            line += 1;
            character = 0;
        } else {
            character += ch.len_utf16() as u32;
            rest = &rest[ch.len_utf8()..];
        }
    }
    Position::new(line, character)
}

/// Column just past the last character of a line, in UTF-16 code units.
///
/// No position encoding is negotiated, so a column is a UTF-16 code
/// unit. A byte count overshoots a line that holds multi-byte text. A
/// client clamps the overshoot back to the line end and still applies
/// the right text, so the only place it shows is the range the server
/// reports.
fn line_end_column(line: &str) -> u32 {
    line.encode_utf16().count() as u32
}

fn range_covers_document(text: &str, range: Range) -> bool {
    let end = document_end(text);
    range.start.line == 0
        && range.start.character == 0
        && (range.end.line > end.line
            || (range.end.line == end.line && range.end.character >= end.character))
}

/// Lines of a document, counted from 0.
type Lines = std::ops::Range<usize>;

/// Lines `start` to `end`, both included, as a client names them.
fn lines_between(start: u32, end: u32) -> Lines {
    start as usize..(end as usize).saturating_add(1)
}

/// The edits that format `ranges`, each with the lines it replaces. Ranges
/// that overlap get one edit, and lines that stay as they are get none.
///
/// The document is read once, however many ranges there are.
fn line_edits(text: &str, mut ranges: Vec<Lines>, config: &FormatConfig) -> Vec<(Lines, TextEdit)> {
    let before = split_keep_endings(text);
    for lines in &mut ranges {
        lines.end = lines.end.min(before.len());
    }
    ranges.retain(|lines| !lines.is_empty());
    ranges.sort_by_key(|lines| lines.start);
    ranges.dedup_by(|next, lines| {
        let overlap = next.start < lines.end;
        if overlap {
            lines.end = lines.end.max(next.end);
        }
        overlap
    });

    let mut moved = ranges.clone();
    let formatted = guarded(|| format_line_ranges(text, config, &mut moved).ok()).flatten();
    let Some(formatted) = formatted else {
        return Vec::new();
    };
    let after = split_keep_endings(&formatted);
    ranges
        .into_iter()
        .zip(moved)
        .filter_map(|(lines, now)| {
            let new_text = without_last_ending(&after[now]);
            if new_text == without_last_ending(&before[lines.clone()]) {
                return None;
            }
            let last = lines.end - 1;
            let range = Range {
                start: Position::new(lines.start as u32, 0),
                end: Position::new(last as u32, line_end_column(before[last].0)),
            };
            Some((lines, TextEdit { range, new_text }))
        })
        .collect()
}

/// The text of `lines` up to the ending of the last one.
fn without_last_ending(lines: &[(&str, &str)]) -> String {
    let mut text: String = lines.iter().flat_map(|line| [line.0, line.1]).collect();
    let ending = lines.last().map_or(0, |line| line.1.len());
    text.truncate(text.len() - ending);
    text
}

fn whole_document_edit(text: &str, formatted: String) -> Option<Vec<TextEdit>> {
    if formatted == text {
        None
    } else {
        Some(vec![TextEdit {
            range: Range {
                start: Position::new(0, 0),
                end: document_end(text),
            },
            new_text: formatted,
        }])
    }
}

/// The same decision the CLI makes in `recognized_from_path`.
///
/// `.asc` is OpenPGP armor. That refusal wins over the language id, including
/// `plaintext`, so an editor that labels the buffer plaintext cannot reflow it.
/// A known language id still wins for every other path. A path whose extension
/// is not a prose format is `None` so the buffer is left alone.
fn detect_format_from_uri(uri: &Url, language_id: &str) -> Option<Format> {
    if let Ok(path) = uri.to_file_path()
        && path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("asc"))
    {
        return None;
    }
    match language_id {
        "org" => return Some(Format::Org),
        "latex" | "tex" => return Some(Format::Latex),
        "markdown" => return Some(Format::Markdown),
        "plaintext" => return Some(Format::Plaintext),
        "restructuredtext" => return Some(Format::Rst),
        "typst" => return Some(Format::Typst),
        "asciidoc" | "asciidoctor" => return Some(Format::AsciiDoc),
        _ => {}
    }
    if let Ok(path) = uri.to_file_path()
        && path.extension().is_some()
    {
        return Format::recognized_from_path(&path);
    }
    Some(Format::Plaintext)
}

/// Signals when the `exit` notification arrives.
///
/// tower-lsp marks itself exited there, yet keeps reading stdin until
/// another message or EOF. Stopping on the notification lets the process
/// end while the editor still holds the pipe.
struct ExitSignal<S> {
    inner: S,
    exited: Option<tokio::sync::oneshot::Sender<()>>,
}

impl<S> Service<tower_lsp::jsonrpc::Request> for ExitSignal<S>
where
    S: Service<tower_lsp::jsonrpc::Request>,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = S::Future;

    fn poll_ready(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::result::Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: tower_lsp::jsonrpc::Request) -> Self::Future {
        let is_exit = request.method() == "exit";
        let response = self.inner.call(request);
        if is_exit && let Some(exited) = self.exited.take() {
            let _ = exited.send(());
        }
        response
    }
}

/// Run the LSP server on stdin/stdout.
pub async fn run_lsp() {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();

    let (service, socket) = LspService::new(SnapperLsp::new);
    let (exited, on_exit) = tokio::sync::oneshot::channel();
    let service = ExitSignal {
        inner: service,
        exited: Some(exited),
    };
    tokio::select! {
        () = Server::new(stdin, stdout, socket).serve(service) => {}
        _ = on_exit => {}
    }
}

/// Range, column and quickfix checks for language-server edits.
/// The newline tests that already covered a final break stay in `tests`.
#[cfg(test)]
mod edit_cover {
    use super::*;

    use crate::format::Format;
    use crate::{FormatConfig, format_text};

    fn markdown_config() -> FormatConfig {
        FormatConfig {
            format: Format::Markdown,
            use_pandoc: false,
            ..Default::default()
        }
    }

    fn final_newlines(s: &str) -> usize {
        s.bytes().rev().take_while(|&b| b == b'\n').count()
    }

    /// End position a client sends for the whole buffer.
    ///
    /// A trailing `\n`, `\r\n`, or a lone `\r` ends a line, so the position
    /// sits at column 0 of the next line. Columns are UTF-16 code units.
    /// This walks the text on its own and does not call `document_end`.
    fn client_document_end(text: &str) -> Position {
        let mut line = 0u32;
        let mut character = 0u32;
        let mut rest = text;
        while !rest.is_empty() {
            if rest.starts_with("\r\n") {
                rest = &rest[2..];
                line += 1;
                character = 0;
            } else if rest.starts_with(['\n', '\r']) {
                rest = &rest[1..];
                line += 1;
                character = 0;
            } else {
                let ch = rest.chars().next().expect("non-empty text has a char");
                character += ch.len_utf16() as u32;
                rest = &rest[ch.len_utf8()..];
            }
        }
        Position::new(line, character)
    }

    /// Byte offset of an LSP position. Columns are UTF-16 code units.
    /// A column past the end of the line clamps to the line length.
    /// A line ends on `\n`, `\r\n`, or a lone `\r`.
    fn offset_at(text: &str, line: u32, character: u32) -> usize {
        let bytes = text.as_bytes();
        let mut line_start = 0usize;
        let mut seen = 0u32;
        let mut i = 0usize;
        while i < bytes.len() && seen < line {
            if bytes[i] == b'\n' {
                i += 1;
                seen += 1;
                line_start = i;
            } else if bytes[i] == b'\r' {
                i += 1;
                if i < bytes.len() && bytes[i] == b'\n' {
                    i += 1;
                }
                seen += 1;
                line_start = i;
            } else {
                i += 1;
            }
        }
        if seen < line {
            return text.len();
        }
        let mut content_end = line_start;
        while content_end < bytes.len()
            && bytes[content_end] != b'\n'
            && bytes[content_end] != b'\r'
        {
            content_end += 1;
        }
        let content = &text[line_start..content_end];
        let mut units = 0u32;
        for (idx, ch) in content.char_indices() {
            if units >= character {
                return line_start + idx;
            }
            let width = ch.len_utf16() as u32;
            if units + width > character {
                return line_start + idx;
            }
            units += width;
        }
        content_end
    }

    fn apply_edits(text: &str, edits: &[TextEdit]) -> String {
        let mut spans: Vec<(usize, usize, &str)> = edits
            .iter()
            .map(|edit| {
                let start = offset_at(text, edit.range.start.line, edit.range.start.character);
                let end = offset_at(text, edit.range.end.line, edit.range.end.character);
                (start, end, edit.new_text.as_str())
            })
            .collect();
        spans.sort_by_key(|span| std::cmp::Reverse(span.0));
        let mut out = text.to_string();
        for (start, end, new_text) in spans {
            assert!(start <= end, "edit range {start}..{end} is inverted");
            out.replace_range(start..end, new_text);
        }
        out
    }

    fn apply_optional(text: &str, edits: &Option<Vec<TextEdit>>) -> String {
        match edits {
            None => text.to_string(),
            Some(edits) => apply_edits(text, edits),
        }
    }

    struct Session {
        service: LspService<SnapperLsp>,
        socket: tower_lsp::ClientSocket,
        uri: Url,
    }

    impl Session {
        async fn open(text: &str) -> Self {
            let (service, socket) = LspService::new(SnapperLsp::new);
            let uri = Url::parse("file:///doc.md").expect("uri");
            service
                .inner()
                .did_open(DidOpenTextDocumentParams {
                    text_document: TextDocumentItem {
                        uri: uri.clone(),
                        language_id: "markdown".into(),
                        version: 1,
                        text: text.to_string(),
                    },
                })
                .await;
            Self {
                service,
                socket,
                uri,
            }
        }

        fn server(&self) -> &SnapperLsp {
            self.service.inner()
        }

        fn options() -> FormattingOptions {
            FormattingOptions::default()
        }

        async fn formatting(&self) -> Option<Vec<TextEdit>> {
            self.server()
                .formatting(DocumentFormattingParams {
                    text_document: TextDocumentIdentifier {
                        uri: self.uri.clone(),
                    },
                    options: Self::options(),
                    work_done_progress_params: WorkDoneProgressParams::default(),
                })
                .await
                .expect("formatting")
        }

        async fn range_formatting(&self, text: &str) -> Option<Vec<TextEdit>> {
            self.range_formatting_over(Range {
                start: Position::new(0, 0),
                end: client_document_end(text),
            })
            .await
        }

        async fn range_formatting_over(&self, range: Range) -> Option<Vec<TextEdit>> {
            self.server()
                .range_formatting(DocumentRangeFormattingParams {
                    text_document: TextDocumentIdentifier {
                        uri: self.uri.clone(),
                    },
                    range,
                    options: Self::options(),
                    work_done_progress_params: WorkDoneProgressParams::default(),
                })
                .await
                .expect("range formatting")
        }

        /// The preview for `line`, without the lines around it.
        async fn preview(&self, line: u32) -> Option<String> {
            let hover = self
                .server()
                .hover(HoverParams {
                    text_document_position_params: TextDocumentPositionParams {
                        text_document: TextDocumentIdentifier {
                            uri: self.uri.clone(),
                        },
                        position: Position::new(line, 0),
                    },
                    work_done_progress_params: WorkDoneProgressParams::default(),
                })
                .await
                .expect("hover")?;
            let HoverContents::Markup(markup) = hover.contents else {
                panic!("the preview is Markdown");
            };
            let (_, text) = markup.value.split_once("```text\n")?;
            Some(text.strip_suffix("\n```")?.to_string())
        }

        async fn source_action(&self, text: &str) -> Option<Vec<TextEdit>> {
            let actions = self
                .server()
                .code_action(CodeActionParams {
                    text_document: TextDocumentIdentifier {
                        uri: self.uri.clone(),
                    },
                    range: Range {
                        start: Position::new(0, 0),
                        end: client_document_end(text),
                    },
                    context: CodeActionContext {
                        diagnostics: Vec::new(),
                        only: Some(vec![CodeActionKind::SOURCE]),
                        trigger_kind: None,
                    },
                    work_done_progress_params: WorkDoneProgressParams::default(),
                    partial_result_params: PartialResultParams::default(),
                })
                .await
                .expect("code action");
            let actions = actions?;
            for action in actions {
                let CodeActionOrCommand::CodeAction(action) = action else {
                    continue;
                };
                let Some(edit) = action.edit else { continue };
                let Some(changes) = edit.changes else {
                    continue;
                };
                if let Some(edits) = changes.get(&self.uri) {
                    return Some(edits.clone());
                }
            }
            None
        }

        /// Every edit the quickfix actions carry, in the order returned.
        async fn quickfix_edits(&self, text: &str) -> Vec<TextEdit> {
            let diagnostics = self.server().compute_diagnostics(&self.uri);
            self.quickfix_edits_for(text, diagnostics).await
        }

        /// The same, for diagnostics the caller supplies. A client may send
        /// back a diagnostic it received before an edit shortened the file.
        async fn quickfix_edits_for(
            &self,
            text: &str,
            diagnostics: Vec<Diagnostic>,
        ) -> Vec<TextEdit> {
            let actions = self
                .server()
                .code_action(CodeActionParams {
                    text_document: TextDocumentIdentifier {
                        uri: self.uri.clone(),
                    },
                    range: Range {
                        start: Position::new(0, 0),
                        end: client_document_end(text),
                    },
                    context: CodeActionContext {
                        diagnostics,
                        only: Some(vec![CodeActionKind::QUICKFIX]),
                        trigger_kind: None,
                    },
                    work_done_progress_params: WorkDoneProgressParams::default(),
                    partial_result_params: PartialResultParams::default(),
                })
                .await
                .expect("quickfix");
            let mut all = Vec::new();
            for action in actions.into_iter().flatten() {
                let CodeActionOrCommand::CodeAction(action) = action else {
                    continue;
                };
                let Some(edit) = action.edit else { continue };
                let Some(changes) = edit.changes else {
                    continue;
                };
                if let Some(edits) = changes.get(&self.uri) {
                    all.extend(edits.clone());
                }
            }
            all
        }

        async fn quickfix_newline_count(&self, text: &str) -> usize {
            let diagnostics = self.server().compute_diagnostics(&self.uri);
            let actions = self
                .server()
                .code_action(CodeActionParams {
                    text_document: TextDocumentIdentifier {
                        uri: self.uri.clone(),
                    },
                    range: Range {
                        start: Position::new(0, 0),
                        end: client_document_end(text),
                    },
                    context: CodeActionContext {
                        diagnostics,
                        only: Some(vec![CodeActionKind::QUICKFIX]),
                        trigger_kind: None,
                    },
                    work_done_progress_params: WorkDoneProgressParams::default(),
                    partial_result_params: PartialResultParams::default(),
                })
                .await
                .expect("quickfix");
            let Some(actions) = actions else {
                return final_newlines(text);
            };
            let mut count = final_newlines(text);
            for action in actions {
                let CodeActionOrCommand::CodeAction(action) = action else {
                    continue;
                };
                let Some(edit) = action.edit.as_ref() else {
                    continue;
                };
                let Some(changes) = edit.changes.as_ref() else {
                    continue;
                };
                let Some(edits) = changes.get(&self.uri) else {
                    continue;
                };
                count = count.max(final_newlines(&apply_edits(text, edits)));
            }
            count
        }
    }

    /// A diagnostic for `line`, as a client sends it back.
    fn fused_on(line: u32) -> Diagnostic {
        Diagnostic {
            range: Range {
                start: Position::new(line, 0),
                end: Position::new(line, 0),
            },
            severity: Some(DiagnosticSeverity::WARNING),
            source: Some("snapper".to_string()),
            message: "fused: One. Two.".to_string(),
            ..Default::default()
        }
    }

    async fn assert_document(text: &str) {
        let cli = format_text(text, &markdown_config()).expect("cli format");
        let session = Session::open(text).await;
        let formatting = session.formatting().await;
        if text == "One. Two.\n" {
            let edits = formatting
                .as_ref()
                .expect("One. Two. with a final break needs one edit");
            assert_eq!(edits.len(), 1);
            assert_eq!(edits[0].range.start, Position::new(0, 0));
            assert_eq!(
                edits[0].range.end,
                Position::new(1, 0),
                "the edit must cover the final line break, got {:?}",
                edits[0].range.end
            );
            assert_eq!(edits[0].new_text, "One.\nTwo.\n");
        }
        let applied = apply_optional(text, &formatting);
        assert_eq!(applied, cli, "formatting vs format_text for {text:?}");
        assert_eq!(
            final_newlines(&applied),
            final_newlines(text),
            "final newlines for {text:?}, applied {applied:?}"
        );

        let again = Session::open(&applied).await;
        let second = apply_optional(&applied, &again.formatting().await);
        assert_eq!(second, applied, "formatting twice for {text:?}");

        let ranged = apply_optional(text, &session.range_formatting(text).await);
        assert_eq!(ranged, cli, "range formatting vs format_text for {text:?}");

        let source = apply_optional(text, &session.source_action(text).await);
        assert_eq!(source, cli, "source action vs format_text for {text:?}");

        let quick = session.quickfix_newline_count(text).await;
        assert!(
            quick <= final_newlines(text),
            "quickfix added a trailing newline for {text:?}: {quick}"
        );
        drop(session.socket);
    }

    #[test]
    fn formatting_edit_covers_the_final_line_break() {
        let cases = [
            "One. Two.\n",
            "One. Two.\n\nThree.\n",
            "- One. Two.\n\n",
            "One. Two.",
            "- One.\n  Two.\n",
            "One. Two.\r\n",
            "One. Two.\n\n",
            "",
            "café. Suite.\n",
            "café. Suite.",
            "Intro. Text.\r\n\r\ncafé. Suite.",
            // A lone carriage return ends a line. The second format must settle.
            "One. Two.\r",
            "One. Two.\r\nThree. Four.\r",
            "One. Two.\nThree. Four.\r",
            "One. Two.\rThree. Four.\n",
        ];
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        rt.block_on(async {
            for text in cases {
                assert_document(text).await;
            }
        });
    }

    /// A lone carriage return ends a line, as a line feed and a CRLF pair do.
    /// The whole-document edit ends at column 0 of the next row, past that
    /// break, so the replacement covers the buffer. A second format of the
    /// applied text reports no edit.
    #[test]
    fn a_bare_carriage_return_at_the_end_is_inside_the_edit() {
        // Each trailing break advances one row. A line feed, a CRLF pair and
        // a lone carriage return are one break each, and a trailing break
        // ends at column 0.
        let cases = [
            ("One. Two.\r", Position::new(1, 0)),
            ("One. Two.\r\nThree. Four.\r", Position::new(2, 0)),
            ("One. Two.\nThree. Four.\r", Position::new(2, 0)),
            ("One. Two.\rThree. Four.\n", Position::new(2, 0)),
        ];
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        rt.block_on(async {
            for (text, end) in cases {
                assert_eq!(document_end(text), end, "document end for {text:?}");
                assert_eq!(client_document_end(text), end, "client end for {text:?}");

                let cli = format_text(text, &markdown_config()).expect("cli format");
                let session = Session::open(text).await;
                let edits = session.formatting().await.expect("one edit");
                assert_eq!(edits.len(), 1);
                assert_eq!(edits[0].range.start, Position::new(0, 0));
                assert_eq!(edits[0].range.end, end, "edit end for {text:?}");

                let applied = apply_edits(text, &edits);
                assert_eq!(applied, cli, "applied vs format_text for {text:?}");

                let again = Session::open(&applied).await;
                assert!(
                    again.formatting().await.is_none(),
                    "a second format of {applied:?} must report no edit"
                );
                drop(again.socket);
                drop(session.socket);
            }
        });
    }

    /// With no position encoding negotiated, columns are UTF-16 code units.
    #[test]
    fn document_end_counts_utf16_code_units() {
        assert_eq!(document_end("café. Suite."), Position::new(0, 12));
        assert_eq!(
            document_end("Intro.\r\n\r\n\u{1F600} One."),
            Position::new(2, 7)
        );
        assert_eq!(document_end("café. Suite.\n"), Position::new(1, 0));
    }

    /// The cover check reads the whole buffer, final break included, so a
    /// range that stops inside the last line is not the whole buffer. A
    /// file with no final break keeps its end column on that line, and a
    /// range that ends before that column has to take the line edits.
    /// Accepting any range that ends on the last row would send those
    /// ranges down the whole-document path instead.
    #[test]
    fn a_range_short_of_the_end_column_does_not_cover_the_document() {
        let from_start = |line: u32, character: u32| Range {
            start: Position::new(0, 0),
            end: Position::new(line, character),
        };
        let open = [
            "One. Two.",
            "One. Two.\r\nThree. Four.",
            "- One. Two.\r\n\r\n> Three. Four.",
            "intro.\r\ncafé. Suite.",
            "intro.\n\u{1F600} One. Two.",
        ];
        for text in open {
            let end = document_end(text);
            assert!(
                end.character > 0,
                "no final break leaves the end column on the last line: {text:?}"
            );
            assert!(
                !range_covers_document(text, from_start(end.line, end.character - 1)),
                "one column short of the end is not the whole buffer: {text:?}"
            );
            assert!(
                range_covers_document(text, from_start(end.line, end.character)),
                "the end column is the whole buffer: {text:?}"
            );
            assert!(
                range_covers_document(text, from_start(end.line + 1, 0)),
                "a row past the last one is the whole buffer: {text:?}"
            );
        }
        // A final break puts the end column at 0, so every range that
        // ends on that row is already the whole buffer.
        let ended = "One. Two.\n";
        assert_eq!(document_end(ended), Position::new(1, 0));
        assert!(range_covers_document(ended, from_start(1, 0)));
    }

    /// A last line with multi-byte text, and no final break to end it.
    /// The edit column is a UTF-16 code unit, so a byte count overshoots
    /// it, and the whole-buffer range then misses the cover check.
    #[test]
    fn edit_columns_are_utf16_code_units_on_the_last_line() {
        let cases = [
            "café. Suite.",
            "intro.\r\ncafé. Suite.",
            "😀 One. Two.",
            "intro.\r\n😀 One. Two.",
        ];
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        rt.block_on(async {
            for text in cases {
                let cli = format_text(text, &markdown_config()).expect("cli format");
                let session = Session::open(text).await;

                let edits = session.formatting().await.expect("one edit");
                assert_eq!(
                    edits[0].range.end,
                    client_document_end(text),
                    "the edit end must be a UTF-16 column for {text:?}"
                );

                let ranged = apply_optional(text, &session.range_formatting(text).await);
                assert_eq!(ranged, cli, "range formatting vs format_text for {text:?}");

                drop(session.socket);
            }
        });
    }

    /// A range that stops short of the whole buffer formats only its own
    /// lines, an inverted range is no edit, and a range that ends past the
    /// buffer is the whole-document edit.
    #[test]
    fn partial_range_formats_only_its_lines() {
        let two = "One. Two.\n\nThree. Four.\n";
        let two_open = "One. Two.\n\nThree. Four.";
        let range = |a: (u32, u32), b: (u32, u32)| Range {
            start: Position::new(a.0, a.1),
            end: Position::new(b.0, b.1),
        };
        let cases = [
            (two, range((0, 0), (0, 9)), "One.\nTwo.\n\nThree. Four.\n"),
            (two, range((2, 0), (3, 0)), "One. Two.\n\nThree.\nFour.\n"),
            // Ends on an earlier line, at a column past the last line's length.
            (
                two_open,
                range((0, 0), (0, 20)),
                "One.\nTwo.\n\nThree. Four.",
            ),
            (two, range((2, 0), (0, 0)), two),
            ("One. Two.\r\n", range((0, 0), (5, 0)), "One.\r\nTwo.\r\n"),
        ];
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        rt.block_on(async {
            for (text, range, expected) in cases {
                let session = Session::open(text).await;
                let edits = session.range_formatting_over(range).await;
                assert_eq!(
                    apply_optional(text, &edits),
                    expected,
                    "range {range:?} over {text:?}"
                );
                drop(session.socket);
            }
        });
    }

    /// The rest of the document says what a line is: a line of code stays,
    /// and a later line of an item or a quote keeps its prefix.
    #[test]
    fn a_line_is_read_in_its_document() {
        let code = "Text.\n\n```\na. Two b. Three\n```\n";
        let cases = [
            (code, 3, None, code),
            (
                "- One a. Two\n  three b. Four.\n  Five c. Six.\n",
                1,
                Some("three b.\n  Four."),
                "- One a. Two\n  three b.\n  Four.\n  Five c. Six.\n",
            ),
            (
                "> One a. Two\r\n> three b. Four.\r\n",
                1,
                Some("> three b.\r\n> Four."),
                "> One a. Two\r\n> three b.\r\n> Four.\r\n",
            ),
        ];
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        rt.block_on(async {
            for (text, line, preview, expected) in cases {
                let session = Session::open(text).await;
                let range = Range {
                    start: Position::new(line, 0),
                    end: Position::new(line, 5),
                };
                let edits = session.range_formatting_over(range).await;
                assert_eq!(apply_optional(text, &edits), expected, "range");
                let edits = session.quickfix_edits_for(text, vec![fused_on(line)]).await;
                assert_eq!(apply_edits(text, &edits), expected, "quickfix");
                assert_eq!(session.preview(line).await.as_deref(), preview);
                drop(session.socket);
            }
        });
    }

    /// One request can carry many diagnostics, also two for one line and one
    /// for a line that has nothing to fix.
    #[test]
    fn each_diagnostic_gets_the_edit_of_its_own_line() {
        let text = "One a. Two.\n\nThree b. Four.\n\nFive.\n";
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        rt.block_on(async {
            let session = Session::open(text).await;
            let diagnostics = [2, 0, 4, 2].map(fused_on).to_vec();
            let edits = session.quickfix_edits_for(text, diagnostics).await;
            let edits: Vec<(u32, &str)> = edits
                .iter()
                .map(|edit| (edit.range.start.line, edit.new_text.as_str()))
                .collect();
            assert_eq!(
                edits,
                [
                    (2, "Three b.\nFour."),
                    (0, "One a.\nTwo."),
                    (2, "Three b.\nFour."),
                ]
            );
            drop(session.socket);
        });
    }

    /// Ranges a whole-buffer request never sends: an inverted one, one
    /// over part of the buffer, one whose end runs past the last line,
    /// and one that ends on the first line past its last column.
    /// A range that names no line of the buffer returns no edit.
    /// An end past the last row is the cover check, not the bounds guard.
    #[test]
    fn partial_ranges_stay_in_bounds() {
        // Three prose lines, each holding two sentences, and a final
        // break. The document end is the start of the fourth row.
        let text = "alpha. Beta.\ngamma. Delta.\nepsilon. Zeta.\n";
        let first_line_len = "alpha. Beta.".len() as u32;
        let second_line_len = "gamma. Delta.".len() as u32;
        let document_end = Position::new(3, 0);

        let rt = tokio::runtime::Runtime::new().expect("runtime");
        rt.block_on(async {
            let session = Session::open(text).await;

            // An inverted range names no lines, so there is nothing to
            // format.
            let inverted = Range {
                start: Position::new(1, 0),
                end: Position::new(0, 0),
            };
            assert!(
                session.range_formatting_over(inverted).await.is_none(),
                "an inverted range has no edit"
            );

            // A start past the last line names no lines either.
            let past_start = Range {
                start: Position::new(9, 0),
                end: Position::new(9, 0),
            };
            assert!(
                session.range_formatting_over(past_start).await.is_none(),
                "a start past the last line has no edit"
            );

            // Two of the three lines: the edit ends on the second line,
            // and the third line keeps its two sentences.
            let two_lines = Range {
                start: Position::new(0, 0),
                end: Position::new(1, second_line_len),
            };
            let edits = session
                .range_formatting_over(two_lines)
                .await
                .expect("two lines need an edit");
            assert_eq!(edits.len(), 1);
            assert_eq!(
                edits[0].range.end,
                Position::new(1, second_line_len),
                "the edit covers the named lines only"
            );
            assert_eq!(
                apply_edits(text, &edits),
                "alpha.\nBeta.\ngamma.\nDelta.\nepsilon. Zeta.\n",
                "only the named lines are rewritten"
            );

            // An end line past the last row still covers the document,
            // so this is the whole-document edit.
            let past_end = Range {
                start: Position::new(0, 0),
                end: Position::new(99, 0),
            };
            let edits = session
                .range_formatting_over(past_end)
                .await
                .expect("a range past the end needs an edit");
            assert_eq!(
                edits[0].range.end, document_end,
                "an end past the last row is the whole document"
            );

            // An end on the first line past its last column covers that
            // line, not the document.
            let first_line = Range {
                start: Position::new(0, 0),
                end: Position::new(0, 99),
            };
            let edits = session
                .range_formatting_over(first_line)
                .await
                .expect("the first line needs an edit");
            assert_eq!(
                edits[0].range.end,
                Position::new(0, first_line_len),
                "a column past the first line is still the first line"
            );
            assert_eq!(
                apply_edits(text, &edits),
                "alpha.\nBeta.\ngamma. Delta.\nepsilon. Zeta.\n",
                "the rows below the range keep their sentences"
            );

            // A whole-line selection ends at column 0 of the next line.
            // That line is outside the range.
            let exclusive = Range {
                start: Position::new(0, 0),
                end: Position::new(2, 0),
            };
            let edits = session
                .range_formatting_over(exclusive)
                .await
                .expect("the first two lines need an edit");
            assert_eq!(
                apply_edits(text, &edits),
                "alpha.\nBeta.\ngamma.\nDelta.\nepsilon. Zeta.\n",
                "a range ending at column 0 does not format that line"
            );

            drop(session.socket);
        });
    }

    /// A range from `(1, 0)` to `(2, 0)` on an empty document names no line.
    #[test]
    fn empty_document_past_the_end_returns_no_edit() {
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        rt.block_on(async {
            let session = Session::open("").await;
            let past = Range {
                start: Position::new(1, 0),
                end: Position::new(2, 0),
            };
            assert!(
                session.range_formatting_over(past).await.is_none(),
                "a range past an empty document has no edit"
            );
            drop(session.socket);
        });
    }

    /// A range that starts inside the only line of an empty document is
    /// not the whole buffer, so it reaches the line edits, which have no
    /// line to format.
    #[test]
    fn empty_document_range_inside_its_line_returns_no_edit() {
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        rt.block_on(async {
            let session = Session::open("").await;
            let inside = Range {
                start: Position::new(0, 1),
                end: Position::new(0, 1),
            };
            assert!(
                session.range_formatting_over(inside).await.is_none(),
                "a range inside an empty document has no edit"
            );
            drop(session.socket);
        });
    }

    /// With no final break, the document ends inside its last line.
    /// A range from the buffer start that stops one column short of that
    /// end does not cover the document, so it takes the line edits.
    #[test]
    fn range_short_of_an_open_last_line_does_not_cover_the_document() {
        let from_start = |end: Position| Range {
            start: Position::new(0, 0),
            end,
        };
        for text in [
            "One. Two.\nThree. Four.",
            "One. Two.\r\nThree. Four.",
            "Intro.\n\n- One. Two.",
            "Intro. Text.\n\u{1F600} One. Two.",
        ] {
            let end = document_end(text);
            assert!(
                range_covers_document(text, from_start(end)),
                "a range to {end:?} covers {text:?}"
            );
            let short = Position::new(end.line, end.character - 1);
            assert!(
                !range_covers_document(text, from_start(short)),
                "a range to {short:?} stops inside the last line of {text:?}"
            );
        }
    }

    /// The column of a line end is a UTF-16 code unit, not a byte.
    #[test]
    fn line_end_column_counts_utf16_code_units() {
        assert_eq!(line_end_column(""), 0);
        assert_eq!(line_end_column("alpha. Beta."), 12);
        assert_eq!(line_end_column("café. Suite."), 12);
        assert_eq!(line_end_column("\u{1F600} One."), 7);
    }

    /// A range that stops short of the whole buffer takes the line edits,
    /// whose end column counted bytes. On a line with multi-byte text
    /// that column runs past the line, and a client that reads the range
    /// instead of clamping it edits text the server never named.
    #[test]
    fn line_edit_columns_are_utf16_code_units() {
        let range = |a: (u32, u32), b: (u32, u32)| Range {
            start: Position::new(a.0, a.1),
            end: Position::new(b.0, b.1),
        };
        let cases = [
            ("café. Suite.", range((0, 0), (0, 11)), Position::new(0, 12)),
            (
                "intro. text.\ncafé. Suite.",
                range((0, 0), (1, 11)),
                Position::new(1, 12),
            ),
            (
                "intro. text.\n\u{1F600} One. Two.",
                range((0, 0), (1, 11)),
                Position::new(1, 12),
            ),
            (
                "café. Suite.\nintro. text.",
                range((0, 0), (0, 11)),
                Position::new(0, 12),
            ),
        ];
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        rt.block_on(async {
            for (text, range, expected) in cases {
                let session = Session::open(text).await;
                let edits = session
                    .range_formatting_over(range)
                    .await
                    .expect("the lines need an edit");
                assert_eq!(
                    edits[0].range.end, expected,
                    "the edit end must be a UTF-16 column for {text:?}"
                );
                drop(session.socket);
            }

            // One buffer, three lines: a café line, an emoji line, and
            // a line of plain letters. The range stops at column 1 so
            // it is not the whole line and not the whole buffer.
            let text = "café. Suite.\n\u{1F600} One. Two.\nplain. Line.\n";
            let cafe = "café. Suite.".encode_utf16().count() as u32;
            let astral = "\u{1F600} One. Two.".encode_utf16().count() as u32;
            let plain = "plain. Line.".encode_utf16().count() as u32;
            let session = Session::open(text).await;
            for (line, units) in [(0, cafe), (1, astral), (2, plain)] {
                let edits = session
                    .range_formatting_over(Range {
                        start: Position::new(line, 0),
                        end: Position::new(line, 1),
                    })
                    .await
                    .expect("a fused line needs an edit");
                assert_eq!(
                    edits[0].range.end,
                    Position::new(line, units),
                    "range formatting end on line {line}"
                );
            }
            drop(session.socket);
        });
    }

    /// The quickfix action takes the same line edits, so its end column is a
    /// UTF-16 code unit too.
    #[test]
    fn quickfix_edit_columns_are_utf16_code_units() {
        // The column the test expects, counted here rather than through
        // the code under test.
        let utf16_len = |line: &str| line.chars().map(|c| c.len_utf16() as u32).sum::<u32>();
        let cases = [
            "café. Suite.",
            "intro. text.\ncafé. Suite.",
            "\u{1F600} One. Two.",
            "café. Suite.\n\u{1F600} One. Two.\nplain. Line.\n",
        ];
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        rt.block_on(async {
            for text in cases {
                let session = Session::open(text).await;
                let edits = session.quickfix_edits(text).await;
                assert!(!edits.is_empty(), "a quickfix edit for {text:?}");
                for edit in &edits {
                    let line = text
                        .lines()
                        .nth(edit.range.end.line as usize)
                        .unwrap_or_default();
                    assert_eq!(
                        edit.range.end.character,
                        utf16_len(line),
                        "the quickfix edit end must be a UTF-16 column for {text:?}"
                    );
                }
                drop(session.socket);
            }

            let text = "café. Suite.\n\u{1F600} One. Two.\nplain. Line.\n";
            let session = Session::open(text).await;
            let ends: Vec<Position> = session
                .quickfix_edits(text)
                .await
                .iter()
                .map(|edit| edit.range.end)
                .collect();
            assert_eq!(
                ends,
                vec![
                    Position::new(0, utf16_len("café. Suite.")),
                    Position::new(1, utf16_len("\u{1F600} One. Two.")),
                    Position::new(2, utf16_len("plain. Line.")),
                ],
                "quickfix edit ends"
            );
            drop(session.socket);
        });
    }

    /// A client sends diagnostics back in the request context, and those
    /// can name a line an edit has since removed. The buffer no longer holds
    /// that line, so there is nothing to fix.
    #[test]
    fn a_quickfix_diagnostic_past_the_last_line_returns_no_edit() {
        let text = "One. Two.";
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        rt.block_on(async {
            let session = Session::open(text).await;
            for line in [1u32, 5] {
                let edits = session.quickfix_edits_for(text, vec![fused_on(line)]).await;
                assert!(
                    edits.is_empty(),
                    "a diagnostic on row {line} of a one-row buffer has no quickfix: {edits:?}"
                );
            }

            // A diagnostic the buffer still holds keeps its quickfix, so
            // the drop above is the length check and not a blanket refusal.
            let edits = session.quickfix_edits_for(text, vec![fused_on(0)]).await;
            assert_eq!(edits.len(), 1, "row 0 is in the buffer and still fixable");
            assert_eq!(edits[0].range.end, Position::new(0, 9));
            drop(session.socket);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::Format;
    use tower_lsp::LanguageServer;
    use tower_lsp::lsp_types::{
        DidOpenTextDocumentParams, DocumentFormattingParams, DocumentOnTypeFormattingParams,
        FormattingOptions, NumberOrString, Position, TextDocumentIdentifier, TextDocumentItem,
        TextDocumentPositionParams, TextEdit, Url, WorkDoneProgressParams,
    };

    fn cli_format(text: &str) -> String {
        format_text(
            text,
            &FormatConfig {
                format: Format::Markdown,
                ..FormatConfig::default()
            },
        )
        .expect("cli format")
    }

    fn trailing_newlines(text: &str) -> usize {
        text.bytes().rev().take_while(|b| *b == b'\n').count()
    }

    /// Byte index of an LSP position, using UTF-16 columns and `\n` / `\r\n` / `\r` breaks.
    /// A column past the end of a line clamps to the line length, as the spec requires.
    fn offset_at(text: &str, pos: Position) -> usize {
        let mut line_start = 0usize;
        let mut line = 0u32;
        let bytes = text.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() && line < pos.line {
            if bytes[i] == b'\n' {
                i += 1;
                line += 1;
                line_start = i;
            } else if bytes[i] == b'\r' {
                i += 1;
                if i < bytes.len() && bytes[i] == b'\n' {
                    i += 1;
                }
                line += 1;
                line_start = i;
            } else {
                i += 1;
            }
        }
        if line < pos.line {
            return text.len();
        }
        let mut content_end = line_start;
        while content_end < bytes.len()
            && bytes[content_end] != b'\n'
            && bytes[content_end] != b'\r'
        {
            content_end += 1;
        }
        let content = &text[line_start..content_end];
        let mut seen = 0u32;
        for (idx, ch) in content.char_indices() {
            if seen >= pos.character {
                return line_start + idx;
            }
            let width = ch.len_utf16() as u32;
            if seen + width > pos.character {
                return line_start + idx;
            }
            seen += width;
        }
        content_end
    }

    fn apply_text_edits(text: &str, edits: &[TextEdit]) -> String {
        let mut ordered = edits.to_vec();
        ordered.sort_by(|a, b| {
            b.range
                .start
                .line
                .cmp(&a.range.start.line)
                .then(b.range.start.character.cmp(&a.range.start.character))
        });
        let mut result = text.to_string();
        for edit in ordered {
            let start = offset_at(&result, edit.range.start);
            let end = offset_at(&result, edit.range.end);
            assert!(start <= end, "inverted edit range");
            result.replace_range(start..end, &edit.new_text);
        }
        result
    }

    async fn format_once(text: &str) -> String {
        let (service, _socket) = LspService::new(SnapperLsp::new);
        let server = service.inner();
        let uri = Url::parse("file:///note.md").expect("uri");
        server
            .did_open(DidOpenTextDocumentParams {
                text_document: TextDocumentItem::new(
                    uri.clone(),
                    "markdown".to_string(),
                    1,
                    text.to_string(),
                ),
            })
            .await;
        let edits = server
            .formatting(DocumentFormattingParams {
                text_document: TextDocumentIdentifier::new(uri),
                options: FormattingOptions {
                    tab_size: 2,
                    insert_spaces: true,
                    ..FormattingOptions::default()
                },
                work_done_progress_params: WorkDoneProgressParams::default(),
            })
            .await
            .expect("formatting");
        if let Some(edits) = &edits {
            assert_eq!(
                edits.len(),
                1,
                "document formatting is one full-buffer edit"
            );
            let edit = &edits[0];
            assert_eq!(offset_at(text, edit.range.start), 0);
            assert_eq!(
                offset_at(text, edit.range.end),
                text.len(),
                "edit range must include a trailing newline; new_text already ends with one\n\
                 input: {text:?}\nedit end: {:?}\nnew_text: {:?}",
                edit.range.end,
                edit.new_text
            );
            assert_eq!(edit.new_text, cli_format(text));
        }
        apply_text_edits(text, edits.as_deref().unwrap_or(&[]))
    }

    #[test]
    fn client_offset_includes_the_final_newline() {
        assert_eq!(offset_at("One. Two.\n", Position::new(0, 9)), 9);
        assert_eq!(offset_at("One. Two.\n", Position::new(1, 0)), 10);
        assert_eq!(offset_at("One. Two.", Position::new(0, 9)), 9);
        assert_eq!(offset_at("One. Two.\n\n", Position::new(2, 0)), 11);
        assert_eq!(offset_at("One. Two.\r\n", Position::new(1, 0)), 11);
    }

    /// `textDocument/formatting` applied twice must match the CLI formatter.
    /// Inputs cover zero, one, and several trailing newlines. A document that
    /// ends in one newline must still end in exactly one after formatting.
    #[tokio::test]
    async fn formatting_twice_matches_cli_and_keeps_one_final_newline() {
        let cases = [
            "One. Two.",
            "One. Two.\n",
            "One. Two.\n\n",
            "One. Two.\n\n\n",
            "One. Two.\n\nThree.\n",
            "- One. Two.\n\n",
            "- One.\n  Two.\n",
            "One. Two.\r\n",
            // A lone carriage return ends a line. The second format must settle.
            "One. Two.\r",
            "One. Two.\r\nThree. Four.\r",
            "One. Two.\nThree. Four.\r",
            "One. Two.\rThree. Four.\n",
            "",
            "\n",
            "\n\n",
        ];
        for input in cases {
            let cli = cli_format(input);
            let once = format_once(input).await;
            let twice = format_once(&once).await;
            assert_eq!(
                once, cli,
                "first LSP format is not the CLI output for {input:?}"
            );
            assert_eq!(
                twice, cli,
                "second LSP format is not the CLI output for {input:?}"
            );
            if trailing_newlines(input) == 1 && !input.contains('\r') {
                assert_eq!(
                    trailing_newlines(&twice),
                    1,
                    "expected exactly one final newline for {input:?}, got {twice:?}"
                );
            }
            if !input.ends_with('\n') && !input.ends_with('\r') {
                assert!(
                    !twice.ends_with('\n') && !twice.ends_with('\r'),
                    "a file with no final newline must stay that way, got {twice:?}"
                );
            }
            assert_eq!(
                trailing_newlines(&twice),
                trailing_newlines(&cli),
                "LSP trailing newlines diverged from the CLI for {input:?}"
            );
        }

        let reproduced = format_once("One. Two.\n").await;
        let reproduced_again = format_once(&reproduced).await;
        assert_eq!(reproduced, "One.\nTwo.\n");
        assert_eq!(reproduced_again, "One.\nTwo.\n");
        assert_eq!(trailing_newlines(&reproduced_again), 1);
    }

    /// One panic with a lock held must not be the end of all later requests.
    #[tokio::test]
    async fn a_panic_does_not_stop_later_requests() {
        fn poison<T: Send>(mutex: &std::sync::Mutex<T>) {
            std::thread::scope(|scope| {
                let holder = scope.spawn(|| {
                    let _held = mutex.lock();
                    panic!("a request that went wrong");
                });
                assert!(holder.join().is_err());
            });
            assert!(mutex.is_poisoned());
        }
        let (service, _socket) = LspService::new(SnapperLsp::new);
        let server = service.inner();
        poison(&server.documents);
        poison(&server.project_config);
        poison(&server.root_path);

        let uri = Url::parse("file:///tmp/note.md").expect("uri");
        let document = TextDocumentIdentifier::new(uri.clone());
        server.reload_config();
        server
            .did_open(DidOpenTextDocumentParams {
                text_document: TextDocumentItem::new(
                    uri.clone(),
                    "markdown".into(),
                    1,
                    "One. Two.\n".into(),
                ),
            })
            .await;
        assert_eq!(server.compute_diagnostics(&uri).len(), 1);
        let edits = server
            .formatting(DocumentFormattingParams {
                text_document: document.clone(),
                options: FormattingOptions::default(),
                work_done_progress_params: WorkDoneProgressParams::default(),
            })
            .await
            .expect("formatting")
            .expect("one edit");
        assert_eq!(edits[0].new_text, "One.\nTwo.\n");
        server
            .did_close(DidCloseTextDocumentParams {
                text_document: document,
            })
            .await;
        assert!(server.format_document(&uri).is_none());
    }

    #[test]
    fn a_panic_in_the_formatter_costs_one_answer() {
        assert_eq!(
            guarded(|| -> u8 { panic!("a parser that went wrong") }),
            None
        );
        assert_eq!(guarded(|| 1), Some(1));
    }

    #[tokio::test]
    async fn asc_armor_is_not_rewritten_as_plaintext() {
        let (service, _socket) = LspService::new(SnapperLsp::new);
        let server = service.inner();
        let uri = Url::parse("file:///tmp/note.asc").expect("uri");
        let text = "-----BEGIN PGP MESSAGE-----\nKeep this. Together.\n-----END PGP MESSAGE-----\n";
        server
            .did_open(DidOpenTextDocumentParams {
                text_document: TextDocumentItem::new(
                    uri.clone(),
                    String::new(),
                    1,
                    text.to_string(),
                ),
            })
            .await;
        let edits = server
            .formatting(DocumentFormattingParams {
                text_document: TextDocumentIdentifier::new(uri.clone()),
                options: FormattingOptions {
                    tab_size: 2,
                    insert_spaces: true,
                    ..FormattingOptions::default()
                },
                work_done_progress_params: WorkDoneProgressParams::default(),
            })
            .await
            .expect("formatting");
        assert!(
            edits.is_none(),
            ".asc must not be rewritten as plaintext, got {edits:?}"
        );
        assert!(
            server.compute_diagnostics(&uri).is_empty(),
            "pgp armor must not produce plaintext diagnostics"
        );
    }

    #[tokio::test]
    async fn diagnostic_range_covers_the_line_in_utf16() {
        let (service, _socket) = LspService::new(SnapperLsp::new);
        let server = service.inner();
        let uri = Url::parse("file:///tmp/note.md").expect("uri");
        let line = "\u{1F600} Hello. World.";
        let text = format!("{line}\n");
        server
            .did_open(DidOpenTextDocumentParams {
                text_document: TextDocumentItem::new(uri.clone(), "markdown".into(), 1, text),
            })
            .await;
        let diags = server.compute_diagnostics(&uri);
        let fused = diags
            .iter()
            .find(|diag| diag.code == Some(NumberOrString::String("fused".to_string())))
            .expect("fused diagnostic");
        assert_eq!(fused.range.start.character, 0);
        assert_eq!(fused.range.end.character, line_end_column(line));
        assert_ne!(
            fused.range.end.character,
            line.chars().count() as u32,
            "a scalar count stops short of the emoji"
        );
    }

    #[tokio::test]
    async fn on_type_keeps_the_space_just_typed() {
        let (service, _socket) = LspService::new(SnapperLsp::new);
        let server = service.inner();
        let uri = Url::parse("file:///tmp/spaced.md").expect("uri");
        let text = "One. Two. \n";
        server
            .did_open(DidOpenTextDocumentParams {
                text_document: TextDocumentItem::new(
                    uri.clone(),
                    "markdown".into(),
                    1,
                    text.to_string(),
                ),
            })
            .await;
        let edits = server
            .on_type_formatting(DocumentOnTypeFormattingParams {
                text_document_position: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier::new(uri),
                    position: Position::new(0, line_end_column("One. Two. ")),
                },
                ch: " ".to_string(),
                options: FormattingOptions {
                    tab_size: 2,
                    insert_spaces: true,
                    ..FormattingOptions::default()
                },
            })
            .await
            .expect("on-type formatting");
        let applied = match edits {
            None => text.to_string(),
            Some(edits) => apply_text_edits(text, &edits),
        };
        assert!(
            applied.contains("Two. "),
            "the typed space must survive formatting, got {applied:?}"
        );
    }

    #[tokio::test]
    async fn plaintext_language_id_does_not_override_asc() {
        let (service, _socket) = LspService::new(SnapperLsp::new);
        let server = service.inner();
        let uri = Url::parse("file:///tmp/note.asc").expect("uri");
        let text = "-----BEGIN PGP MESSAGE-----\nKeep this. Together.\n-----END PGP MESSAGE-----\n";
        server
            .did_open(DidOpenTextDocumentParams {
                text_document: TextDocumentItem::new(
                    uri.clone(),
                    "plaintext".to_string(),
                    1,
                    text.to_string(),
                ),
            })
            .await;
        let edits = server
            .formatting(DocumentFormattingParams {
                text_document: TextDocumentIdentifier::new(uri.clone()),
                options: FormattingOptions {
                    tab_size: 2,
                    insert_spaces: true,
                    ..FormattingOptions::default()
                },
                work_done_progress_params: WorkDoneProgressParams::default(),
            })
            .await
            .expect("formatting");
        assert!(
            edits.is_none(),
            "language id plaintext must not rewrite .asc, got {edits:?}"
        );
        assert!(
            server.compute_diagnostics(&uri).is_empty(),
            "language id plaintext must not diagnose .asc"
        );
    }

    #[test]
    fn an_ignored_path_has_no_diagnostics_or_edits() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".snapperrc.toml"),
            "[[path]]\nglob = \"skip/*.md\"\nignore = true\n",
        )
        .unwrap();
        let file = dir.path().join("skip/bad.md");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let text = "Two sentences. Here.\n";
        std::fs::write(&file, text).unwrap();
        let uri = Url::from_file_path(&file).unwrap();
        let (service, _socket) = LspService::new(SnapperLsp::new);
        let server = service.inner();
        *server.root_path.lock().expect("root lock") = Some(dir.path().to_path_buf());
        server.reload_config();
        server
            .documents
            .lock()
            .expect("docs lock")
            .insert(uri.clone(), (text.to_string(), Format::Markdown));
        assert!(
            server.compute_diagnostics(&uri).is_empty(),
            "an ignored path must not report diagnostics"
        );
        assert!(
            server.format_document(&uri).is_none(),
            "an ignored path must not produce a format edit"
        );
    }

    #[tokio::test]
    async fn ignored_path_skips_range_formatting_code_action_and_hover() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".snapperrc.toml"),
            "[[path]]\nglob = \"skip/*.md\"\nignore = true\n",
        )
        .unwrap();
        let file = dir.path().join("skip/bad.md");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let text = "Two sentences. Here.\nAnother line. Here.\n";
        std::fs::write(&file, text).unwrap();
        let uri = Url::from_file_path(&file).unwrap();
        let (service, _socket) = LspService::new(SnapperLsp::new);
        let server = service.inner();
        *server.root_path.lock().expect("root lock") = Some(dir.path().to_path_buf());
        server.reload_config();
        server
            .documents
            .lock()
            .expect("docs lock")
            .insert(uri.clone(), (text.to_string(), Format::Markdown));

        let range_edits = server
            .range_formatting(DocumentRangeFormattingParams {
                text_document: TextDocumentIdentifier::new(uri.clone()),
                range: Range {
                    start: Position::new(0, 0),
                    end: Position::new(0, 20),
                },
                options: FormattingOptions::default(),
                work_done_progress_params: WorkDoneProgressParams::default(),
            })
            .await
            .expect("range_formatting");
        assert!(range_edits.is_none());

        let actions = server
            .code_action(CodeActionParams {
                text_document: TextDocumentIdentifier::new(uri.clone()),
                range: Range {
                    start: Position::new(0, 0),
                    end: Position::new(0, 20),
                },
                context: CodeActionContext {
                    diagnostics: vec![Diagnostic {
                        range: Range {
                            start: Position::new(0, 0),
                            end: Position::new(0, 20),
                        },
                        severity: Some(DiagnosticSeverity::WARNING),
                        source: Some("snapper".to_string()),
                        message: "fused: Two sentences. Here.".to_string(),
                        ..Default::default()
                    }],
                    only: None,
                    trigger_kind: None,
                },
                work_done_progress_params: WorkDoneProgressParams::default(),
                partial_result_params: PartialResultParams::default(),
            })
            .await
            .expect("code_action");
        assert!(actions.is_none());

        let hover = server
            .hover(HoverParams {
                text_document_position_params: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier::new(uri),
                    position: Position::new(0, 0),
                },
                work_done_progress_params: WorkDoneProgressParams::default(),
            })
            .await
            .expect("hover");
        assert!(hover.is_none());
    }

    #[test]
    fn make_config_wires_project_code_and_lang() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".snapperrc.toml"),
            "lang = \"de\"\n[code.rust]\nline_comment = \"//\"\n",
        )
        .unwrap();
        let file = dir.path().join("doc.md");
        std::fs::write(&file, "").unwrap();
        let uri = Url::from_file_path(&file).unwrap();
        let (service, _socket) = LspService::new(SnapperLsp::new);
        let server = service.inner();
        *server.root_path.lock().expect("root lock") = Some(dir.path().to_path_buf());
        server.reload_config();

        let cfg = server.make_config(Format::Markdown, &uri);
        assert_eq!(cfg.neural_lang, "de");
        assert_eq!(
            cfg.code.get("rust").and_then(|c| c.line_comment.as_deref()),
            Some("//")
        );
    }

    #[tokio::test]
    async fn range_formatting_preserves_crlf() {
        let (service, _socket) = LspService::new(SnapperLsp::new);
        let server = service.inner();
        let uri = Url::parse("file:///crlf.md").expect("uri");
        let text = "One. Two.\r\nThree. Four.\r\n";
        server
            .did_open(DidOpenTextDocumentParams {
                text_document: TextDocumentItem::new(
                    uri.clone(),
                    "markdown".to_string(),
                    1,
                    text.to_string(),
                ),
            })
            .await;

        let edits = server
            .range_formatting(DocumentRangeFormattingParams {
                text_document: TextDocumentIdentifier::new(uri),
                range: Range {
                    start: Position::new(0, 0),
                    end: Position::new(0, 9),
                },
                options: FormattingOptions::default(),
                work_done_progress_params: WorkDoneProgressParams::default(),
            })
            .await
            .expect("range_formatting")
            .expect("expected edit");
        assert_eq!(edits[0].new_text, "One.\r\nTwo.");
        assert_eq!(
            apply_text_edits(text, &edits),
            "One.\r\nTwo.\r\nThree. Four.\r\n"
        );
    }
}
