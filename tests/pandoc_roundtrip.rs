//! Parse region text back with pandoc and compare the trees.
//!
//! Spaces and soft line breaks compare equal, and so does a heading id pandoc
//! would have generated. The other differences Markdown cannot avoid are
//! recorded by name on the pandoc module. A document that differs for a
//! reason that is not one of those is a failure. The documents live in the
//! repository, so the check does not use the network.

#![cfg(feature = "pandoc")]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use snapper_fmt::parser::Region;
use snapper_fmt::parser::pandoc::regions_from_pandoc_json;

struct Report {
    unexplained: Vec<String>,
    reasons: BTreeSet<&'static str>,
}

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pandoc_ast")
}

fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pandoc_roundtrip")
}

fn join_regions(regions: &[Region]) -> String {
    let mut out = String::new();
    for region in regions {
        match region {
            Region::Prose(text) | Region::Structure(text) | Region::BlankLines(text) => {
                out.push_str(text);
            }
            Region::Code {
                header,
                body,
                footer,
                ..
            } => {
                out.push_str(header);
                out.push_str(body);
                out.push_str(footer);
            }
        }
    }
    out
}

fn pandoc_json(reader: &str, source: &str) -> Result<String, String> {
    let output = Command::new("pandoc")
        .args(["--sandbox", "-f", reader, "-t", "json"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child.stdin.take().unwrap().write_all(source.as_bytes())?;
            child.wait_with_output()
        })
        .map_err(|err| err.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "pandoc -f {reader} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout).map_err(|err| err.to_string())
}

fn prepare(value: &mut Value) -> BTreeSet<&'static str> {
    let mut reasons = BTreeSet::new();
    soften(value);
    split_plain_spaces(value);
    if hoist_id_class(value) {
        reasons.insert("duplicate_id");
    }
    let mut used = BTreeSet::new();
    clear_generated_ids(value, &mut used);
    reasons
}

/// A space inside one `Str` and a `Space` between `Str`s are the same word break.
fn split_plain_spaces(value: &mut Value) {
    match value {
        Value::Array(items) => {
            let mut next = Vec::new();
            for mut item in items.drain(..) {
                if let Some(text) = item
                    .as_object()
                    .filter(|map| map.get("t").and_then(Value::as_str) == Some("Str"))
                    .and_then(|map| map.get("c"))
                    .and_then(Value::as_str)
                    .filter(|text| text.contains(' '))
                    .map(str::to_string)
                {
                    let mut parts = text.split(' ').peekable();
                    while let Some(part) = parts.next() {
                        if !part.is_empty() {
                            next.push(json!({"t": "Str", "c": part}));
                        }
                        if parts.peek().is_some() {
                            next.push(json!({"t": "Space"}));
                        }
                    }
                    continue;
                }
                split_plain_spaces(&mut item);
                next.push(item);
            }
            collapse_space_runs(&mut next);
            *items = next;
        }
        Value::Object(map) => {
            for child in map.values_mut() {
                split_plain_spaces(child);
            }
        }
        _ => {}
    }
}

fn collapse_space_runs(items: &mut Vec<Value>) {
    let mut collapsed = Vec::new();
    let mut previous_space = false;
    for item in items.drain(..) {
        let space = item.get("t").and_then(Value::as_str) == Some("Space");
        if space && previous_space {
            continue;
        }
        previous_space = space;
        collapsed.push(item);
    }
    *items = collapsed;
}

/// Markdown reads a key named `id` as the identifier and a key named `class` as a class.
fn hoist_id_class(value: &mut Value) -> bool {
    let mut changed = false;
    let kind = value.get("t").and_then(Value::as_str).map(str::to_string);
    if let Some(kind) = kind {
        let index = match kind.as_str() {
            "Div" | "Span" | "Code" | "CodeBlock" | "Link" | "Image" | "Table" | "Figure" => {
                Some(0)
            }
            "Header" => Some(1),
            _ => None,
        };
        if let Some(index) = index
            && let Some(attr) = value
                .get_mut("c")
                .and_then(Value::as_array_mut)
                .and_then(|parts| parts.get_mut(index))
            && rewrite_attr(attr)
        {
            changed = true;
        }
    }
    match value {
        Value::Array(items) => {
            for item in items {
                if hoist_id_class(item) {
                    changed = true;
                }
            }
        }
        Value::Object(map) => {
            for child in map.values_mut() {
                if hoist_id_class(child) {
                    changed = true;
                }
            }
        }
        _ => {}
    }
    changed
}

fn rewrite_attr(attr: &mut Value) -> bool {
    let Some(parts) = attr.as_array() else {
        return false;
    };
    if parts.len() != 3 {
        return false;
    }
    let id_empty = parts[0].as_str() == Some("");
    let Some(pairs) = parts[2].as_array() else {
        return false;
    };
    let pairs = pairs.clone();
    let mut kept = Vec::new();
    let mut classes = Vec::new();
    let mut id = None;
    let mut dropped_duplicate = false;
    for pair in &pairs {
        let Some(pair) = pair.as_array() else {
            kept.push(pair.clone());
            continue;
        };
        if pair.len() != 2 {
            kept.push(json!(pair));
            continue;
        }
        let key = pair[0].as_str().unwrap_or("");
        let value = pair[1].as_str().unwrap_or("");
        if key == "id" && !value.is_empty() {
            if id_empty {
                id = Some(value.to_string());
            } else {
                dropped_duplicate = true;
            }
        } else if key == "class" && !value.is_empty() {
            classes.push(json!(value));
        } else {
            kept.push(json!([pair[0].clone(), pair[1].clone()]));
        }
    }
    let Some(parts) = attr.as_array_mut() else {
        return false;
    };
    if let Some(id) = id {
        parts[0] = json!(id);
    }
    if let Some(existing) = parts[1].as_array_mut() {
        existing.extend(classes);
    }
    parts[2] = json!(kept);
    dropped_duplicate
}

