use crate::core::{split_thinking, AppCore, FileSelection, OutlineItem};
use crate::directives::{infer_lang_from_path, parse_run_requests, RunRequest};
use crate::highlight::highlight_code_ratatui;
use crate::markdown::{
    preprocess_inline_math, prettify_tex, split_display_math, split_xml_directives, Segment,
};
use crate::runner::{self, PruneConfig, PruneMode, RunOutcome, RunningCommand};
use crate::tree::TreeNode;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use pulldown_cmark::{CodeBlockKind, Event as MdEvent, Options, Parser, Tag, TagEnd};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{Frame, Terminal};
use std::collections::HashSet;
use std::io::{self, Stdout, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusPane {
    Files,
    Composer,
    Transcript,
}

impl FocusPane {
    fn next(self) -> Self {
        match self {
            FocusPane::Files => FocusPane::Composer,
            FocusPane::Composer => FocusPane::Transcript,
            FocusPane::Transcript => FocusPane::Files,
        }
    }

    fn prev(self) -> Self {
        match self {
            FocusPane::Files => FocusPane::Transcript,
            FocusPane::Composer => FocusPane::Files,
            FocusPane::Transcript => FocusPane::Composer,
        }
    }
}

struct FlatTreeEntry {
    path: PathBuf,
    name: String,
    is_dir: bool,
    depth: usize,
    approx_tokens: usize,
}

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let mut stdout = io::stdout();
        let _ = execute!(stdout, LeaveAlternateScreen);
    }
}

struct RunDrawerState {
    requests: Vec<RunRequest>,
    selected_idx: usize,
    command: String,
    prune: PruneConfig,
    running: Option<RunningCommand>,
    outcome: Option<RunOutcome>,
    editing_search: bool,
    output_scroll: u16,
}

impl RunDrawerState {
    fn from_requests(requests: Vec<RunRequest>) -> Self {
        let selected_idx = requests.len().saturating_sub(1);
        let req = &requests[selected_idx];
        Self {
            command: req.command.clone(),
            prune: PruneConfig::from_hint(req.after.as_deref(), req.lines),
            requests,
            selected_idx,
            running: None,
            outcome: None,
            editing_search: false,
            output_scroll: 0,
        }
    }

    fn select_index(&mut self, idx: usize) {
        if self.running.is_some() || idx >= self.requests.len() {
            return;
        }
        self.selected_idx = idx;
        let req = &self.requests[idx];
        self.command = req.command.clone();
        self.prune = PruneConfig::from_hint(req.after.as_deref(), req.lines);
        self.outcome = None;
        self.output_scroll = 0;
    }

    fn poll(&mut self) {
        if let Some(ref handle) = self.running {
            if let Some(done) = handle.outcome() {
                self.outcome = Some(done);
                self.running = None;
                self.output_scroll = 0;
            }
        }
    }
}

struct TuiState {
    core: AppCore,
    focus: FocusPane,
    insert_mode: bool,

    expanded_dirs: HashSet<PathBuf>,
    file_cursor: usize,

    outline_cursor: usize,

    transcript_scroll: u16,
    auto_scroll: bool,

    bell_on_complete: bool,
    run_drawer: Option<RunDrawerState>,
    should_quit: bool,
}

impl TuiState {
    fn new(initial_dir: Option<PathBuf>) -> Self {
        let mut core = AppCore::new();
        if let Some(dir) = initial_dir {
            core.set_initial_dir(dir);
        }
        Self {
            core,
            focus: FocusPane::Composer,
            insert_mode: false,
            expanded_dirs: HashSet::new(),
            file_cursor: 0,
            outline_cursor: 0,
            transcript_scroll: 0,
            auto_scroll: true,
            bell_on_complete: true,
            run_drawer: None,
            should_quit: false,
        }
    }

    fn collect_conv_run_requests(&self) -> Vec<RunRequest> {
        let mut out = Vec::new();
        for msg in &self.core.active_conv().messages {
            if msg.role != "user" {
                let (_, visible, _) = split_thinking(&msg.content);
                out.extend(parse_run_requests(&visible));
            }
        }
        out
    }

    fn open_run_drawer(&mut self) {
        let reqs = self.collect_conv_run_requests();
        if reqs.is_empty() {
            self.core.status = "No <run> commands in this conversation.".to_string();
            return;
        }
        self.run_drawer = Some(RunDrawerState::from_requests(reqs));
        self.core.status = "Run Drawer open — press r to run, Esc to close".to_string();
    }

    fn flatten_tree(&self) -> Vec<FlatTreeEntry> {
        let mut out = Vec::new();
        self.collect_tree(&self.core.file_tree, 0, &mut out);
        out
    }

    fn collect_tree(&self, nodes: &[TreeNode], depth: usize, out: &mut Vec<FlatTreeEntry>) {
        for node in nodes {
            out.push(FlatTreeEntry {
                path: node.path.clone(),
                name: node.name.clone(),
                is_dir: node.is_dir,
                depth,
                approx_tokens: node.approx_tokens,
            });
            if node.is_dir && self.expanded_dirs.contains(&node.path) {
                self.collect_tree(&node.children, depth + 1, out);
            }
        }
    }

    fn cycle_model(&mut self) {
        if self.core.models.is_empty() {
            self.core.refresh_models(None);
            return;
        }
        let next_idx = self
            .core
            .models
            .iter()
            .position(|m| m == &self.core.config.selected_model)
            .map(|i| (i + 1) % self.core.models.len())
            .unwrap_or(0);
        self.core.config.selected_model = self.core.models[next_idx].clone();
        self.core.config.save();
        self.core.status = format!("Model: {}", self.core.config.selected_model);
    }

    fn cycle_conversation(&mut self) {
        if self.core.conversations.len() <= 1 {
            return;
        }
        self.core.active_conv_idx =
            (self.core.active_conv_idx + 1) % self.core.conversations.len();
        self.auto_scroll = true;
        self.run_drawer = None;
        self.core.status = format!(
            "Conversation {}/{}",
            self.core.active_conv_idx + 1,
            self.core.conversations.len()
        );
    }

