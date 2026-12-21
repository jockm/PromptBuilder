#![cfg_attr(not(feature = "gui"), allow(dead_code))]
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone)]
pub enum Directive {
    List(String),
    File {
        path: String,
        start: Option<usize>,
        end: Option<usize>,
    },
}

#[derive(Debug, Clone)]
pub enum CodeChange {
    Edit {
        path: String,
        #[allow(dead_code)]
        lang: Option<String>,
        search: String,
        replace: String,
    },
    Write {
        path: String,
        #[allow(dead_code)]
        lang: Option<String>,
        content: String,
    },
}

#[derive(Debug, Clone)]
pub enum ChangePreview {
    Edit {
        path: String,
        found: bool,
        error: Option<String>,
        search: String,
        replace: String,
    },
    Write {
        path: String,
        exists: bool,
        error: Option<String>,
        old_lines: usize,
        new_lines: usize,
        content: String,
    },
}

#[derive(Debug, Clone)]
pub struct UndoSnapshot {
    pub entries: Vec<(PathBuf, Option<String>)>,
}

fn extract_attr(tag: &str, name: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let pat = format!("{name}={quote}");
        if let Some(start) = tag.find(&pat) {
            let rest = &tag[start + pat.len()..];
            if let Some(end) = rest.find(quote) {
                return Some(rest[..end].to_string());
            }
        }
    }
    None
}

pub fn normalize_rel_path(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while let Some(stripped) = s.strip_prefix('/').or_else(|| s.strip_prefix("./")) {
        s = stripped.to_string();
    }
    s
}

pub fn parse_line_range(spec: &str) -> (Option<usize>, Option<usize>) {
    let cleaned = spec.trim();
    if cleaned.is_empty() {
        return (None, None);
    }
    let sep = if cleaned.contains('-') { '-' } else { ',' };
    let parts: Vec<&str> = cleaned.split(sep).map(|s| s.trim()).collect();
    let start = parts.first().and_then(|s| s.parse::<usize>().ok());
    let end = parts.get(1).and_then(|s| s.parse::<usize>().ok());
    (start, end)
}

pub fn parse_directives(text: &str) -> Vec<Directive> {
    let mut out = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim().trim_matches('`');
        if line.starts_with("<list") && (line.ends_with("/>") || line.ends_with("></list>")) {
            let dir = extract_attr(line, "path")
                .map(|p| normalize_rel_path(&p))
                .unwrap_or_else(|| ".".to_string());
            let dir = if dir.is_empty() { ".".to_string() } else { dir };
            out.push(Directive::List(dir));
        } else if line.starts_with("<file") && (line.ends_with("/>") || line.ends_with("></file>"))
        {
            if let Some(raw_path) = extract_attr(line, "path") {
                let path = normalize_rel_path(&raw_path);
                if !path.is_empty() {
                    let (start, end) = extract_attr(line, "lines")
                        .map(|l| parse_line_range(&l))
                        .unwrap_or((None, None));
                    out.push(Directive::File { path, start, end });
                }
            }
        }
    }
    out
}

fn safe_resolve_existing(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let rel = normalize_rel_path(rel);
    let joined = root.join(&rel);
    let canon_root = root
        .canonicalize()
        .map_err(|e| format!("Project root error: {e}"))?;
    let canon_target = joined
        .canonicalize()
        .map_err(|_| format!("Path not found: {rel}"))?;
    if !canon_target.starts_with(&canon_root) {
        return Err(format!("Access denied outside project root: {rel}"));
    }
    Ok(canon_target)
}

fn safe_resolve_for_write(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let rel = normalize_rel_path(rel);
    let rel_path = Path::new(&rel);
    if rel.is_empty() || rel_path.is_absolute() {
        return Err(format!("Invalid relative path: {rel}"));
    }
    for comp in rel_path.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            _ => return Err(format!("Path escapes project root: {rel}")),
        }
    }
    Ok(root.join(rel_path))
}