fn soften(value: &mut Value) {
    match value {
        Value::Array(items) => {
            for item in items.iter_mut() {
                if item.get("t").and_then(Value::as_str) == Some("SoftBreak") {
                    *item = json!({"t": "Space"});
                } else {
                    soften(item);
                }
            }
        }
        Value::Object(map) => {
            for child in map.values_mut() {
                soften(child);
            }
        }
        _ => {}
    }
}

fn clear_generated_ids(value: &mut Value, used: &mut BTreeSet<String>) {
    let generated = header_generated_id(value, used);
    match value {
        Value::Array(items) => {
            for item in items {
                clear_generated_ids(item, used);
            }
        }
        Value::Object(map) => {
            if generated
                && let Some(id) = map
                    .get_mut("c")
                    .and_then(Value::as_array_mut)
                    .and_then(|parts| parts.get_mut(1))
                    .and_then(Value::as_array_mut)
                    .and_then(|attr| attr.first_mut())
            {
                *id = json!("");
            }
            for child in map.values_mut() {
                clear_generated_ids(child, used);
            }
        }
        _ => {}
    }
}

fn header_generated_id(value: &Value, used: &mut BTreeSet<String>) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    if map.get("t").and_then(Value::as_str) != Some("Header") {
        return false;
    }
    let Some(parts) = map.get("c").and_then(Value::as_array) else {
        return false;
    };
    if parts.len() != 3 {
        return false;
    }
    let Some(id) = parts
        .get(1)
        .and_then(Value::as_array)
        .and_then(|attr| attr.first())
        .and_then(Value::as_str)
    else {
        return false;
    };
    let text = stringify_inlines(parts.get(2).unwrap_or(&Value::Null));
    let auto = unique_ident(&text, used);
    id.is_empty() || id == auto
}

fn stringify_inlines(value: &Value) -> String {
    let mut out = String::new();
    stringify_into(value, &mut out);
    out
}

fn stringify_into(value: &Value, out: &mut String) {
    let Some(map) = value.as_object() else {
        if let Some(items) = value.as_array() {
            for item in items {
                stringify_into(item, out);
            }
        }
        return;
    };
    match map.get("t").and_then(Value::as_str) {
        Some("Str") => {
            if let Some(text) = map.get("c").and_then(Value::as_str) {
                out.push_str(text);
            }
        }
        Some("Space" | "SoftBreak" | "LineBreak") => out.push(' '),
        Some("Code" | "Math") => {
            if let Some(text) = map
                .get("c")
                .and_then(Value::as_array)
                .and_then(|parts| parts.get(1))
                .and_then(Value::as_str)
            {
                out.push_str(text);
            }
        }
        Some("Note") => {}
        Some(_) => {
            if let Some(content) = map.get("c") {
                stringify_into(content, out);
            }
        }
        None => {
            if let Some(content) = map.get("c") {
                stringify_into(content, out);
            }
        }
    }
}

fn identifier(text: &str) -> String {
    let filtered: String = text
        .chars()
        .filter(|ch| ch.is_alphanumeric() || ch.is_whitespace() || matches!(*ch, '_' | '-' | '.'))
        .flat_map(char::to_lowercase)
        .collect();
    let mut words = filtered.split_whitespace().filter(|word| !word.is_empty());
    let mut id = String::new();
    for word in words.by_ref() {
        let rest = word.trim_start_matches(|ch: char| !ch.is_alphabetic());
        if rest.is_empty() {
            continue;
        }
        id.push_str(rest);
        break;
    }
    for word in words {
        if !id.is_empty() {
            id.push('-');
        }
        id.push_str(word);
    }
    id
}