    fn handle_key(&mut self, key: KeyEvent) {
        // Global Ctrl+C: kill running command, stop streaming, or quit
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            if let Some(ref drawer) = self.run_drawer {
                if let Some(ref handle) = drawer.running {
                    handle.kill();
                    self.core.status = "Killed running command.".to_string();
                    return;
                }
            }
            if self.core.is_streaming {
                self.core.stop_streaming();
            } else {
                self.should_quit = true;
            }
            return;
        }

        if self.run_drawer.is_some() {
            self.handle_run_drawer_key(key);
            return;
        }

        // Global Ctrl+S or F5: send prompt from any mode
        if (key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s'))
            || key.code == KeyCode::F(5)
        {
            self.insert_mode = false;
            self.auto_scroll = true;
            self.core.trigger_send(None);
            return;
        }

        if self.insert_mode && self.focus == FocusPane::Composer {
            self.handle_composer_insert(key);
            return;
        }

        // Normal-mode global navigation & toggles
        match key.code {
            KeyCode::Char('q') => {
                self.should_quit = true;
                return;
            }
            KeyCode::Tab => {
                self.focus = self.focus.next();
                return;
            }
            KeyCode::BackTab => {
                self.focus = self.focus.prev();
                return;
            }
            KeyCode::Char('m') => {
                self.cycle_model();
                return;
            }
            KeyCode::Char('R') => {
                self.core.refresh_models(None);
                return;
            }
            KeyCode::Char('n') => {
                self.core.new_conversation();
                self.auto_scroll = true;
                self.run_drawer = None;
                return;
            }
            KeyCode::Char('c') => {
                self.cycle_conversation();
                return;
            }
            KeyCode::Char('r') => {
                self.core.config.include_rules = !self.core.config.include_rules;
                self.core.config.save();
                return;
            }
            KeyCode::Char('a') => {
                self.core.config.auto_fetch = !self.core.config.auto_fetch;
                self.core.config.save();
                return;
            }
            KeyCode::Char('t') => {
                self.core.config.hide_thinking = !self.core.config.hide_thinking;
                self.core.config.save();
                return;
            }
            KeyCode::Char('v') => {
                self.core.config.render_markdown = !self.core.config.render_markdown;
                self.core.config.save();
                return;
            }
            KeyCode::Char('s') => {
                self.core.config.syntax_highlight = !self.core.config.syntax_highlight;
                self.core.config.save();
                return;
            }
            KeyCode::Char('b') => {
                self.bell_on_complete = !self.bell_on_complete;
                return;
            }
            KeyCode::Char('x') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.core.clear_composer();
                self.outline_cursor = 0;
                self.core.status = "Cleared composer".to_string();
                return;
            }
            KeyCode::Char('x') => {
                self.open_run_drawer();
                return;
            }
            _ => {}
        }