pub fn format_file_block(
    root: &Path,
    rel_path: &str,
    start: Option<usize>,
    end: Option<usize>,
) -> String {
    let rel_path = normalize_rel_path(rel_path);
    let resolved = match safe_resolve_existing(root, &rel_path) {
        Ok(p) => p,
        Err(e) => return format!("<file path=\"{rel_path}\">\n[ERROR: {e}]\n</file>"),
    };

    let content = match fs::read_to_string(&resolved) {
        Ok(c) => c,
        Err(e) => return format!("<file path=\"{rel_path}\">\n[ERROR reading file: {e}]\n</file>"),
    };

    let (open_tag, body) = match (start, end) {
        (Some(s), Some(e)) => {
            let lines: Vec<&str> = content.lines().collect();
            let s_idx = s.saturating_sub(1).min(lines.len());
            let e_idx = e.min(lines.len());
            let slice = if s_idx < e_idx {
                lines[s_idx..e_idx].join("\n")
            } else {
                String::new()
            };
            (format!("<file path=\"{rel_path}\" lines=\"{s}-{e}\">"), slice)
        }
        (Some(s), None) => {
            let lines: Vec<&str> = content.lines().collect();
            let s_idx = s.saturating_sub(1).min(lines.len());
            (
                format!("<file path=\"{rel_path}\" lines=\"{s}-\">"),
                lines[s_idx..].join("\n"),
            )
        }
        _ => (format!("<file path=\"{rel_path}\">"), content),
    };

    format!("{open_tag}\n{body}\n</file>")
}

pub fn execute_directives(root: &Path, directives: &[Directive]) -> String {
    let mut blocks = Vec::new();

    for d in directives {
        match d {
            Directive::List(dir) => match safe_resolve_existing(root, dir) {
                Ok(resolved) => match fs::read_dir(&resolved) {
                    Ok(entries) => {
                        let mut names: Vec<String> = entries
                            .flatten()
                            .filter_map(|e| {
                                let name = e.file_name().to_string_lossy().to_string();
                                if name.starts_with('.')
                                    || name == "target"
                                    || name == "node_modules"
                                {
                                    return None;
                                }
                                let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                                Some(if is_dir { format!("{name}/") } else { name })
                            })
                            .collect();
                        names.sort();
                        blocks.push(format!(
                            "<list path=\"{dir}\">\n{}\n</list>",
                            names.join("\n")
                        ));
                    }
                    Err(e) => blocks.push(format!("<list path=\"{dir}\">\n[ERROR: {e}]\n</list>")),
                },
                Err(e) => blocks.push(format!("<list path=\"{dir}\">\n[ERROR: {e}]\n</list>")),
            },
            Directive::File { path, start, end } => {
                blocks.push(format_file_block(root, path, *start, *end));
            }
        }
    }

    blocks.join("\n\n")
}

fn strip_edge_newline(s: &str) -> String {
    let s = s.strip_prefix("\r\n").or_else(|| s.strip_prefix('\n')).unwrap_or(s);
    let s = s.strip_suffix("\r\n").or_else(|| s.strip_suffix('\n')).unwrap_or(s);
    s.to_string()
}

fn clean_code_body(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("<![CDATA[") {
        let inner = rest.strip_suffix("]]>").unwrap_or(rest);
        return strip_edge_newline(inner);
    }
    strip_edge_newline(raw)
}

#[derive(Copy, Clone, PartialEq)]
enum TagKind {
    Edit,
    Write,
    File,
}