fn unique_ident(text: &str, used: &mut BTreeSet<String>) -> String {
    let base = {
        let id = identifier(text);
        if id.is_empty() {
            "section".to_string()
        } else {
            id
        }
    };
    if used.insert(base.clone()) {
        return base;
    }
    for number in 1..60_000 {
        let candidate = format!("{base}-{number}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    base
}

fn compare(left: &Value, right: &Value) -> Report {
    let mut left = left.clone();
    let mut right = right.clone();
    let mut report = Report {
        unexplained: Vec::new(),
        reasons: BTreeSet::new(),
    };
    report.reasons.extend(prepare(&mut left));
    report.reasons.extend(prepare(&mut right));
    walk(&left, &right, "$", &mut report);
    report
}

fn identical(left: &Value, right: &Value) -> bool {
    let mut left = left.clone();
    let mut right = right.clone();
    prepare(&mut left);
    prepare(&mut right);
    left == right
}

fn walk_table(
    left: &serde_json::Map<String, Value>,
    right: &serde_json::Map<String, Value>,
    path: &str,
    report: &mut Report,
) {
    let Some(left_c) = left.get("c").and_then(Value::as_array) else {
        push(report, path, &Value::Null, &Value::Null);
        return;
    };
    let Some(right_c) = right.get("c").and_then(Value::as_array) else {
        push(report, path, &Value::Null, &Value::Null);
        return;
    };
    if left_c.first() != right_c.first() {
        // A pipe table has no place for an identifier or a column width.
        report.reasons.insert("table_attr");
    }
    let end = left_c.len().min(right_c.len());
    if left_c.len() != right_c.len() {
        push(
            report,
            &format!("{path}.len"),
            &json!(left_c.len()),
            &json!(right_c.len()),
        );
    }
    for index in 1..end {
        walk(
            &left_c[index],
            &right_c[index],
            &format!("{path}[{index}]"),
            report,
        );
    }
}

fn walk(left: &Value, right: &Value, path: &str, report: &mut Report) {
    if report.unexplained.len() >= 8 || left == right {
        return;
    }
    if is_col_width(left) && is_col_width(right) {
        report.reasons.insert("col_width");
        return;
    }
    match (left, right) {
        (Value::Object(a), Value::Object(b)) => walk_object(a, b, path, report),
        (Value::Array(a), Value::Array(b)) => walk_array(a, b, path, report),
        _ => push(report, path, left, right),
    }
}

fn is_html_comment(value: &Value, kind: &str) -> bool {
    let Some(parts) = value
        .as_object()
        .filter(|map| map.get("t").and_then(Value::as_str) == Some(kind))
        .and_then(|map| map.get("c"))
        .and_then(Value::as_array)
    else {
        return false;
    };
    parts.first().and_then(Value::as_str) == Some("html")
        && parts
            .get(1)
            .and_then(Value::as_str)
            .is_some_and(|text| text.trim() == "<!-- -->")
}

/// Two lists of one kind need a raw HTML comment between them, or they become one list.
fn is_list_separator(value: &Value) -> bool {
    is_html_comment(value, "RawBlock")
}

/// Two code spans cannot sit against each other. The comment keeps their fences apart.
fn is_code_separator(value: &Value) -> bool {
    is_html_comment(value, "RawInline")
}

fn walk_array(left: &[Value], right: &[Value], path: &str, report: &mut Report) {
    let mut left_index = 0;
    let mut right_index = 0;
    while left_index < left.len() && right_index < right.len() {
        if report.unexplained.len() >= 8 {
            return;
        }
        if let Some(taken) = author_prefix_split(&left[left_index], &right[right_index..], report) {
            left_index += 1;
            right_index += taken;
            continue;
        }
        if is_list_separator(&right[right_index]) && !is_list_separator(&left[left_index]) {
            report.reasons.insert("list_separator");
            right_index += 1;
            continue;
        }
        if is_code_separator(&right[right_index]) && !is_code_separator(&left[left_index]) {
            report.reasons.insert("code_separator");
            right_index += 1;
            continue;
        }
        walk(
            &left[left_index],
            &right[right_index],
            &format!("{path}[{left_index}]"),
            report,
        );
        left_index += 1;
        right_index += 1;
    }
    while right_index < right.len() && is_list_separator(&right[right_index]) {
        report.reasons.insert("list_separator");
        right_index += 1;
    }
    if left_index != left.len() || right_index != right.len() {
        push(
            report,
            &format!("{path}.len"),
            &json!(left.len()),
            &json!(right.len()),
        );
    }
}

/// `see @id [5]` is a word plus a citation. The prefix cannot stay inside an author-in-text cite.
fn author_prefix_split(left: &Value, right: &[Value], report: &mut Report) -> Option<usize> {
    let left_map = left.as_object()?;
    if left_map.get("t").and_then(Value::as_str) != Some("Cite") {
        return None;
    }
    let left_c = left_map.get("c").and_then(Value::as_array)?;
    if left_c.len() != 2 {
        return None;
    }
    let left_cites = left_c[0].as_array()?;
    if left_cites.len() != 1 {
        return None;
    }
    let record = left_cites[0].as_object()?;
    if record
        .get("citationMode")
        .and_then(|mode| mode.get("t"))
        .and_then(Value::as_str)
        != Some("AuthorInText")
    {
        return None;
    }
    let prefix = record.get("citationPrefix").and_then(Value::as_array)?;
    if prefix.is_empty() || right.len() < prefix.len() + 2 {
        return None;
    }
    if prefix
        .iter()
        .enumerate()
        .any(|(index, item)| item != &right[index])
    {
        return None;
    }
    let gap = prefix.len();
    if right[gap].get("t").and_then(Value::as_str) != Some("Space") {
        return None;
    }
    let right_cite = right[gap + 1].as_object()?;
    if right_cite.get("t").and_then(Value::as_str) != Some("Cite") {
        return None;
    }
    let right_c = right_cite.get("c").and_then(Value::as_array)?;
    if right_c.len() != 2 {
        return None;
    }
    let right_cites = right_c[0].as_array()?;
    if right_cites.len() != 1 {
        return None;
    }
    let right_prefix = right_cites[0]
        .get("citationPrefix")
        .and_then(Value::as_array)?;
    if !right_prefix.is_empty() {
        return None;
    }
    let mut cleared = left_cites[0].clone();
    let cleared_map = cleared.as_object_mut()?;
    cleared_map.insert("citationPrefix".into(), json!([]));
    report.reasons.insert("cite_author_prefix");
    cite_record(&cleared, &right_cites[0], "$.cite", report);
    if left_c[1] != right_c[1] {
        report.reasons.insert("cite_fallback");
    }
    Some(gap + 2)
}

fn walk_object(
    left: &serde_json::Map<String, Value>,
    right: &serde_json::Map<String, Value>,
    path: &str,
    report: &mut Report,
) {
    let left_type = left.get("t").and_then(Value::as_str);
    let right_type = right.get("t").and_then(Value::as_str);
    if is_plain_or_para(left_type) && is_plain_or_para(right_type) {
        if empty_para(left.get("c"), right.get("c")) {
            report.reasons.insert("empty_para");
            return;
        }
        if left_type != right_type {
            report.reasons.insert("plain_para");
            walk(
                left.get("c").unwrap_or(&Value::Null),
                right.get("c").unwrap_or(&Value::Null),
                &format!("{path}.c"),
                report,
            );
            return;
        }
    }
    if left_type == Some("OrderedList") && right_type == Some("OrderedList") {
        walk_ordered(left, right, path, report);
        return;
    }
    if left_type == Some("Table") && right_type == Some("Table") {
        walk_table(left, right, path, report);
        return;
    }
    if left_type == Some("Figure") && right_type == Some("Figure") {
        walk_figure(left, right, path, report);
        return;
    }
    if figure_without_image(left_type, left, right_type, right, path, report)
        || figure_without_image(right_type, right, left_type, left, path, report)
    {
        return;
    }
    if matches!(left_type, Some("Link" | "Image")) && left_type == right_type {
        walk_link(left, right, path, report);
        return;
    }
    if left_type == Some("Cite") && right_type == Some("Cite") {
        walk_cite(left, right, path, report);
        return;
    }
    if left_type == Some("RawInline") && right_type == Some("RawInline") {
        walk_raw_inline(left, right, path, report);
        return;
    }
    if left_type == Some("Code") && right_type == Some("Code") {
        walk_code(left, right, path, report);
        return;
    }
    if left_type == Some("Math") && right_type == Some("Math") {
        walk_math(left, right, path, report);
        return;
    }
    if meta_string_equivalent(left, right, report) {
        return;
    }
    if empty_math_equivalent(left, right, report) {
        return;
    }
    let mut keys: BTreeSet<&String> = left.keys().collect();
    keys.extend(right.keys());
    for key in keys {
        let next = format!("{path}.{key}");
        match (left.get(key), right.get(key)) {
            (Some(a), Some(b)) => walk(a, b, &next, report),
            (Some(a), None) => push(report, &next, a, &Value::Null),
            (None, Some(b)) => push(report, &next, &Value::Null, b),
            (None, None) => {}
        }
    }
}

fn walk_ordered(
    left: &serde_json::Map<String, Value>,
    right: &serde_json::Map<String, Value>,
    path: &str,
    report: &mut Report,
) {
    let Some((left_attrs, left_items)) = list_parts(left.get("c")) else {
        push(report, path, &Value::Null, &Value::Null);
        return;
    };
    let Some((right_attrs, right_items)) = list_parts(right.get("c")) else {
        push(report, path, &Value::Null, &Value::Null);
        return;
    };
    walk_list_attrs(left_attrs, right_attrs, path, report);
    walk(left_items, right_items, &format!("{path}.items"), report);
}

fn list_parts(value: Option<&Value>) -> Option<(&Value, &Value)> {
    let parts = value?.as_array()?;
    if parts.len() != 2 {
        return None;
    }
    Some((&parts[0], &parts[1]))
}

fn walk_list_attrs(left: &Value, right: &Value, path: &str, report: &mut Report) {
    let Some(left) = left.as_array() else {
        push(report, path, left, right);
        return;
    };
    let Some(right) = right.as_array() else {
        push(report, path, &json!(left), right);
        return;
    };
    if left.len() != 3 || right.len() != 3 {
        push(report, path, &json!(left), &json!(right));
        return;
    }
    let left_style = node_type(&left[1]);
    let right_style = node_type(&right[1]);
    if left_style != right_style {
        let default_decimal = (left_style == "DefaultStyle" && right_style == "Decimal")
            || (right_style == "DefaultStyle" && left_style == "Decimal");
        if default_decimal {
            report.reasons.insert("list_default_style");
        } else {
            push(report, &format!("{path}.style"), &left[1], &right[1]);
        }
    }
    let left_delim = node_type(&left[2]);
    let right_delim = node_type(&right[2]);
    if left_delim != right_delim {
        let default_period = (left_delim == "DefaultDelim" && right_delim == "Period")
            || (right_delim == "DefaultDelim" && left_delim == "Period");
        if default_period {
            report.reasons.insert("list_default_delim");
        } else {
            push(report, &format!("{path}.delim"), &left[2], &right[2]);
        }
    }
    let example = left_style == "Example" && right_style == "Example";
    if left[0] != right[0] {
        if example {
            report.reasons.insert("example_start");
        } else {
            push(report, &format!("{path}.start"), &left[0], &right[0]);
        }
    }
}

fn walk_figure(
    left: &serde_json::Map<String, Value>,
    right: &serde_json::Map<String, Value>,
    path: &str,
    report: &mut Report,
) {
    let Some(left_c) = left.get("c").and_then(Value::as_array) else {
        push(report, path, &Value::Null, &Value::Null);
        return;
    };
    let Some(right_c) = right.get("c").and_then(Value::as_array) else {
        push(report, path, &Value::Null, &Value::Null);
        return;
    };
    if left_c.len() != 3 || right_c.len() != 3 {
        push(report, path, &json!(left_c.len()), &json!(right_c.len()));
        return;
    }
    let left_image = figure_image(&left_c[2]);
    let right_image = figure_image(&right_c[2]);
    match (left_image, right_image) {
        (Some(left_image), Some(right_image)) => {
            if !figure_attrs_match(
                left_c[0].as_array(),
                left_image.0,
                right_c[0].as_array(),
                right_image.0,
            ) {
                push(report, &format!("{path}.attr"), &left_c[0], &right_c[0]);
            } else if left_c[0] != right_c[0] || left_image.0 != right_image.0 {
                report.reasons.insert("figure_attr");
            }
            walk_caption(&left_c[1], &right_c[1], left_image.1, path, report);
            if left_image.1 != right_image.1 {
                let caption = long_caption_inlines(&right_c[1]);
                if right_image.1 == &caption || *right_image.1 == long_caption_inlines(&left_c[1]) {
                    report.reasons.insert("figure_alt");
                } else {
                    push(report, &format!("{path}.alt"), left_image.1, right_image.1);
                }
            }
            if left_image.2 != right_image.2 {
                push(
                    report,
                    &format!("{path}.target"),
                    left_image.2,
                    right_image.2,
                );
            }
        }
        _ => {
            walk(&left_c[0], &right_c[0], &format!("{path}.attr"), report);
            walk(&left_c[1], &right_c[1], &format!("{path}.caption"), report);
            walk(&left_c[2], &right_c[2], &format!("{path}.content"), report);
        }
    }
}

fn walk_caption(left: &Value, right: &Value, left_alt: &Value, path: &str, report: &mut Report) {
    let Some(left_parts) = left.as_array() else {
        push(report, path, left, right);
        return;
    };
    let Some(right_parts) = right.as_array() else {
        push(report, path, left, right);
        return;
    };
    if left_parts.len() != 2 || right_parts.len() != 2 {
        push(report, path, left, right);
        return;
    }
    if left_parts[0] != right_parts[0] {
        report.reasons.insert("short_caption");
    }
    if left_parts[1] == right_parts[1] {
        return;
    }
    let left_inlines = long_caption_inlines(left);
    if left_inlines.as_array().is_some_and(Vec::is_empty)
        && long_caption_inlines(right) == *left_alt
    {
        report.reasons.insert("figure_caption_from_alt");
        return;
    }
    walk(
        &left_parts[1],
        &right_parts[1],
        &format!("{path}.caption"),
        report,
    );
}

/// `(attr, alt, target)` of the one image in a figure.
fn figure_image(content: &Value) -> Option<(&Value, &Value, &Value)> {
    let blocks = content.as_array()?;
    if blocks.len() != 1 {
        return None;
    }
    let inlines = blocks[0].get("c")?.as_array()?;
    let mut image = None;
    for inline in inlines {
        match inline.get("t").and_then(Value::as_str) {
            Some("Space" | "SoftBreak" | "LineBreak") => {}
            Some("Image") => {
                if image.is_some() {
                    return None;
                }
                let parts = inline.get("c")?.as_array()?;
                if parts.len() != 3 {
                    return None;
                }
                image = Some((&parts[0], &parts[1], &parts[2]));
            }
            _ => return None,
        }
    }
    image
}

fn long_caption_inlines(caption: &Value) -> Value {
    let mut inlines = Vec::new();
    let Some(parts) = caption.as_array() else {
        return Value::Array(inlines);
    };
    if parts.len() != 2 {
        return Value::Array(inlines);
    }
    let Some(blocks) = parts[1].as_array() else {
        return Value::Array(inlines);
    };
    for block in blocks {
        let Some(kind) = block.get("t").and_then(Value::as_str) else {
            continue;
        };
        if kind != "Plain" && kind != "Para" {
            continue;
        }
        let Some(block_inlines) = block.get("c").and_then(Value::as_array) else {
            continue;
        };
        if !inlines.is_empty() {
            inlines.push(json!({"t": "Space"}));
        }
        inlines.extend(block_inlines.iter().cloned());
    }
    Value::Array(inlines)
}

fn figure_attrs_match(
    left_figure: Option<&Vec<Value>>,
    left_image: &Value,
    right_figure: Option<&Vec<Value>>,
    right_image: &Value,
) -> bool {
    let Some(left_image) = left_image.as_array() else {
        return false;
    };
    let Some(right_image) = right_image.as_array() else {
        return false;
    };
    let Some(left_figure) = left_figure else {
        return false;
    };
    let Some(right_figure) = right_figure else {
        return false;
    };
    norm_attr(left_figure, left_image) == norm_attr(right_figure, right_image)
}

type FigureAttr = (String, BTreeSet<String>, BTreeSet<(String, String)>);

fn norm_attr(figure: &[Value], image: &[Value]) -> Option<FigureAttr> {
    if figure.len() != 3 || image.len() != 3 {
        return None;
    }
    let figure_id = figure[0].as_str().unwrap_or("");
    let image_id = image[0].as_str().unwrap_or("");
    let id = if figure_id.is_empty() {
        image_id.to_string()
    } else {
        figure_id.to_string()
    };
    let mut classes = BTreeSet::new();
    for class in figure
        .get(1)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .chain(image.get(1).and_then(Value::as_array).into_iter().flatten())
    {
        if let Some(class) = class.as_str() {
            classes.insert(class.to_string());
        }
    }
    let mut pairs = BTreeSet::new();
    for attr in [figure, image] {
        let Some(kvs) = attr.get(2).and_then(Value::as_array) else {
            continue;
        };
        for pair in kvs {
            let Some(pair) = pair.as_array() else {
                continue;
            };
            if pair.len() != 2 {
                continue;
            }
            let key = pair[0].as_str().unwrap_or("").to_string();
            let value = pair[1].as_str().unwrap_or("").to_string();
            if key == "class" && !value.is_empty() {
                classes.insert(value);
            } else {
                pairs.insert((key, value));
            }
        }
    }
    Some((id, classes, pairs))
}

fn figure_without_image(
    figure_type: Option<&str>,
    figure: &serde_json::Map<String, Value>,
    div_type: Option<&str>,
    div: &serde_json::Map<String, Value>,
    path: &str,
    report: &mut Report,
) -> bool {
    if figure_type != Some("Figure") || div_type != Some("Div") {
        return false;
    }
    let Some(figure_c) = figure.get("c").and_then(Value::as_array) else {
        return false;
    };
    let Some(div_c) = div.get("c").and_then(Value::as_array) else {
        return false;
    };
    if figure_c.len() != 3 || div_c.len() != 2 || figure_image(&figure_c[2]).is_some() {
        return false;
    }
    report.reasons.insert("figure_without_image");
    walk(&figure_c[0], &div_c[0], &format!("{path}.attr"), report);
    let mut body = Vec::new();
    if let Some(blocks) = figure_c[1]
        .as_array()
        .and_then(|caption| caption.get(1))
        .and_then(Value::as_array)
    {
        body.extend(blocks.iter().cloned());
    }
    if let Some(content) = figure_c[2].as_array() {
        body.extend(content.iter().cloned());
    }
    walk(
        &Value::Array(body),
        &div_c[1],
        &format!("{path}.body"),
        report,
    );
    true
}

fn walk_link(
    left: &serde_json::Map<String, Value>,
    right: &serde_json::Map<String, Value>,
    path: &str,
    report: &mut Report,
) {
    let Some(left_c) = left.get("c").and_then(Value::as_array) else {
        push(report, path, &Value::Null, &Value::Null);
        return;
    };
    let Some(right_c) = right.get("c").and_then(Value::as_array) else {
        push(report, path, &Value::Null, &Value::Null);
        return;
    };
    if left_c.len() != 3 || right_c.len() != 3 {
        push(report, path, &json!(left_c), &json!(right_c));
        return;
    }
    walk(&left_c[0], &right_c[0], &format!("{path}.attr"), report);
    walk(&left_c[1], &right_c[1], &format!("{path}.label"), report);
    let left_target = left_c[2].as_array();
    let right_target = right_c[2].as_array();
    let (Some(left_target), Some(right_target)) = (left_target, right_target) else {
        push(report, &format!("{path}.target"), &left_c[2], &right_c[2]);
        return;
    };
    if left_target.len() != 2 || right_target.len() != 2 {
        push(report, &format!("{path}.target"), &left_c[2], &right_c[2]);
        return;
    }
    let left_url = left_target[0].as_str().unwrap_or("");
    let right_url = right_target[0].as_str().unwrap_or("");
    if percent_decode(left_url) != percent_decode(right_url) {
        push(
            report,
            &format!("{path}.url"),
            &left_target[0],
            &right_target[0],
        );
    } else if left_url != right_url {
        report.reasons.insert("url_encoding");
    }
    if left_target[1] != right_target[1] {
        push(
            report,
            &format!("{path}.title"),
            &left_target[1],
            &right_target[1],
        );
    }
}

fn walk_cite(
    left: &serde_json::Map<String, Value>,
    right: &serde_json::Map<String, Value>,
    path: &str,
    report: &mut Report,
) {
    let Some(left_c) = left.get("c").and_then(Value::as_array) else {
        push(report, path, &Value::Null, &Value::Null);
        return;
    };
    let Some(right_c) = right.get("c").and_then(Value::as_array) else {
        push(report, path, &Value::Null, &Value::Null);
        return;
    };
    if left_c.len() != 2 || right_c.len() != 2 {
        push(report, path, &json!(left_c), &json!(right_c));
        return;
    }
    let left_cites = left_c[0].as_array();
    let right_cites = right_c[0].as_array();
    let (Some(left_cites), Some(right_cites)) = (left_cites, right_cites) else {
        push(report, path, &left_c[0], &right_c[0]);
        return;
    };
    if left_cites.len() != right_cites.len() {
        push(
            report,
            &format!("{path}.len"),
            &json!(left_cites.len()),
            &json!(right_cites.len()),
        );
    }
    let mut records_match = left_cites.len() == right_cites.len();
    for (index, (left_cite, right_cite)) in left_cites.iter().zip(right_cites.iter()).enumerate() {
        if !cite_record(left_cite, right_cite, &format!("{path}[{index}]"), report) {
            records_match = false;
        }
    }
    if records_match && left_c[1] != right_c[1] {
        report.reasons.insert("cite_fallback");
    }
}

fn cite_record(left: &Value, right: &Value, path: &str, report: &mut Report) -> bool {
    let Some(left) = left.as_object() else {
        push(report, path, left, right);
        return false;
    };
    let Some(right) = right.as_object() else {
        push(report, path, &json!(left), right);
        return false;
    };
    let mut ok = true;
    if left.get("citationId") != right.get("citationId") {
        push(
            report,
            &format!("{path}.id"),
            left.get("citationId").unwrap_or(&Value::Null),
            right.get("citationId").unwrap_or(&Value::Null),
        );
        ok = false;
    }
    if left.get("citationMode") != right.get("citationMode") {
        push(
            report,
            &format!("{path}.mode"),
            left.get("citationMode").unwrap_or(&Value::Null),
            right.get("citationMode").unwrap_or(&Value::Null),
        );
        ok = false;
    }
    let before = report.unexplained.len();
    walk(
        left.get("citationPrefix").unwrap_or(&Value::Null),
        right.get("citationPrefix").unwrap_or(&Value::Null),
        &format!("{path}.prefix"),
        report,
    );
    let left_suffix = left.get("citationSuffix").unwrap_or(&Value::Null);
    let right_suffix = right.get("citationSuffix").unwrap_or(&Value::Null);
    if left_suffix != right_suffix {
        let left_stripped = strip_one_space(left_suffix);
        let right_stripped = strip_one_space(right_suffix);
        if &left_stripped == right_suffix
            || &right_stripped == left_suffix
            || left_stripped == right_stripped
        {
            report.reasons.insert("cite_suffix_space");
        } else {
            walk(
                &left_stripped,
                &right_stripped,
                &format!("{path}.suffix"),
                report,
            );
        }
    }
    if report.unexplained.len() != before {
        ok = false;
    }
    if left.get("citationNoteNum") != right.get("citationNoteNum") {
        report.reasons.insert("cite_note");
    }
    if left.get("citationHash") != right.get("citationHash") {
        report.reasons.insert("cite_hash");
    }
    ok
}

fn strip_one_space(value: &Value) -> Value {
    let Some(items) = value.as_array() else {
        return value.clone();
    };
    if items
        .first()
        .and_then(|item| item.get("t"))
        .and_then(Value::as_str)
        == Some("Space")
    {
        Value::Array(items.iter().skip(1).cloned().collect())
    } else {
        value.clone()
    }
}

fn walk_raw_inline(
    left: &serde_json::Map<String, Value>,
    right: &serde_json::Map<String, Value>,
    path: &str,
    report: &mut Report,
) {
    let Some(left_c) = left.get("c").and_then(Value::as_array) else {
        push(report, path, &Value::Null, &Value::Null);
        return;
    };
    let Some(right_c) = right.get("c").and_then(Value::as_array) else {
        push(report, path, &Value::Null, &Value::Null);
        return;
    };
    if left_c.len() != 2 || right_c.len() != 2 || left_c[0] != right_c[0] {
        push(report, path, &json!(left_c), &json!(right_c));
        return;
    }
    let left_text = left_c[1].as_str().unwrap_or("");
    let right_text = right_c[1].as_str().unwrap_or("");
    if left_text == right_text {
        return;
    }
    if squash_space(left_text) == squash_space(right_text) {
        report.reasons.insert("raw_whitespace");
    } else {
        push(report, path, &left_c[1], &right_c[1]);
    }
}

fn walk_math(
    left: &serde_json::Map<String, Value>,
    right: &serde_json::Map<String, Value>,
    path: &str,
    report: &mut Report,
) {
    let Some(left_c) = left.get("c").and_then(Value::as_array) else {
        push(report, path, &Value::Null, &Value::Null);
        return;
    };
    let Some(right_c) = right.get("c").and_then(Value::as_array) else {
        push(report, path, &Value::Null, &Value::Null);
        return;
    };
    if left_c.len() != 2 || right_c.len() != 2 || left_c[0] != right_c[0] {
        push(report, path, &json!(left_c), &json!(right_c));
        return;
    }
    let left_text = left_c[1].as_str().unwrap_or("");
    let right_text = right_c[1].as_str().unwrap_or("");
    if left_text == right_text {
        return;
    }
    if (left_text.contains('\n') || right_text.contains('\n'))
        && squash_space(left_text) == squash_space(right_text)
    {
        report.reasons.insert("math_newline");
    } else {
        push(report, &format!("{path}.body"), &left_c[1], &right_c[1]);
    }
}

fn walk_code(
    left: &serde_json::Map<String, Value>,
    right: &serde_json::Map<String, Value>,
    path: &str,
    report: &mut Report,
) {
    let Some(left_c) = left.get("c").and_then(Value::as_array) else {
        push(report, path, &Value::Null, &Value::Null);
        return;
    };
    let Some(right_c) = right.get("c").and_then(Value::as_array) else {
        push(report, path, &Value::Null, &Value::Null);
        return;
    };
    if left_c.len() != 2 || right_c.len() != 2 {
        push(report, path, &json!(left_c), &json!(right_c));
        return;
    }
    walk(&left_c[0], &right_c[0], &format!("{path}.attr"), report);
    let left_text = left_c[1].as_str().unwrap_or("");
    let right_text = right_c[1].as_str().unwrap_or("");
    if left_text == right_text {
        return;
    }
    if (left_text.contains('\n') || right_text.contains('\n'))
        && squash_space(left_text) == squash_space(right_text)
    {
        report.reasons.insert("code_newline");
    } else {
        push(report, &format!("{path}.text"), &left_c[1], &right_c[1]);
    }
}

fn meta_string_equivalent(
    left: &serde_json::Map<String, Value>,
    right: &serde_json::Map<String, Value>,
    report: &mut Report,
) -> bool {
    let pair = (
        left.get("t").and_then(Value::as_str),
        right.get("t").and_then(Value::as_str),
    );
    let (string, inlines) = match pair {
        (Some("MetaString"), Some("MetaInlines")) => (left, right),
        (Some("MetaInlines"), Some("MetaString")) => (right, left),
        _ => return false,
    };
    if meta_chars(string) == meta_chars(inlines) {
        report.reasons.insert("meta_string");
        true
    } else {
        false
    }
}

fn meta_chars(value: &serde_json::Map<String, Value>) -> String {
    match value.get("t").and_then(Value::as_str) {
        Some("MetaString") => value
            .get("c")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        Some("MetaInlines") => stringify_inlines(value.get("c").unwrap_or(&Value::Null)),
        _ => String::new(),
    }
}

fn empty_math_equivalent(
    left: &serde_json::Map<String, Value>,
    right: &serde_json::Map<String, Value>,
    report: &mut Report,
) -> bool {
    if is_empty_inline_math(left) && is_dollar_pair(right)
        || is_empty_inline_math(right) && is_dollar_pair(left)
    {
        report.reasons.insert("empty_math");
        true
    } else {
        false
    }
}

fn is_empty_inline_math(value: &serde_json::Map<String, Value>) -> bool {
    if value.get("t").and_then(Value::as_str) != Some("Math") {
        return false;
    }
    let Some(parts) = value.get("c").and_then(Value::as_array) else {
        return false;
    };
    parts.len() == 2
        && parts[0].get("t").and_then(Value::as_str) == Some("InlineMath")
        && parts[1].as_str() == Some("")
}

fn is_dollar_pair(value: &serde_json::Map<String, Value>) -> bool {
    value.get("t").and_then(Value::as_str) == Some("Str")
        && value.get("c").and_then(Value::as_str) == Some("$$")
}

fn squash_space(text: &str) -> String {
    let mut out = String::new();
    let mut pending = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            pending = true;
            continue;
        }
        if pending && !out.is_empty() {
            out.push(' ');
        }
        pending = false;
        out.push(ch);
    }
    out
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && bytes[index + 1].is_ascii_hexdigit()
            && bytes[index + 2].is_ascii_hexdigit()
        {
            let value = (hex_digit(bytes[index + 1]) << 4) | hex_digit(bytes[index + 2]);
            out.push(value);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

fn hex_digit(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => 0,
    }
}

fn is_col_width(value: &Value) -> bool {
    value
        .get("t")
        .and_then(Value::as_str)
        .is_some_and(|kind| kind.starts_with("ColWidth"))
}

fn is_plain_or_para(kind: Option<&str>) -> bool {
    matches!(kind, Some("Plain" | "Para"))
}

/// An empty paragraph is written as a space entity, which reads back as a space.
fn empty_para(left: Option<&Value>, right: Option<&Value>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => {
            let left_empty = left.as_array().is_some_and(Vec::is_empty);
            let right_empty = right.as_array().is_some_and(Vec::is_empty);
            (left_empty && space_only(right) && !right_empty)
                || (right_empty && space_only(left) && !left_empty)
        }
        _ => false,
    }
}