        match self.focus {
            FocusPane::Files => self.handle_files_key(key),
            FocusPane::Composer => self.handle_composer_normal(key),
            FocusPane::Transcript => self.handle_transcript_key(key),
        }
    }

    fn handle_run_drawer_key(&mut self, key: KeyEvent) {
        enum DrawerAction {
            None,
            Close,
            SendXml(String),
            InsertXml(String),
        }

        let project_root = self.core.project_root.clone();
        let can_send = !self.core.is_streaming;
        let mut status_msg: Option<String> = None;
        let mut action = DrawerAction::None;

        if let Some(ref mut drawer) = self.run_drawer {
            if drawer.editing_search {
                match key.code {
                    KeyCode::Esc | KeyCode::Enter => {
                        drawer.editing_search = false;
                        drawer.output_scroll = 0;
                    }
                    KeyCode::Backspace => {
                        drawer.prune.search.pop();
                        drawer.output_scroll = 0;
                    }
                    KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        drawer.prune.search.push(ch);
                        drawer.output_scroll = 0;
                    }
                    _ => {}
                }
                return;
            }

            match key.code {
                KeyCode::Esc | KeyCode::Char('x') | KeyCode::Char('q') => {
                    if let Some(ref handle) = drawer.running {
                        handle.kill();
                    }
                    action = DrawerAction::Close;
                }
                KeyCode::Char('[') => {
                    if drawer.selected_idx > 0 {
                        drawer.select_index(drawer.selected_idx - 1);
                    }
                }
                KeyCode::Char(']') => {
                    if drawer.selected_idx + 1 < drawer.requests.len() {
                        drawer.select_index(drawer.selected_idx + 1);
                    }
                }
                KeyCode::Char('r') | KeyCode::Enter => {
                    if drawer.running.is_none() {
                        if let Some(root) = project_root {
                            drawer.outcome = None;
                            drawer.output_scroll = 0;
                            drawer.running = Some(runner::spawn_command(
                                drawer.command.clone(),
                                root,
                                None,
                            ));
                            status_msg = Some("Running command...".to_string());
                        } else {
                            status_msg = Some(
                                "No project folder loaded — pass --dir <path> to run commands."
                                    .to_string(),
                            );
                        }
                    }
                }
                KeyCode::Char('k') => {
                    if let Some(ref handle) = drawer.running {
                        handle.kill();
                        status_msg = Some("Killed command.".to_string());
                    }
                }
                KeyCode::Char('p') => {
                    drawer.prune.mode = match drawer.prune.mode {
                        PruneMode::Tail => PruneMode::Head,
                        PruneMode::Head => PruneMode::AfterMatch,
                        PruneMode::AfterMatch => PruneMode::Full,
                        PruneMode::Full => PruneMode::Tail,
                    };
                    drawer.output_scroll = 0;
                }
                KeyCode::Char('+') | KeyCode::Char('=') => {
                    drawer.prune.lines = (drawer.prune.lines + 10).min(5000);
                    drawer.output_scroll = 0;
                }
                KeyCode::Char('-') => {
                    drawer.prune.lines = drawer.prune.lines.saturating_sub(10).max(1);
                    drawer.output_scroll = 0;
                }
                KeyCode::Char('/') => {
                    drawer.prune.mode = PruneMode::AfterMatch;
                    drawer.editing_search = true;
                }
                KeyCode::Char('c') => {
                    drawer.prune.case_insensitive = !drawer.prune.case_insensitive;
                    drawer.output_scroll = 0;
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    drawer.output_scroll = drawer.output_scroll.saturating_add(1);
                }
                KeyCode::Up => {
                    drawer.output_scroll = drawer.output_scroll.saturating_sub(1);
                }
                KeyCode::PageDown => {
                    drawer.output_scroll = drawer.output_scroll.saturating_add(8);
                }
                KeyCode::PageUp => {
                    drawer.output_scroll = drawer.output_scroll.saturating_sub(8);
                }
                KeyCode::Char('S') => {
                    if can_send {
                        if let Some(ref outcome) = drawer.outcome {
                            let pruned = runner::prune_output(&outcome.output, &drawer.prune);
                            let xml = runner::format_output_xml(
                                &drawer.command,
                                outcome.exit_code,
                                outcome.killed,
                                &pruned,
                                &drawer.prune,
                            );
                            action = DrawerAction::SendXml(xml);
                        }
                    } else {
                        status_msg = Some("Wait for current stream to finish before sending.".to_string());
                    }
                }
                KeyCode::Char('I') => {
                    if let Some(ref outcome) = drawer.outcome {
                        let pruned = runner::prune_output(&outcome.output, &drawer.prune);
                        let xml = runner::format_output_xml(
                            &drawer.command,
                            outcome.exit_code,
                            outcome.killed,
                            &pruned,
                            &drawer.prune,
                        );
                        action = DrawerAction::InsertXml(xml);
                    }
                }
                _ => {}
            }
        }

        if let Some(msg) = status_msg {
            self.core.status = msg;
        }

        match action {
            DrawerAction::None => {}
            DrawerAction::Close => {
                self.run_drawer = None;
                self.core.status = "Closed Run Drawer".to_string();
            }
            DrawerAction::SendXml(xml) => {
                self.run_drawer = None;
                self.auto_scroll = true;
                self.core.send_output_xml(xml, None);
            }
            DrawerAction::InsertXml(xml) => {
                let idx = self.core.insert_output_xml(xml);
                self.outline_cursor = idx;
                self.focus = FocusPane::Composer;
                self.run_drawer = None;
            }
        }
    }

    fn handle_files_key(&mut self, key: KeyEvent) {
        let entries = self.flatten_tree();
        if entries.is_empty() {
            return;
        }
        if self.file_cursor >= entries.len() {
            self.file_cursor = entries.len() - 1;
        }

        match key.code {
            KeyCode::Down | KeyCode::Char('j') => {
                if self.file_cursor + 1 < entries.len() {
                    self.file_cursor += 1;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.file_cursor = self.file_cursor.saturating_sub(1);
            }
            KeyCode::Right | KeyCode::Char('l') => {
                let entry = &entries[self.file_cursor];
                if entry.is_dir {
                    self.expanded_dirs.insert(entry.path.clone());
                }
            }
            KeyCode::Left | KeyCode::Char('h') => {
                let entry = &entries[self.file_cursor];
                if entry.is_dir {
                    self.expanded_dirs.remove(&entry.path);
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                let entry = &entries[self.file_cursor];
                if entry.is_dir {
                    if !self.expanded_dirs.remove(&entry.path) {
                        self.expanded_dirs.insert(entry.path.clone());
                    }
                } else {
                    let sel = self
                        .core
                        .selections
                        .entry(entry.path.clone())
                        .or_insert_with(|| FileSelection {
                            selected: false,
                            line_range: String::new(),
                            approx_tokens: entry.approx_tokens,
                        });
                    sel.selected = !sel.selected;
                }
            }
            _ => {}
        }
    }

    fn handle_composer_normal(&mut self, key: KeyEvent) {
        if self.core.outline.is_empty() {
            self.core.outline.push(OutlineItem {
                indent: 0,
                text: String::new(),
            });
        }
        if self.outline_cursor >= self.core.outline.len() {
            self.outline_cursor = self.core.outline.len() - 1;
        }

        match key.code {
            KeyCode::Char('i') | KeyCode::Enter => {
                self.insert_mode = true;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.outline_cursor + 1 < self.core.outline.len() {
                    self.outline_cursor += 1;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.outline_cursor = self.outline_cursor.saturating_sub(1);
            }
            KeyCode::Char('o') => {
                let indent = self.core.outline[self.outline_cursor].indent;
                self.outline_cursor += 1;
                self.core.outline.insert(
                    self.outline_cursor,
                    OutlineItem {
                        indent,
                        text: String::new(),
                    },
                );
                self.insert_mode = true;
            }
            KeyCode::Char('d') => {
                if self.core.outline.len() > 1 {
                    self.core.outline.remove(self.outline_cursor);
                    if self.outline_cursor >= self.core.outline.len() {
                        self.outline_cursor = self.core.outline.len() - 1;
                    }
                } else {
                    self.core.outline[0].text.clear();
                    self.core.outline[0].indent = 0;
                }
            }
            KeyCode::Char('>') => {
                let item = &mut self.core.outline[self.outline_cursor];
                item.indent = (item.indent + 1).min(6);
            }
            KeyCode::Char('<') => {
                let item = &mut self.core.outline[self.outline_cursor];
                item.indent = item.indent.saturating_sub(1);
            }
            _ => {}
        }
    }

    fn handle_composer_insert(&mut self, key: KeyEvent) {
        if self.core.outline.is_empty() {
            self.core.outline.push(OutlineItem {
                indent: 0,
                text: String::new(),
            });
            self.outline_cursor = 0;
        }
        if self.outline_cursor >= self.core.outline.len() {
            self.outline_cursor = self.core.outline.len() - 1;
        }

        match key.code {
            KeyCode::Esc => {
                self.insert_mode = false;
            }
            KeyCode::Enter => {
                let indent = self.core.outline[self.outline_cursor].indent;
                self.outline_cursor += 1;
                self.core.outline.insert(
                    self.outline_cursor,
                    OutlineItem {
                        indent,
                        text: String::new(),
                    },
                );
            }
            KeyCode::Tab => {
                let item = &mut self.core.outline[self.outline_cursor];
                item.indent = (item.indent + 1).min(6);
            }
            KeyCode::BackTab => {
                let item = &mut self.core.outline[self.outline_cursor];
                item.indent = item.indent.saturating_sub(1);
            }
            KeyCode::Backspace => {
                if !self.core.outline[self.outline_cursor].text.is_empty() {
                    self.core.outline[self.outline_cursor].text.pop();
                } else if self.core.outline.len() > 1 && self.outline_cursor > 0 {
                    self.core.outline.remove(self.outline_cursor);
                    self.outline_cursor -= 1;
                } else if self.core.outline[self.outline_cursor].indent > 0 {
                    self.core.outline[self.outline_cursor].indent -= 1;
                }
            }
            KeyCode::Up => {
                self.outline_cursor = self.outline_cursor.saturating_sub(1);
            }
            KeyCode::Down => {
                if self.outline_cursor + 1 < self.core.outline.len() {
                    self.outline_cursor += 1;
                }
            }
            KeyCode::Char(ch) => {
                if !key.modifiers.contains(KeyModifiers::CONTROL) {
                    self.core.outline[self.outline_cursor].text.push(ch);
                }
            }
            _ => {}
        }
    }

    fn handle_transcript_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => {
                self.auto_scroll = false;
                self.transcript_scroll = self.transcript_scroll.saturating_add(1);
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.auto_scroll = false;
                self.transcript_scroll = self.transcript_scroll.saturating_sub(1);
            }
            KeyCode::PageDown => {
                self.auto_scroll = false;
                self.transcript_scroll = self.transcript_scroll.saturating_add(12);
            }
            KeyCode::PageUp => {
                self.auto_scroll = false;
                self.transcript_scroll = self.transcript_scroll.saturating_sub(12);
            }
            KeyCode::Char('g') | KeyCode::Home => {
                self.auto_scroll = false;
                self.transcript_scroll = 0;
            }
            KeyCode::Char('G') | KeyCode::End => {
                self.auto_scroll = true;
            }
            _ => {}
        }
    }

    fn build_transcript_lines(&self) -> Vec<Line<'static>> {
        let messages = &self.core.active_conv().messages;
        if messages.is_empty() {
            return vec![
                Line::from(Span::styled(
                    "No messages yet.",
                    Style::default().fg(Color::DarkGray),
                )),
                Line::from(Span::styled(
                    "Select files in Files, press Tab -> Composer, press i to type, and Ctrl+S to send.",
                    Style::default().fg(Color::DarkGray),
                )),
            ];
        }

        let hide_thinking = self.core.config.hide_thinking;
        let render_md = self.core.config.render_markdown;
        let syntax_hl = self.core.config.syntax_highlight;
        let dark_mode = self.core.config.dark_mode;

        let mut lines: Vec<Line<'static>> = Vec::new();
        for (idx, msg) in messages.iter().enumerate() {
            let is_user = msg.role == "user";
            let role_label = if is_user { " You " } else { " Assistant " };
            let role_style = if is_user {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Green)
                    .add_modifier(Modifier::BOLD)
            };

            let is_last = idx + 1 == messages.len();
            let mut header_spans = vec![Span::styled(role_label.to_string(), role_style)];
            if !is_user && is_last && self.core.is_streaming {
                header_spans.push(Span::styled(
                    "  ● streaming...".to_string(),
                    Style::default().fg(Color::Yellow),
                ));
            }
            lines.push(Line::from(header_spans));

            if is_user {
                for l in msg.content.lines() {
                    lines.push(Line::from(l.to_string()));
                }
            } else {
                let (thinking, visible, unclosed) = split_thinking(&msg.content);
                if !thinking.is_empty() {
                    if hide_thinking {
                        let note = if unclosed {
                            "  [thinking... (press t to show)]".to_string()
                        } else {
                            format!(
                                "  [{} thought block(s) hidden — press t to show]",
                                thinking.len()
                            )
                        };
                        lines.push(Line::from(Span::styled(
                            note,
                            Style::default()
                                .fg(Color::DarkGray)
                                .add_modifier(Modifier::ITALIC),
                        )));
                    } else {
                        for block in thinking {
                            lines.push(Line::from(Span::styled(
                                "  ┌─ think ─────────────────────────────",
                                Style::default().fg(Color::DarkGray),
                            )));
                            for l in block.lines() {
                                lines.push(Line::from(Span::styled(
                                    format!("  │ {l}"),
                                    Style::default().fg(Color::DarkGray),
                                )));
                            }
                            lines.push(Line::from(Span::styled(
                                "  └─────────────────────────────────────",
                                Style::default().fg(Color::DarkGray),
                            )));
                        }
                    }
                }

                if visible.is_empty() && is_last && self.core.is_streaming {
                    lines.push(Line::from(Span::styled(
                        "  (waiting for response...)",
                        Style::default().fg(Color::DarkGray),
                    )));
                } else if render_md {
                    render_markdown_tui(&visible, syntax_hl, dark_mode, &mut lines);
                } else {
                    for l in visible.lines() {
                        lines.push(Line::from(l.to_string()));
                    }
                }
            }

            lines.push(Line::from(""));
        }

        lines
    }

    fn draw(&mut self, frame: &mut Frame) {
        let root_chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),
                Constraint::Min(8),
                Constraint::Length(2),
            ])
            .split(frame.area());

        self.draw_header(frame, root_chunks[0]);

        let body_chunks = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(34), Constraint::Percentage(66)])
            .split(root_chunks[1]);

        let left_chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
            .split(body_chunks[0]);

        self.draw_files(frame, left_chunks[0]);
        self.draw_composer(frame, left_chunks[1]);

        if self.run_drawer.is_some() {
            let right_chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Percentage(52), Constraint::Percentage(48)])
                .split(body_chunks[1]);
            self.draw_transcript(frame, right_chunks[0]);
            self.draw_run_drawer(frame, right_chunks[1]);
        } else {
            self.draw_transcript(frame, body_chunks[1]);
        }

        self.draw_footer(frame, root_chunks[2]);
    }

    fn pane_border(&self, pane: FocusPane) -> Style {
        if self.run_drawer.is_some() {
            return Style::default().fg(Color::DarkGray);
        }
        if self.focus == pane {
            if pane == FocusPane::Composer && self.insert_mode {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            }
        } else {
            Style::default().fg(Color::DarkGray)
        }
    }

    fn draw_header(&self, frame: &mut Frame, area: Rect) {
        let model = if self.core.config.selected_model.is_empty() {
            "(no model)".to_string()
        } else {
            self.core.config.selected_model.clone()
        };
        let dir = self
            .core
            .project_root
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "(no folder — pass --dir <path>)".to_string());

        let toggle = |label: &str, on: bool| {
            let style = if on {
                Style::default().fg(Color::Green)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            Span::styled(
                format!("[{label}:{}] ", if on { "on" } else { "off" }),
                style,
            )
        };

        let header = Line::from(vec![
            Span::styled(
                format!(" PromptBuilder v{} ", env!("CARGO_PKG_VERSION")),
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  Model: "),
            Span::styled(model, Style::default().fg(Color::Yellow)),
            Span::raw(format!(
                "  ·  Conv {}/{}  ·  ~{}t out / ~{}t chat  ·  ",
                self.core.active_conv_idx + 1,
                self.core.conversations.len(),
                self.core.estimate_outgoing_tokens(),
                self.core.estimate_chat_tokens(),
            )),
            toggle("r:Rules", self.core.config.include_rules),
            toggle("a:Auto", self.core.config.auto_fetch),
            toggle("t:HideThink", self.core.config.hide_thinking),
            toggle("v:MD", self.core.config.render_markdown),
            toggle("s:Syntax", self.core.config.syntax_highlight),
            toggle("b:Bell", self.bell_on_complete),
        ]);

        let block = Block::default()
            .borders(Borders::ALL)
            .title(format!(" Project: {dir} "))
            .border_style(Style::default().fg(Color::DarkGray));
        let p = Paragraph::new(header).block(block);
        frame.render_widget(p, area);
    }

    fn draw_files(&mut self, frame: &mut Frame, area: Rect) {
        let entries = self.flatten_tree();
        let selected_count = self
            .core
            .selections
            .values()
            .filter(|s| s.selected)
            .count();

        let title = format!(" Files ({selected_count} selected) ");
        let block = Block::default()
            .borders(Borders::ALL)
            .title(title)
            .border_style(self.pane_border(FocusPane::Files));

        if entries.is_empty() {
            let p = Paragraph::new("No project folder loaded.\nRun with: promptbuilder -t -d <path>")
                .style(Style::default().fg(Color::DarkGray))
                .block(block)
                .wrap(Wrap { trim: false });
            frame.render_widget(p, area);
            return;
        }

        if self.file_cursor >= entries.len() {
            self.file_cursor = entries.len() - 1;
        }

        let items: Vec<ListItem> = entries
            .iter()
            .map(|entry| {
                let pad = "  ".repeat(entry.depth);
                if entry.is_dir {
                    let arrow = if self.expanded_dirs.contains(&entry.path) {
                        "▾"
                    } else {
                        "▸"
                    };
                    ListItem::new(Line::from(vec![
                        Span::raw(format!("{pad}{arrow} ")),
                        Span::styled(
                            format!("{}/", entry.name),
                            Style::default().fg(Color::Blue),
                        ),
                    ]))
                } else {
                    let is_sel = self
                        .core
                        .selections
                        .get(&entry.path)
                        .map(|s| s.selected)
                        .unwrap_or(false);
                    let mark = if is_sel { "[x]" } else { "[ ]" };
                    let mark_style = if is_sel {
                        Style::default()
                            .fg(Color::Green)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(Color::DarkGray)
                    };
                    ListItem::new(Line::from(vec![
                        Span::raw(pad),
                        Span::styled(format!("{mark} "), mark_style),
                        Span::raw(entry.name.clone()),
                        Span::styled(
                            format!(" ~{}t", entry.approx_tokens),
                            Style::default().fg(Color::DarkGray),
                        ),
                    ]))
                }
            })
            .collect();

        let mut list_state = ListState::default();
        list_state.select(Some(self.file_cursor));

        let list = List::new(items)
            .block(block)
            .highlight_style(
                Style::default()
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD),
            );
        frame.render_stateful_widget(list, area, &mut list_state);
    }

    fn draw_composer(&mut self, frame: &mut Frame, area: Rect) {
        let mode_tag = if self.focus == FocusPane::Composer && self.insert_mode {
            "INSERT — Esc:Done  Enter:New Item  Ctrl+S:Send"
        } else {
            "NORMAL — i:Edit  o:New  d:Del  Ctrl+S:Send"
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .title(format!(" Prompt Outline ({mode_tag}) "))
            .border_style(self.pane_border(FocusPane::Composer));

        if self.outline_cursor >= self.core.outline.len() && !self.core.outline.is_empty() {
            self.outline_cursor = self.core.outline.len() - 1;
        }

        let items: Vec<ListItem> = self
            .core
            .outline
            .iter()
            .enumerate()
            .map(|(idx, item)| {
                let pad = "  ".repeat(item.indent);
                let is_cur = idx == self.outline_cursor
                    && self.focus == FocusPane::Composer
                    && self.run_drawer.is_none();
                let suffix = if is_cur && self.insert_mode { "▏" } else { "" };
                let text = if item.text.is_empty() && !self.insert_mode {
                    "(empty — press i to type)".to_string()
                } else {
                    format!("{}{}", item.text, suffix)
                };
                let style = if item.text.is_empty() && !self.insert_mode {
                    Style::default().fg(Color::DarkGray)
                } else {
                    Style::default()
                };
                ListItem::new(Line::from(vec![
                    Span::styled(format!("{pad}- "), Style::default().fg(Color::Cyan)),
                    Span::styled(text, style),
                ]))
            })
            .collect();

        let mut list_state = ListState::default();
        if !self.core.outline.is_empty() {
            list_state.select(Some(self.outline_cursor));
        }

        let list = List::new(items)
            .block(block)
            .highlight_style(Style::default().bg(Color::DarkGray));
        frame.render_stateful_widget(list, area, &mut list_state);
    }

    fn draw_transcript(&mut self, frame: &mut Frame, area: Rect) {
        let scroll_badge = if self.auto_scroll { "auto" } else { "manual" };
        let run_count = self.collect_conv_run_requests().len();
        let run_badge = if run_count > 0 {
            format!(" · x:Run({run_count})")
        } else {
            String::new()
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .title(format!(
                " Transcript ({} msgs · scroll:{scroll_badge}{run_badge}) ",
                self.core.active_conv().messages.len()
            ))
            .border_style(self.pane_border(FocusPane::Transcript));

        let lines = self.build_transcript_lines();
        let inner_height = area.height.saturating_sub(2);
        let inner_width = area.width.saturating_sub(2).max(1) as usize;

        let visual_lines: usize = lines
            .iter()
            .map(|l| {
                let w = l.width();
                if w == 0 {
                    1
                } else {
                    w.div_ceil(inner_width)
                }
            })
            .sum();
        let max_scroll = visual_lines.saturating_sub(inner_height as usize) as u16;

        if self.auto_scroll {
            self.transcript_scroll = max_scroll;
        } else if self.transcript_scroll > max_scroll {
            self.transcript_scroll = max_scroll;
        }

        let paragraph = Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false })
            .scroll((self.transcript_scroll, 0));
        frame.render_widget(paragraph, area);
    }

    fn draw_run_drawer(&mut self, frame: &mut Frame, area: Rect) {
        let Some(ref mut drawer) = self.run_drawer else {
            return;
        };

        let title = format!(
            " Run Command ({}/{}) — r:Run  k:Kill  p:Prune  /:Match  S:Send  I:Insert  Esc:Close ",
            drawer.selected_idx + 1,
            drawer.requests.len()
        );
        let border_color = if drawer.editing_search {
            Color::Yellow
        } else {
            Color::Magenta
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .title(title)
            .border_style(Style::default().fg(border_color).add_modifier(Modifier::BOLD));

        let mut lines: Vec<Line<'static>> = Vec::new();

        // Command preview
        for (i, cmd_line) in drawer.command.lines().enumerate() {
            let prefix = if i == 0 { "$ " } else { "  " };
            lines.push(Line::from(vec![
                Span::styled(prefix.to_string(), Style::default().fg(Color::Yellow)),
                Span::styled(
                    cmd_line.to_string(),
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
            ]));
        }

        // Running live output or completed pruned output
        if let Some(ref handle) = drawer.running {
            lines.push(Line::from(Span::styled(
                "● Running... (press k to kill)",
                Style::default().fg(Color::Yellow),
            )));
            let live = handle.live_output();
            if !live.is_empty() {
                let tail = runner::prune_output(&live, &PruneConfig::default());
                for l in tail.text.lines() {
                    lines.push(Line::from(l.to_string()));
                }
            }
        } else if let Some(ref outcome) = drawer.outcome {
            let pruned = runner::prune_output(&outcome.output, &drawer.prune);
            let (badge, badge_color) = if outcome.killed {
                ("killed".to_string(), Color::Red)
            } else if outcome.exit_code == Some(0) {
                ("exit 0".to_string(), Color::Green)
            } else {
                (
                    format!(
                        "exit {}",
                        outcome
                            .exit_code
                            .map(|c| c.to_string())
                            .unwrap_or_else(|| "?".to_string())
                    ),
                    Color::Red,
                )
            };

            let mut status_spans = vec![
                Span::styled(
                    format!(" {badge} "),
                    Style::default()
                        .fg(Color::Black)
                        .bg(badge_color)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(
                        " {}ms · {}/{} lines · Mode: {}",
                        outcome.duration_ms,
                        pruned.shown_lines,
                        pruned.total_lines,
                        drawer.prune.mode.label()
                    ),
                    Style::default().fg(Color::Cyan),
                ),
            ];
            if drawer.prune.mode != PruneMode::Full {
                status_spans.push(Span::styled(
                    format!(" ({} lines, +/-)", drawer.prune.lines),
                    Style::default().fg(Color::DarkGray),
                ));
            }
            if drawer.prune.mode == PruneMode::AfterMatch {
                let cursor = if drawer.editing_search { "▏" } else { "" };
                let ci = if drawer.prune.case_insensitive { "i" } else { "cs" };
                status_spans.push(Span::styled(
                    format!(
                        " · Match: \"{}{}\" [c:{ci}] ({} hits)",
                        drawer.prune.search, cursor, pruned.match_count
                    ),
                    Style::default().fg(if drawer.editing_search {
                        Color::Yellow
                    } else {
                        Color::Magenta
                    }),
                ));
            }
            lines.push(Line::from(status_spans));
            lines.push(Line::from(Span::styled(
                "────────────────────────────────────────────────────────────",
                Style::default().fg(Color::DarkGray),
            )));

            if let Some(ref err) = outcome.error {
                lines.push(Line::from(Span::styled(
                    err.clone(),
                    Style::default().fg(Color::Red),
                )));
            }

            if pruned.text.is_empty() {
                lines.push(Line::from(Span::styled(
                    "(no matching output)",
                    Style::default().fg(Color::DarkGray),
                )));
            } else {
                for l in pruned.text.lines() {
                    lines.push(Line::from(l.to_string()));
                }
            }
        } else {
            lines.push(Line::from(Span::styled(
                "Press r or Enter to execute in project root (or [/] to switch <run> blocks).",
                Style::default().fg(Color::DarkGray),
            )));
        }

        let paragraph = Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false })
            .scroll((drawer.output_scroll, 0));
        frame.render_widget(paragraph, area);
    }

    fn draw_footer(&self, frame: &mut Frame, area: Rect) {
        let status_line = Line::from(vec![
            Span::styled(
                if self.core.is_streaming {
                    " ● STREAMING "
                } else {
                    " ● READY "
                },
                Style::default()
                    .fg(Color::Black)
                    .bg(if self.core.is_streaming {
                        Color::Yellow
                    } else {
                        Color::Green
                    })
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(format!(" {} ", self.core.status)),
        ]);

        let hints = if self.run_drawer.is_some() {
            "RUN DRAWER: [/] switch · r run · k kill · p prune mode · +/- lines · / match · c case · S send · I insert · Esc close"
        } else if self.insert_mode {
            "INSERT: Esc exit · Enter new item · Tab/Shift+Tab indent · Ctrl+S send · Ctrl+C stop/quit"
        } else {
            "Tab pane · x run card · m model · v MD/Raw · s syntax · t think · n new · c conv · Ctrl+S send · q quit"
        };

        let footer = Paragraph::new(vec![
            status_line,
            Line::from(Span::styled(hints, Style::default().fg(Color::DarkGray))),
        ]);
        frame.render_widget(footer, area);
    }
}

