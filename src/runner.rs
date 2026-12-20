#![allow(dead_code)]

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;

const MAX_CAPTURE_BYTES: usize = 2 * 1024 * 1024; // 2 MB safety cap

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PruneMode {
    Tail,
    Head,
    AfterMatch,
    Full,
}

impl PruneMode {
    pub fn label(self) -> &'static str {
        match self {
            PruneMode::Tail => "Tail",
            PruneMode::Head => "Head",
            PruneMode::AfterMatch => "After Match",
            PruneMode::Full => "Full",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PruneConfig {
    pub mode: PruneMode,
    pub lines: usize,
    pub search: String,
    pub case_insensitive: bool,
}

impl Default for PruneConfig {
    fn default() -> Self {
        Self {
            mode: PruneMode::Tail,
            lines: 100,
            search: String::new(),
            case_insensitive: true,
        }
    }
}

impl PruneConfig {
    pub fn from_hint(after: Option<&str>, lines: Option<usize>) -> Self {
        let mut cfg = Self::default();
        if let Some(n) = lines {
            cfg.lines = n.clamp(1, 5000);
        }
        if let Some(q) = after.map(str::trim).filter(|s| !s.is_empty()) {
            cfg.mode = PruneMode::AfterMatch;
            cfg.search = q.to_string();
            if lines.is_none() {
                cfg.lines = 25;
            }
        }
        cfg
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PruneResult {
    pub text: String,
    pub shown_lines: usize,
    pub total_lines: usize,
    pub match_count: usize,
}

pub fn prune_output(raw: &str, cfg: &PruneConfig) -> PruneResult {
    let all_lines: Vec<&str> = raw.lines().collect();
    let total = all_lines.len();
    if total == 0 {
        return PruneResult {
            text: String::new(),
            shown_lines: 0,
            total_lines: 0,
            match_count: 0,
        };
    }

    let limit = cfg.lines.max(1);

    match cfg.mode {
        PruneMode::Full => PruneResult {
            text: all_lines.join("\n"),
            shown_lines: total,
            total_lines: total,
            match_count: 0,
        },
        PruneMode::Head => {
            let take = limit.min(total);
            PruneResult {
                text: all_lines[..take].join("\n"),
                shown_lines: take,
                total_lines: total,
                match_count: 0,
            }
        }
        PruneMode::Tail => {
            let start = total.saturating_sub(limit);
            let slice = &all_lines[start..];
            PruneResult {
                text: slice.join("\n"),
                shown_lines: slice.len(),
                total_lines: total,
                match_count: 0,
            }
        }
        PruneMode::AfterMatch => {
            let query = cfg.search.trim();
            if query.is_empty() {
                // Fall back to Tail while the search box is empty
                let start = total.saturating_sub(limit);
                let slice = &all_lines[start..];
                return PruneResult {
                    text: slice.join("\n"),
                    shown_lines: slice.len(),
                    total_lines: total,
                    match_count: 0,
                };
            }

            let needle_lower = query.to_lowercase();
            let mut ranges: Vec<(usize, usize)> = Vec::new();
            let mut match_count = 0usize;

            for (idx, line) in all_lines.iter().enumerate() {
                let is_match = if cfg.case_insensitive {
                    line.to_lowercase().contains(&needle_lower)
                } else {
                    line.contains(query)
                };
                if is_match {
                    match_count += 1;
                    let end = (idx + limit).min(total - 1);
                    if let Some(last) = ranges.last_mut() {
                        if idx <= last.1 + 1 {
                            last.1 = last.1.max(end);
                            continue;
                        }
                    }
                    ranges.push((idx, end));
                }
            }

            if ranges.is_empty() {
                return PruneResult {
                    text: String::new(),
                    shown_lines: 0,
                    total_lines: total,
                    match_count: 0,
                };
            }

            let mut out_blocks = Vec::with_capacity(ranges.len());
            let mut shown_lines = 0usize;
            for (start, end) in ranges {
                shown_lines += end - start + 1;
                out_blocks.push(all_lines[start..=end].join("\n"));
            }

            PruneResult {
                text: out_blocks.join("\n...\n"),
                shown_lines,
                total_lines: total,
                match_count,
            }
        }
    }
}

pub fn format_output_xml(
    command: &str,
    exit_code: Option<i32>,
    killed: bool,
    pruned: &PruneResult,
    cfg: &PruneConfig,
) -> String {
    let first_line = command.lines().next().unwrap_or("").trim();
    let cmd_summary = if command.lines().count() > 1 {
        format!("{first_line} ...")
    } else {
        first_line.to_string()
    };
    let escaped_cmd = cmd_summary.replace('"', "'");

    let exit_str = if killed {
        "killed".to_string()
    } else {
        exit_code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "unknown".to_string())
    };

    let filter_attr = if pruned.shown_lines < pruned.total_lines {
        match cfg.mode {
            PruneMode::AfterMatch if !cfg.search.trim().is_empty() => format!(
                " shown=\"{}/{}\" filter=\"after '{}' +{} lines\"",
                pruned.shown_lines,
                pruned.total_lines,
                cfg.search.trim().replace('"', "'"),
                cfg.lines
            ),
            _ => format!(
                " shown=\"{}/{}\" filter=\"{} {}\"",
                pruned.shown_lines,
                pruned.total_lines,
                cfg.mode.label().to_lowercase(),
                cfg.lines
            ),
        }
    } else {
        String::new()
    };

    let body = if pruned.text.is_empty() {
        "(no output)".to_string()
    } else {
        pruned.text.clone()
    };

    format!("<output cmd=\"{escaped_cmd}\" exit=\"{exit_str}\"{filter_attr}>\n{body}\n</output>")
}

#[derive(Debug, Clone)]
pub struct RunOutcome {
    pub output: String,
    pub exit_code: Option<i32>,
    pub duration_ms: u128,
    pub killed: bool,
    pub truncated_capture: bool,
    pub error: Option<String>,
}

#[derive(Clone)]
pub struct RunningCommand {
    cancel: Arc<AtomicBool>,
    live_output: Arc<Mutex<String>>,
    outcome: Arc<Mutex<Option<RunOutcome>>>,
}

impl RunningCommand {
    pub fn kill(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn is_finished(&self) -> bool {
        self.outcome
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(true)
    }

    pub fn live_output(&self) -> String {
        self.live_output
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn outcome(&self) -> Option<RunOutcome> {
        self.outcome.lock().ok().and_then(|g| g.clone())
    }
}

#[cfg(unix)]
fn build_shell_command(script: &str) -> Command {
    // Honor shell shebangs like #!/bin/zsh or #!/usr/bin/env bash
    if let Some(first_line) = script.lines().next() {
        if let Some(shebang) = first_line.strip_prefix("#!") {
            let parts: Vec<&str> = shebang.split_whitespace().collect();
            if let Some(&prog) = parts.first() {
                let shell_name = if prog.ends_with("/env") {
                    parts.get(1).copied().unwrap_or("")
                } else {
                    prog
                };
                if matches!(
                    shell_name.rsplit('/').next().unwrap_or(""),
                    "sh" | "bash" | "zsh" | "dash"
                ) {
                    let mut cmd = Command::new(prog);
                    if prog.ends_with("/env") {
                        if let Some(&arg) = parts.get(1) {
                            cmd.arg(arg);
                        }
                    }
                    cmd.arg("-c").arg(script);
                    return cmd;
                }
            }
        }
    }

    let shell = if std::path::Path::new("/bin/bash").exists() {
        "/bin/bash"
    } else {
        "/bin/sh"
    };
    let mut cmd = Command::new(shell);
    cmd.arg("-c").arg(script);
    cmd
}

#[cfg(windows)]
fn build_shell_command(script: &str) -> Command {
    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", script]);
    cmd
}

fn spawn_pipe_reader<R: std::io::Read + Send + 'static>(
    pipe: R,
    shared: Arc<Mutex<String>>,
    truncated: Arc<AtomicBool>,
    ctx: Option<egui::Context>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut reader = BufReader::new(pipe);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) => break,
                Ok(_) => {
                    let chunk = String::from_utf8_lossy(&buf);
                    if let Ok(mut out) = shared.lock() {
                        if out.len() < MAX_CAPTURE_BYTES {
                            let remaining = MAX_CAPTURE_BYTES - out.len();
                            if chunk.len() <= remaining {
                                out.push_str(&chunk);
                            } else {
                                let safe_end = chunk
                                    .char_indices()
                                    .take_while(|(idx, _)| *idx <= remaining)
                                    .last()
                                    .map(|(idx, _)| idx)
                                    .unwrap_or(0);
                                out.push_str(&chunk[..safe_end]);
                                truncated.store(true, Ordering::Relaxed);
                            }
                        } else {
                            truncated.store(true, Ordering::Relaxed);
                        }
                    }
                    if let Some(ref c) = ctx {
                        c.request_repaint();
                    }
                }
                Err(_) => break,
            }
        }
    })
}