pub fn parse_changes(text: &str) -> Vec<CodeChange> {
    let mut changes = Vec::new();
    let mut pos = 0;

    while pos < text.len() {
        let rest = &text[pos..];
        let candidates = [
            (rest.find("<edit "), TagKind::Edit),
            (rest.find("<write "), TagKind::Write),
            (rest.find("<file "), TagKind::File),
        ];

        let Some((rel_start, kind)) = candidates
            .into_iter()
            .filter_map(|(opt, k)| opt.map(|i| (i, k)))
            .min_by_key(|(i, _)| *i)
        else {
            break;
        };

        let tag_start = pos + rel_start;
        let Some(tag_end_rel) = text[tag_start..].find('>') else {
            break;
        };
        let open_tag = &text[tag_start..=tag_start + tag_end_rel];
        let body_start = tag_start + tag_end_rel + 1;

        if open_tag.ends_with("/>") {
            pos = body_start;
            continue;
        }

        let close_tag = match kind {
            TagKind::Edit => "</edit>",
            TagKind::Write => "</write>",
            TagKind::File => "</file>",
        };

        let (body, next_pos) = if let Some(close_rel) = text[body_start..].find(close_tag) {
            (
                &text[body_start..body_start + close_rel],
                body_start + close_rel + close_tag.len(),
            )
        } else if kind != TagKind::Edit {
            (&text[body_start..], text.len())
        } else {
            break;
        };
        pos = next_pos;

        let Some(raw_path) = extract_attr(open_tag, "path") else {
            continue;
        };
        let path = normalize_rel_path(&raw_path);
        if path.is_empty() {
            continue;
        }

        match kind {
            TagKind::Edit => {
                let mut bpos = 0;
                while let Some(s_rel) = body[bpos..].find("<<<<<<< SEARCH") {
                    let s_marker_end = bpos + s_rel + "<<<<<<< SEARCH".len();
                    let Some(mid_rel) = body[s_marker_end..].find("=======") else {
                        break;
                    };
                    let mid_pos = s_marker_end + mid_rel;
                    let r_start = mid_pos + "=======".len();
                    let Some(end_rel) = body[r_start..].find(">>>>>>> REPLACE") else {
                        break;
                    };
                    let end_pos = r_start + end_rel;

                    let search = strip_edge_newline(&body[s_marker_end..mid_pos]);
                    let replace = strip_edge_newline(&body[r_start..end_pos]);
                    changes.push(CodeChange::Edit {
                        lang: infer_lang_from_path(&path).map(str::to_string),
                        path: path.clone(),
                        search,
                        replace,
                    });
                    bpos = end_pos + ">>>>>>> REPLACE".len();
                }
            }
            TagKind::Write | TagKind::File => {
                let content = clean_code_body(body);
                if !content.trim().is_empty() {
                    let lang = infer_lang_from_path(&path).map(str::to_string);
                    changes.push(CodeChange::Write { path, lang, content });
                }
            }
        }
    }

    changes
}

pub fn build_preview(root: &Path, changes: &[CodeChange]) -> Vec<ChangePreview> {
    changes
        .iter()
        .map(|change| match change {
            CodeChange::Edit {
                path,
                search,
                replace, .. } => match safe_resolve_existing(root, path) {
                Ok(target) => match fs::read_to_string(&target) {
                    Ok(existing) => ChangePreview::Edit {
                        path: path.clone(),
                        found: existing.contains(search.as_str()),
                        error: None,
                        search: search.clone(),
                        replace: replace.clone(),
                    },
                    Err(e) => ChangePreview::Edit {
                        path: path.clone(),
                        found: false,
                        error: Some(format!("Read error: {e}")),
                        search: search.clone(),
                        replace: replace.clone(),
                    },
                },
                Err(e) => ChangePreview::Edit {
                    path: path.clone(),
                    found: false,
                    error: Some(e),
                    search: search.clone(),
                    replace: replace.clone(),
                },
            },
            CodeChange::Write { path, content, .. } => match safe_resolve_for_write(root, path) {
                Ok(target) => {
                    let existing = fs::read_to_string(&target).ok();
                    let old_lines = existing.as_ref().map(|s| s.lines().count()).unwrap_or(0);
                    ChangePreview::Write {
                        path: path.clone(),
                        exists: existing.is_some(),
                        error: None,
                        old_lines,
                        new_lines: content.lines().count(),
                        content: content.clone(),
                    }
                }
                Err(e) => ChangePreview::Write {
                    path: path.clone(),
                    exists: false,
                    error: Some(e),
                    old_lines: 0,
                    new_lines: content.lines().count(),
                    content: content.clone(),
                },
            },
        })
        .collect()
}

pub fn apply_changes_with_undo(
    root: &Path,
    changes: &[CodeChange],
) -> Result<(usize, UndoSnapshot), String> {
    let mut snapshot_entries: Vec<(PathBuf, Option<String>)> = Vec::new();
    let mut applied = 0;

    for change in changes {
        match change {
            CodeChange::Write { path, content, .. } => {
                let target = safe_resolve_for_write(root, path)?;
                if !snapshot_entries.iter().any(|(p, _)| p == &target) {
                    let prev = fs::read_to_string(&target).ok();
                    snapshot_entries.push((target.clone(), prev));
                }
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("Failed creating dirs for {path}: {e}"))?;
                }
                fs::write(&target, content)
                    .map_err(|e| format!("Failed writing {path}: {e}"))?;
                applied += 1;
            }
            CodeChange::Edit {
                path,
                search,
                replace, .. } => {
                let target = safe_resolve_existing(root, path)?;
                let existing = fs::read_to_string(&target)
                    .map_err(|e| format!("Failed reading {path}: {e}"))?;
                if !existing.contains(search.as_str()) {
                    return Err(format!("SEARCH block not found in {path}"));
                }
                if !snapshot_entries.iter().any(|(p, _)| p == &target) {
                    snapshot_entries.push((target.clone(), Some(existing.clone())));
                }
                let updated = existing.replacen(search.as_str(), replace.as_str(), 1);
                fs::write(&target, updated)
                    .map_err(|e| format!("Failed writing {path}: {e}"))?;
                applied += 1;
            }
        }
    }

    Ok((
        applied,
        UndoSnapshot {
            entries: snapshot_entries,
        },
    ))
}