fn space_only(value: &Value) -> bool {
    value.as_array().is_some_and(|items| {
        !items.is_empty()
            && items
                .iter()
                .all(|item| item.get("t").and_then(Value::as_str) == Some("Space"))
    })
}

fn node_type(value: &Value) -> &str {
    value.get("t").and_then(Value::as_str).unwrap_or("")
}

fn push(report: &mut Report, path: &str, left: &Value, right: &Value) {
    if report.unexplained.len() >= 8 {
        return;
    }
    report
        .unexplained
        .push(format!("{path}: {} != {}", clip(left), clip(right)));
}

fn clip(value: &Value) -> String {
    let text = value.to_string();
    if text.len() > 160 {
        format!("{}…", &text[..160])
    } else {
        text
    }
}

fn regions_of(json: &str) -> Result<Vec<Region>, String> {
    regions_from_pandoc_json(json)
}

fn strip_api_version(value: &mut Value) -> Option<Vec<u64>> {
    let map = value.as_object_mut()?;
    let ver = map.remove("pandoc-api-version")?;
    ver.as_array()?.iter().map(Value::as_u64).collect()
}

fn roundtrip_json(original: &str) -> Result<(Value, Value), String> {
    let again = pandoc_json("markdown", &join_regions(&regions_of(original)?))?;
    let mut left: Value = serde_json::from_str(original).map_err(|err| err.to_string())?;
    let mut right: Value = serde_json::from_str(&again).map_err(|err| err.to_string())?;
    // Fixtures record the pandoc-types patch version active when they were
    // generated (e.g. [1, 23, 1]), whereas newer pandoc releases emit a fourth
    // patch component (e.g. [1, 23, 1, 1] or [1, 23, 1, 2]) for the same
    // schema. Verify major.minor match and compare the document tree itself.
    let left_ver = strip_api_version(&mut left);
    let right_ver = strip_api_version(&mut right);
    match (left_ver, right_ver) {
        (Some(l), Some(r)) if l.len() >= 2 && r.len() >= 2 && l[..2] == r[..2] => {}
        (l, r) => {
            return Err(format!(
                "incompatible pandoc-api-version: fixture {l:?} vs pandoc {r:?}"
            ));
        }
    }
    Ok((left, right))
}

