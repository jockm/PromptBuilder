use crate::core::{split_thinking, AppCore, FileSelection, OutlineItem};
use crate::tree::TreeNode;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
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

struct TuiState {
    core: AppCore,
    focus: FocusPane,
    insert_mode: bool,

    expanded_dirs: HashSet<PathBuf>,
    file_cursor: usize,

    outline_cursor: usize,

    transcript_scroll: u16,
    auto_scroll: bool,

    hide_thinking: bool,
    bell_on_complete: bool,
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
            hide_thinking: true,
            bell_on_complete: true,
            should_quit: false,
        }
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
        self.core.status = format!(
            "Conversation {}/{}",
            self.core.active_conv_idx + 1,
            self.core.conversations.len()
        );
    }

    fn handle_key(&mut self, key: KeyEvent) {
        // Global Ctrl+C: stop streaming if active, otherwise quit
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            if self.core.is_streaming {
                self.core.stop_streaming();
            } else {
                self.should_quit = true;
            }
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
                self.hide_thinking = !self.hide_thinking;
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
            _ => {}
        }

        // Pane-specific keys
        match self.focus {
            FocusPane::Files => self.handle_files_key(key),
            FocusPane::Composer => self.handle_composer_normal(key),
            FocusPane::Transcript => self.handle_transcript_key(key),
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
                    if self.hide_thinking {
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
        self.draw_transcript(frame, body_chunks[1]);
        self.draw_footer(frame, root_chunks[2]);
    }

    fn pane_border(&self, pane: FocusPane) -> Style {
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
                " PromptBuilder ",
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
            toggle("t:HideThink", self.hide_thinking),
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
                let is_cur = idx == self.outline_cursor && self.focus == FocusPane::Composer;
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
        let block = Block::default()
            .borders(Borders::ALL)
            .title(format!(
                " Transcript ({} msgs · scroll:{scroll_badge}) ",
                self.core.active_conv().messages.len()
            ))
            .border_style(self.pane_border(FocusPane::Transcript));

        let lines = self.build_transcript_lines();
        let inner_height = area.height.saturating_sub(2);
        let inner_width = area.width.saturating_sub(2).max(1) as usize;

        // Estimate wrapped visual line count for reliable bottom-clamping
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

        let hints = if self.insert_mode {
            "INSERT: Esc exit · Enter new item · Tab/Shift+Tab indent · Ctrl+S send · Ctrl+C stop/quit"
        } else {
            "Tab pane · m model · R refresh · n new · c conv · Ctrl+S send · Ctrl+C stop · q quit"
        };

        let footer = Paragraph::new(vec![
            status_line,
            Line::from(Span::styled(hints, Style::default().fg(Color::DarkGray))),
        ]);
        frame.render_widget(footer, area);
    }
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