pub fn spawn_command(
    command: String,
    cwd: PathBuf,
    ctx: Option<egui::Context>,
) -> RunningCommand {
    let cancel = Arc::new(AtomicBool::new(false));
    let live_output = Arc::new(Mutex::new(String::new()));
    let outcome = Arc::new(Mutex::new(None));

    let handle = RunningCommand {
        cancel: Arc::clone(&cancel),
        live_output: Arc::clone(&live_output),
        outcome: Arc::clone(&outcome),
    };

    thread::spawn(move || {
        let started = Instant::now();
        let mut cmd = build_shell_command(&command);
        cmd.current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                if let Ok(mut slot) = outcome.lock() {
                    *slot = Some(RunOutcome {
                        output: String::new(),
                        exit_code: None,
                        duration_ms: started.elapsed().as_millis(),
                        killed: false,
                        truncated_capture: false,
                        error: Some(format!("Failed to start command: {e}")),
                    });
                }
                if let Some(ref c) = ctx {
                    c.request_repaint();
                }
                return;
            }
        };

        let truncated = Arc::new(AtomicBool::new(false));
        let out_handle = child.stdout.take().map(|p| {
            spawn_pipe_reader(p, Arc::clone(&live_output), Arc::clone(&truncated), ctx.clone())
        });
        let err_handle = child.stderr.take().map(|p| {
            spawn_pipe_reader(p, Arc::clone(&live_output), Arc::clone(&truncated), ctx.clone())
        });

        let mut killed = false;
        let mut exit_code = None;
        let mut wait_err = None;

        loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                killed = true;
                break;
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    exit_code = status.code();
                    break;
                }
                Ok(None) => thread::sleep(Duration::from_millis(25)),
                Err(e) => {
                    wait_err = Some(format!("Wait error: {e}"));
                    break;
                }
            }
        }

        if let Some(h) = out_handle {
            let _ = h.join();
        }
        if let Some(h) = err_handle {
            let _ = h.join();
        }

        let final_output = live_output
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();

        if let Ok(mut slot) = outcome.lock() {
            *slot = Some(RunOutcome {
                output: final_output,
                exit_code,
                duration_ms: started.elapsed().as_millis(),
                killed,
                truncated_capture: truncated.load(Ordering::Relaxed),
                error: wait_err,
            });
        }
        if let Some(ref c) = ctx {
            c.request_repaint();
        }
    });

    handle
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_tail_and_head() {
        let raw = "line1\nline2\nline3\nline4\nline5";
        let tail = prune_output(
            raw,
            &PruneConfig {
                mode: PruneMode::Tail,
                lines: 2,
                ..Default::default()
            },
        );
        assert_eq!(tail.text, "line4\nline5");
        assert_eq!(tail.shown_lines, 2);
        assert_eq!(tail.total_lines, 5);

        let head = prune_output(
            raw,
            &PruneConfig {
                mode: PruneMode::Head,
                lines: 2,
                ..Default::default()
            },
        );
        assert_eq!(head.text, "line1\nline2");
        assert_eq!(head.shown_lines, 2);
    }

    #[test]
    fn prune_after_match_merges_overlaps_and_separates_gaps() {
        let raw = "a\nERR: one\nb\nERR: two\nc\nd\ne\nf\nerr: three\ng";
        let res = prune_output(
            raw,
            &PruneConfig {
                mode: PruneMode::AfterMatch,
                lines: 2,
                search: "err:".to_string(),
                case_insensitive: true,
            },
        );
        // Matches at idx 1 (1..=3), idx 3 (3..=5) -> merged to 1..=5; idx 8 (8..=9)
        assert_eq!(res.match_count, 3);
        assert_eq!(res.shown_lines, 7);
        assert_eq!(
            res.text,
            "ERR: one\nb\nERR: two\nc\nd\n...\nerr: three\ng"
        );
    }

    #[test]
    fn format_xml_includes_metadata() {
        let cfg = PruneConfig::from_hint(Some("test result:"), Some(20));
        let pruned = PruneResult {
            text: "test result: ok.".to_string(),
            shown_lines: 1,
            total_lines: 50,
            match_count: 1,
        };
        let xml = format_output_xml("cargo test", Some(0), false, &pruned, &cfg);
        assert!(xml.contains("cmd=\"cargo test\""));
        assert!(xml.contains("exit=\"0\""));
        assert!(xml.contains("shown=\"1/50\""));
        assert!(xml.contains("test result: ok."));
    }
}