fn pandoc_present() -> bool {
    Command::new("pandoc").arg("--version").output().is_ok()
}

#[test]
fn fixture_regions_parse_back_to_the_same_tree() {
    if !pandoc_present() {
        eprintln!("skipping: pandoc is not on PATH");
        return;
    }
    let mut names: Vec<_> = std::fs::read_dir(fixture_dir())
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".json"))
        .collect();
    names.sort();
    let mut problems = Vec::new();
    let mut differed = Vec::new();
    for name in &names {
        let original = std::fs::read_to_string(fixture_dir().join(name)).unwrap();
        let (left, right) = roundtrip_json(&original).unwrap_or_else(|err| panic!("{name}: {err}"));
        let report = compare(&left, &right);
        if !identical(&left, &right) {
            differed.push(name.clone());
        }
        if !report.unexplained.is_empty() {
            problems.push(format!(
                "{name} ({})\n{}",
                report
                    .reasons
                    .iter()
                    .copied()
                    .collect::<Vec<_>>()
                    .join(", "),
                report.unexplained.join("\n")
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "fixture region text changed the tree:\n{}",
        problems.join("\n")
    );
    let expected = ["rich_rst.json", "rich_tex.json"];
    assert_eq!(
        differed, expected,
        "fixtures that differ should be the ones whose figure alt, list style, or paragraph kind Markdown cannot tell apart"
    );
}

#[test]
fn corpus_regions_parse_back_to_the_same_tree() {
    if !pandoc_present() {
        eprintln!("skipping: pandoc is not on PATH");
        return;
    }
    let readers = [
        ("md", "markdown"),
        ("org", "org"),
        ("rst", "rst"),
        ("tex", "latex"),
    ];
    let mut files = 0usize;
    let mut identical_count = 0usize;
    let mut explained = Vec::new();
    let mut problems = Vec::new();
    let mut by_reason: BTreeMap<&'static str, usize> = BTreeMap::new();
    for (folder, reader) in readers {
        let dir = corpus_dir().join(folder);
        let mut paths: Vec<_> = std::fs::read_dir(&dir)
            .unwrap_or_else(|err| panic!("read {}: {err}", dir.display()))
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.is_file())
            .collect();
        paths.sort();
        for path in paths {
            files += 1;
            let source = std::fs::read_to_string(&path).unwrap();
            let name = display_name(&path);
            let original = match pandoc_json(reader, &source) {
                Ok(json) => json,
                Err(err) => {
                    problems.push(format!("{name}: {err}"));
                    continue;
                }
            };
            let (left, right) = match roundtrip_json(&original) {
                Ok(pair) => pair,
                Err(err) => {
                    problems.push(format!("{name}: {err}"));
                    continue;
                }
            };
            let report = compare(&left, &right);
            if report.unexplained.is_empty() && report.reasons.is_empty() {
                identical_count += 1;
                continue;
            }
            if report.unexplained.is_empty() {
                for reason in &report.reasons {
                    *by_reason.entry(reason).or_default() += 1;
                }
                explained.push(format!(
                    "{name}: {}",
                    report
                        .reasons
                        .iter()
                        .copied()
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            } else {
                problems.push(format!(
                    "{name} ({})\n{}",
                    report
                        .reasons
                        .iter()
                        .copied()
                        .collect::<Vec<_>>()
                        .join(", "),
                    report.unexplained.join("\n")
                ));
            }
        }
    }
    eprintln!(
        "corpus files {files}, identical {identical_count}, explained {}, unexplained {}",
        explained.len(),
        problems.len()
    );
    for (reason, count) in &by_reason {
        eprintln!("  {reason}: {count}");
    }
    for line in &explained {
        eprintln!("  {line}");
    }
    assert!(
        files >= 100,
        "the offline corpus needs at least 100 documents, found {files}"
    );
    assert!(
        problems.is_empty(),
        "region text changed the tree:\n{}",
        problems.join("\n\n")
    );
}

fn display_name(path: &Path) -> String {
    let corpus = corpus_dir();
    path.strip_prefix(&corpus)
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| path.display().to_string())
}