fn render_markdown_tui(
    text: &str,
    syntax_highlight: bool,
    dark_mode: bool,
    out: &mut Vec<Line<'static>>,
) {
    let segments = split_display_math(split_xml_directives(text));
    for seg in segments {
        match seg {
            Segment::DisplayMath(expr) => {
                let pretty = prettify_tex(&expr);
                out.push(Line::from(Span::styled(
                    "  ┌─ math ──────────────────────────────",
                    Style::default().fg(Color::Cyan),
                )));
                for l in pretty.lines() {
                    out.push(Line::from(vec![
                        Span::styled("  │ ", Style::default().fg(Color::Cyan)),
                        Span::styled(
                            l.to_string(),
                            Style::default()
                                .fg(Color::White)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ]));
                }
                out.push(Line::from(Span::styled(
                    "  └─────────────────────────────────────",
                    Style::default().fg(Color::Cyan),
                )));
            }
            Segment::Directive(xml) => {
                render_directive_tui(&xml, syntax_highlight, dark_mode, out);
            }
            Segment::Markdown(md) => {
                if !md.trim().is_empty() {
                    let pre = preprocess_inline_math(&md);
                    render_md_chunk_tui(&pre, syntax_highlight, dark_mode, out);
                }
            }
        }
    }
}

fn render_code_block_tui(
    code: &str,
    header: Option<&str>,
    lang: Option<&str>,
    syntax_highlight: bool,
    dark_mode: bool,
    out: &mut Vec<Line<'static>>,
) {
    let label = header
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("code");
    out.push(Line::from(Span::styled(
        format!("  ┌─ {label} ─────────────────────────"),
        Style::default().fg(Color::DarkGray),
    )));

    let trimmed = code.trim_end_matches('\n');
    let highlighted = if syntax_highlight {
        lang.and_then(|l| highlight_code_ratatui(trimmed, l, dark_mode))
    } else {
        None
    };

    if let Some(hl_lines) = highlighted {
        for hl_line in hl_lines {
            let mut spans = vec![Span::styled("  │ ", Style::default().fg(Color::DarkGray))];
            spans.extend(hl_line.spans);
            out.push(Line::from(spans));
        }
    } else {
        for l in trimmed.lines() {
            out.push(Line::from(vec![
                Span::styled("  │ ", Style::default().fg(Color::DarkGray)),
                Span::styled(l.to_string(), Style::default().fg(Color::Gray)),
            ]));
        }
    }

    out.push(Line::from(Span::styled(
        "  └─────────────────────────────────────",
        Style::default().fg(Color::DarkGray),
    )));
}

fn render_directive_tui(
    xml: &str,
    syntax_highlight: bool,
    dark_mode: bool,
    out: &mut Vec<Line<'static>>,
) {
    let Some(first_end) = xml.find('>') else {
        render_code_block_tui(xml, Some("xml"), Some("xml"), syntax_highlight, dark_mode, out);
        return;
    };
    let open_tag = &xml[..first_end];
    let extract = |attr: &str| -> Option<String> {
        let needle = format!("{attr}=\"");
        let start = open_tag.find(&needle)? + needle.len();
        let rest = &open_tag[start..];
        let end = rest.find('"')?;
        let val = rest[..end].trim();
        if val.is_empty() {
            None
        } else {
            Some(val.to_string())
        }
    };

    if open_tag.starts_with("<run") {
        let after_open = &xml[first_end + 1..];
        let inner = after_open.strip_suffix("</run>").unwrap_or(after_open);
        let body = inner
            .trim_start_matches(['\r', '\n'])
            .trim_end_matches(['\r', '\n']);
        let header = match (extract("after").as_deref(), extract("lines").as_deref()) {
            (Some(a), Some(l)) => format!("run · after \"{a}\" ({l} lines) · press x to run"),
            (Some(a), None) => format!("run · after \"{a}\" · press x to run"),
            (None, Some(l)) => format!("run · {l} lines · press x to run"),
            (None, None) => "run · press x to run".to_string(),
        };
        render_code_block_tui(body, Some(&header), Some("bash"), syntax_highlight, dark_mode, out);
        return;
    }

    let close_tag = if open_tag.starts_with("<write") {
        Some("</write>")
    } else if open_tag.starts_with("<edit") {
        Some("</edit>")
    } else {
        None
    };

    if let Some(ct) = close_tag {
        let path = extract("path");
        let lang = extract("lang").or_else(|| {
            path.as_deref()
                .and_then(infer_lang_from_path)
                .map(str::to_string)
        });
        let after_open = &xml[first_end + 1..];
        let inner = after_open.strip_suffix(ct).unwrap_or(after_open);
        let body = inner
            .strip_prefix("\r\n")
            .or_else(|| inner.strip_prefix('\n'))
            .unwrap_or(inner);
        let prefix = if open_tag.starts_with("<write") {
            "write"
        } else {
            "edit"
        };
        let header = match (path.as_deref(), lang.as_deref()) {
            (Some(p), Some(l)) => format!("{prefix}: {p} · {l}"),
            (Some(p), None) => format!("{prefix}: {p}"),
            (None, Some(l)) => format!("{prefix} · {l}"),
            (None, None) => prefix.to_string(),
        };
        render_code_block_tui(
            body,
            Some(&header),
            lang.as_deref(),
            syntax_highlight,
            dark_mode,
            out,
        );
    } else {
        render_code_block_tui(xml, Some("xml"), Some("xml"), syntax_highlight, dark_mode, out);
    }
}

fn render_md_chunk_tui(
    md: &str,
    syntax_highlight: bool,
    dark_mode: bool,
    out: &mut Vec<Line<'static>>,
) {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TABLES);

    let mut cur_spans: Vec<Span<'static>> = Vec::new();
    let mut bold = false;
    let mut italic = false;
    let mut heading = false;
    let mut in_blockquote = false;
    let mut list_depth: usize = 0;
    let mut in_code_block = false;
    let mut code_lang: Option<String> = None;
    let mut code_buf = String::new();

    let flush_line = |spans: &mut Vec<Span<'static>>, out: &mut Vec<Line<'static>>| {
        if !spans.is_empty() {
            out.push(Line::from(std::mem::take(spans)));
        }
    };

    for ev in Parser::new_ext(md, opts) {
        match ev {
            MdEvent::Start(Tag::Heading { .. }) => {
                flush_line(&mut cur_spans, out);
                heading = true;
            }
            MdEvent::End(TagEnd::Heading(_)) => {
                flush_line(&mut cur_spans, out);
                heading = false;
            }
            MdEvent::Start(Tag::Paragraph) => {
                if in_blockquote && cur_spans.is_empty() {
                    cur_spans.push(Span::styled("  │ ", Style::default().fg(Color::DarkGray)));
                }
            }
            MdEvent::End(TagEnd::Paragraph) => {
                flush_line(&mut cur_spans, out);
            }
            MdEvent::Start(Tag::Strong) => bold = true,
            MdEvent::End(TagEnd::Strong) => bold = false,
            MdEvent::Start(Tag::Emphasis) => italic = true,
            MdEvent::End(TagEnd::Emphasis) => italic = false,
            MdEvent::Start(Tag::BlockQuote(_)) => {
                flush_line(&mut cur_spans, out);
                in_blockquote = true;
            }
            MdEvent::End(TagEnd::BlockQuote(_)) => {
                flush_line(&mut cur_spans, out);
                in_blockquote = false;
            }
            MdEvent::Start(Tag::List(_)) => {
                flush_line(&mut cur_spans, out);
                list_depth += 1;
            }
            MdEvent::End(TagEnd::List(_)) => {
                flush_line(&mut cur_spans, out);
                list_depth = list_depth.saturating_sub(1);
            }
            MdEvent::Start(Tag::Item) => {
                flush_line(&mut cur_spans, out);
                let pad = "  ".repeat(list_depth.saturating_sub(1));
                cur_spans.push(Span::styled(
                    format!("{pad}• "),
                    Style::default().fg(Color::Cyan),
                ));
            }
            MdEvent::End(TagEnd::Item) => {
                flush_line(&mut cur_spans, out);
            }
            MdEvent::Start(Tag::CodeBlock(kind)) => {
                flush_line(&mut cur_spans, out);
                in_code_block = true;
                code_buf.clear();
                code_lang = match kind {
                    CodeBlockKind::Fenced(l) if !l.trim().is_empty() => {
                        Some(l.trim().to_string())
                    }
                    _ => None,
                };
            }
            MdEvent::End(TagEnd::CodeBlock) => {
                render_code_block_tui(
                    &code_buf,
                    code_lang.as_deref(),
                    code_lang.as_deref(),
                    syntax_highlight,
                    dark_mode,
                    out,
                );
                in_code_block = false;
                code_lang = None;
                code_buf.clear();
            }
            MdEvent::Code(c) => {
                cur_spans.push(Span::styled(
                    format!("`{c}`"),
                    Style::default().fg(Color::Yellow),
                ));
            }
            MdEvent::Text(t) => {
                if in_code_block {
                    code_buf.push_str(&t);
                } else {
                    let mut st = Style::default();
                    if heading {
                        st = st.fg(Color::Cyan).add_modifier(Modifier::BOLD);
                    } else if in_blockquote {
                        st = st.fg(Color::Gray).add_modifier(Modifier::ITALIC);
                    }
                    if bold {
                        st = st.add_modifier(Modifier::BOLD);
                    }
                    if italic {
                        st = st.add_modifier(Modifier::ITALIC);
                    }
                    cur_spans.push(Span::styled(t.to_string(), st));
                }
            }
            MdEvent::SoftBreak | MdEvent::HardBreak => {
                if in_code_block {
                    code_buf.push('\n');
                } else {
                    flush_line(&mut cur_spans, out);
                }
            }
            MdEvent::Rule => {
                flush_line(&mut cur_spans, out);
                out.push(Line::from(Span::styled(
                    "────────────────────────────────────────",
                    Style::default().fg(Color::DarkGray),
                )));
            }
            _ => {}
        }
    }

    flush_line(&mut cur_spans, out);
}

pub fn run(initial_dir: Option<PathBuf>) -> io::Result<()> {
    enable_raw_mode()?;
    let mut stdout: Stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let _guard = TerminalGuard;

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let mut state = TuiState::new(initial_dir);

    while !state.should_quit {
        let completed = state.core.poll_events(None);
        if completed && state.bell_on_complete {
            let _ = write!(io::stdout(), "\x07");
            let _ = io::stdout().flush();
        }

        if let Some(ref mut drawer) = state.run_drawer {
            drawer.poll();
        }

        if state.core.last_ps_poll.elapsed() >= Duration::from_secs(10) {
            state.core.refresh_ps(None);
            state.core.last_ps_poll = Instant::now();
        }

        terminal.draw(|frame| state.draw(frame))?;

        if event::poll(Duration::from_millis(50))? {
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Press {
                    state.handle_key(key);
                }
            }
        }
    }

    Ok(())
}