pub fn undo_snapshot(snapshot: &UndoSnapshot) -> Result<usize, String> {
    let mut restored = 0;
    for (path, prev) in &snapshot.entries {
        match prev {
            Some(content) => {
                fs::write(path, content)
                    .map_err(|e| format!("Failed restoring {}: {e}", path.display()))?;
            }
            None => {
                if path.exists() {
                    fs::remove_file(path)
                        .map_err(|e| format!("Failed removing {}: {e}", path.display()))?;
                }
            }
        }
        restored += 1;
    }
    Ok(restored)
}

#[allow(dead_code)]
pub fn infer_lang_from_path(path: &str) -> Option<&'static str> {
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "rs" => Some("rust"),
        "py" => Some("python"),
        "js" | "mjs" | "cjs" => Some("javascript"),
        "ts" | "mts" | "cts" => Some("typescript"),
        "tsx" => Some("tsx"),
        "jsx" => Some("jsx"),
        "json" => Some("json"),
        "toml" => Some("toml"),
        "yaml" | "yml" => Some("yaml"),
        "md" | "markdown" => Some("markdown"),
        "sh" | "bash" | "zsh" => Some("bash"),
        "html" | "htm" => Some("html"),
        "css" => Some("css"),
        "xml" | "svg" => Some("xml"),
        "c" | "h" => Some("c"),
        "cc" | "cpp" | "cxx" | "hpp" => Some("cpp"),
        "go" => Some("go"),
        "java" => Some("java"),
        "sql" => Some("sql"),
        _ => None,
    }
}

#[allow(dead_code)]
fn extract_xml_attr(tag_inner: &str, attr_name: &str) -> Option<String> {
    let needle = format!("{attr_name}=\"");
    let start = tag_inner.find(&needle)? + needle.len();
    let rest = &tag_inner[start..];
    let end = rest.find('"')?;
    let val = rest[..end].trim();
    if val.is_empty() {
        None
    } else {
        Some(val.to_string())
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRequest {
    pub command: String,
    pub after: Option<String>,
    pub lines: Option<usize>,
}

#[allow(dead_code)]
pub fn parse_run_requests(text: &str) -> Vec<RunRequest> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut in_fence = false;

    while i < bytes.len() {
        let at_line_start = i == 0 || bytes[i - 1] == b'\n';
        if at_line_start && text[i..].starts_with("```") {
            in_fence = !in_fence;
            i += 3;
            continue;
        }
        if !in_fence && text[i..].starts_with("<run") {
            let after_tag = &text[i + 4..];
            let valid_delim = after_tag
                .chars()
                .next()
                .map(|c| c == '>' || c.is_ascii_whitespace())
                .unwrap_or(false);
            if valid_delim {
                if let Some(open_end_rel) = text[i..].find('>') {
                    let open_tag = &text[i..i + open_end_rel];
                    let body_start = i + open_end_rel + 1;
                    if let Some(close_rel) = text[body_start..].find("</run>") {
                        let raw_body = &text[body_start..body_start + close_rel];
                        let trimmed = raw_body
                            .trim_start_matches(['\r', '\n'])
                            .trim_end_matches(['\r', '\n']);
                        if !trimmed.trim().is_empty() {
                            let after = extract_xml_attr(open_tag, "after");
                            let lines = extract_xml_attr(open_tag, "lines")
                                .and_then(|v| v.parse::<usize>().ok());
                            out.push(RunRequest {
                                command: trimmed.to_string(),
                                after,
                                lines,
                            });
                        }
                        i = body_start + close_rel + "</run>".len();
                        continue;
                    }
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        i += ch.len_utf8();
    }

    out
}
