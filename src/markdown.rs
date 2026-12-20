use eframe::egui;
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

/// Render Markdown in egui, keeping XML directive blocks (<edit>, <write>, <file>, <list>)
/// in clean monospace frames so code patches are never mangled.
pub fn render_markdown(
    ui: &mut egui::Ui,
    text: &str,
    id_salt: impl std::hash::Hash,
    syntax_highlight: bool,
) {
    let segments = split_xml_directives(text);
    ui.push_id(id_salt, |ui| {
        for (idx, seg) in segments.into_iter().enumerate() {
            match seg {
                Segment::Markdown(md) => {
                    if !md.trim().is_empty() {
                        render_md_chunk(ui, &md, idx, syntax_highlight);
                    }
                }
                Segment::Directive(xml) => {
                    render_directive_frame(ui, &xml, syntax_highlight);
                }
            }
        }
    });
}

enum Segment {
    Markdown(String),
    Directive(String),
}

fn split_xml_directives(text: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut rest = text;
    let mut md_buf = String::new();

    while !rest.is_empty() {
        let next_tag = find_next_directive(rest);
        let Some((start, end)) = next_tag else {
            md_buf.push_str(rest);
            break;
        };
        md_buf.push_str(&rest[..start]);
        if !md_buf.trim().is_empty() {
            out.push(Segment::Markdown(std::mem::take(&mut md_buf)));
        } else {
            md_buf.clear();
        }
        out.push(Segment::Directive(rest[start..end].to_string()));
        rest = &rest[end..];
    }

    if !md_buf.trim().is_empty() {
        out.push(Segment::Markdown(md_buf));
    }
    out
}

fn find_next_directive(text: &str) -> Option<(usize, usize)> {
    let tags = ["<edit ", "<write ", "<file ", "<list "];
    let mut best: Option<(usize, &str)> = None;
    for tag in tags {
        if let Some(pos) = text.find(tag) {
            if best.map_or(true, |(b, _)| pos < b) {
                best = Some((pos, tag));
            }
        }
    }
    let (start, tag) = best?;
    let slice = &text[start..];

    let close_tag = match tag {
        "<edit " => Some("</edit>"),
        "<write " => Some("</write>"),
        _ => None,
    };

    if let Some(ct) = close_tag {
        if let Some(end_pos) = slice.find(ct) {
            return Some((start, start + end_pos + ct.len()));
        }
        // Unclosed streaming directive: treat the rest as directive block
        return Some((start, text.len()));
    } else if let Some(self_close) = slice.find("/>") {
        return Some((start, start + self_close + 2));
    }
    None
}

fn format_inline_math(input: &str) -> String {
    if !input.contains('$') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '$' {
            // Skip $$ display math delimiters or handle single $...$
            let is_double = chars.peek() == Some(&'$');
            if is_double {
                chars.next();
            }
            let mut expr = String::new();
            let mut closed = false;
            while let Some(mc) = chars.next() {
                if mc == '$' {
                    if is_double && chars.peek() == Some(&'$') {
                        chars.next();
                    }
                    closed = true;
                    break;
                }
                expr.push(mc);
            }
            if closed && !expr.trim().is_empty() {
                out.push_str(&prettify_tex(&expr));
            } else {
                out.push('$');
                if is_double {
                    out.push('$');
                }
                out.push_str(&expr);
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn prettify_tex(expr: &str) -> String {
    let mut s = expr.trim().to_string();
    // Unwrap \text{...}
    while let Some(start) = s.find("\\text{") {
        let after = &s[start + 6..];
        if let Some(end) = after.find('}') {
            let inner = after[..end].to_string();
            s.replace_range(start..start + 6 + end + 1, &inner);
        } else {
            break;
        }
    }
    let replacements = [
        ("\\cdot", "·"),
        ("\\times", "×"),
        ("\\log", "log"),
        ("\\le", "≤"),
        ("\\ge", "≥"),
        ("\\neq", "≠"),
        ("\\approx", "≈"),
        ("\\infty", "∞"),
        ("\\rightarrow", "→"),
        ("\\to", "→"),
        ("^2", "²"),
        ("^3", "³"),
        ("^n", "ⁿ"),
    ];
    for (from, to) in replacements {
        s = s.replace(from, to);
    }
    s
}

fn render_code_frame(
    ui: &mut egui::Ui,
    code: &str,
    header_label: Option<&str>,
    highlight_lang: Option<&str>,
    syntax_highlight: bool,
) {
    let visuals = ui.visuals();
    let bg = visuals.code_bg_color;
    let stroke = visuals.widgets.noninteractive.bg_stroke;
    let dark_mode = visuals.dark_mode;
    let trimmed = code.trim_end_matches('\n');

    egui::Frame::none()
        .fill(bg)
        .stroke(stroke)
        .rounding(egui::Rounding::same(6.0))
        .inner_margin(egui::Margin::symmetric(10.0, 8.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if let Some(l) = header_label.filter(|l| !l.trim().is_empty()) {
                ui.label(egui::RichText::new(l.trim()).small().weak().monospace());
                ui.add_space(2.0);
            }
            let highlighted = if syntax_highlight {
                highlight_lang.and_then(|l| crate::highlight::highlight_code(trimmed, l, dark_mode))
            } else {
                None
            };
            if let Some(job) = highlighted {
                ui.add(egui::Label::new(job).wrap().selectable(true));
            } else {
                ui.add(
                    egui::Label::new(egui::RichText::new(trimmed).monospace())
                        .wrap()
                        .selectable(true),
                );
            }
        });
    ui.add_space(4.0);
}

fn render_directive_frame(ui: &mut egui::Ui, xml: &str, syntax_highlight: bool) {
    let Some(first_end) = xml.find('>') else {
        render_code_frame(ui, xml, Some("xml"), Some("xml"), syntax_highlight);
        return;
    };
    let open_tag = &xml[..first_end];
    let extract = |attr: &str| -> Option<String> {
        let needle = format!("{attr}=\"");
        let start = open_tag.find(&needle)? + needle.len();
        let rest = &open_tag[start..];
        let end = rest.find('"')?;
        let val = rest[..end].trim();
        if val.is_empty() { None } else { Some(val.to_string()) }
    };

    let path = extract("path");
    let lang = extract("lang").or_else(|| {
        path.as_deref()
            .and_then(crate::directives::infer_lang_from_path)
            .map(str::to_string)
    });

    let close_tag = if open_tag.starts_with("<write") {
        Some("</write>")
    } else if open_tag.starts_with("<edit") {
        Some("</edit>")
    } else {
        None
    };

    if let Some(ct) = close_tag {
        let after_open = &xml[first_end + 1..];
        let inner = after_open.strip_suffix(ct).unwrap_or(after_open);
        let body = inner
            .strip_prefix("\r\n")
            .or_else(|| inner.strip_prefix('\n'))
            .unwrap_or(inner);
        let prefix = if open_tag.starts_with("<write") { "write" } else { "edit" };
        let header = match (path.as_deref(), lang.as_deref()) {
            (Some(p), Some(l)) => format!("{prefix}: {p} · {l}"),
            (Some(p), None) => format!("{prefix}: {p}"),
            (None, Some(l)) => format!("{prefix} · {l}"),
            (None, None) => prefix.to_string(),
        };
        render_code_frame(ui, body, Some(&header), lang.as_deref(), syntax_highlight);
    } else {
        render_code_frame(ui, xml, Some("xml"), Some("xml"), syntax_highlight);
    }
}

#[derive(Clone, Default)]
struct InlineStyle {
    bold: bool,
    italic: bool,
    strike: bool,
    heading: Option<HeadingLevel>,
    in_link: bool,
}

impl InlineStyle {
    fn text_format(&self, ui: &egui::Ui, is_code: bool) -> egui::TextFormat {
        let visuals = ui.visuals();
        let base_size = 13.5;
        let size = match self.heading {
            Some(HeadingLevel::H1) => 19.0,
            Some(HeadingLevel::H2) => 16.5,
            Some(HeadingLevel::H3) => 15.0,
            Some(HeadingLevel::H4) => 14.0,
            Some(_) => 13.5,
            None => {
                if is_code {
                    base_size - 0.5
                } else {
                    base_size
                }
            }
        };
        let font_id = if is_code {
            egui::FontId::monospace(size)
        } else {
            egui::FontId::proportional(size)
        };
        let color = if self.in_link {
            visuals.hyperlink_color
        } else if self.bold || self.heading.is_some() {
            visuals.strong_text_color()
        } else {
            visuals.text_color()
        };
        let background = if is_code {
            visuals.code_bg_color
        } else {
            egui::Color32::TRANSPARENT
        };
        let strikethrough = if self.strike {
            egui::Stroke::new(1.0_f32, color)
        } else {
            egui::Stroke::NONE
        };
        let underline = if self.in_link {
            egui::Stroke::new(1.0_f32, color)
        } else {
            egui::Stroke::NONE
        };
        egui::TextFormat {
            font_id,
            color,
            background,
            italics: self.italic,
            strikethrough,
            underline,
            ..Default::default()
        }
    }
}

fn render_md_chunk(ui: &mut egui::Ui, md: &str, chunk_idx: usize, syntax_highlight: bool) {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);

    let parser = Parser::new_ext(md, opts);

    let mut style = InlineStyle::default();
    let mut job = egui::text::LayoutJob::default();
    let mut list_stack: Vec<Option<u64>> = Vec::new();
    let mut item_prefix_pending = false;
    let mut in_blockquote = false;

    let mut in_code_block = false;
    let mut code_lang: Option<String> = None;
    let mut code_buf = String::new();

    // Table state
    let mut in_table = false;
    let mut in_table_head = false;
    let mut table_headers: Vec<egui::text::LayoutJob> = Vec::new();
    let mut table_rows: Vec<Vec<egui::text::LayoutJob>> = Vec::new();
    let mut current_row: Vec<egui::text::LayoutJob> = Vec::new();
    let mut table_idx = 0usize;

    let flush_job = |ui: &mut egui::Ui,
                     job: &mut egui::text::LayoutJob,
                     list_depth: usize,
                     in_quote: bool,
                     add_bottom_space: f32| {
        if job.is_empty() {
            return;
        }
        let finished = std::mem::take(job);
        let indent = (list_depth.saturating_sub(1) as f32) * 16.0;
        if in_quote {
            let accent = ui.visuals().widgets.noninteractive.bg_stroke.color;
            egui::Frame::none()
                .inner_margin(egui::Margin {
                    left: 10.0 + indent,
                    right: 4.0,
                    top: 2.0,
                    bottom: 2.0,
                })
                .stroke(egui::Stroke::NONE)
                .show(ui, |ui| {
                    let rect = ui.available_rect_before_wrap();
                    let resp = ui.add(egui::Label::new(finished).wrap().selectable(true));
                    let bar = egui::Rect::from_min_max(
                        egui::pos2(rect.left() - 6.0, resp.rect.top()),
                        egui::pos2(rect.left() - 3.5, resp.rect.bottom()),
                    );
                    ui.painter().rect_filled(bar, 1.0, accent);
                });
        } else if indent > 0.0 {
            ui.horizontal(|ui| {
                ui.add_space(indent);
                ui.add(egui::Label::new(finished).wrap().selectable(true));
            });
        } else {
            ui.add(egui::Label::new(finished).wrap().selectable(true));
        }
        if add_bottom_space > 0.0 {
            ui.add_space(add_bottom_space);
        }
    };

    for event in parser {
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    flush_job(ui, &mut job, list_stack.len(), in_blockquote, 4.0);
                    ui.add_space(4.0);
                    style.heading = Some(level);
                }
                Tag::Paragraph => {}
                Tag::BlockQuote(_) => {
                    flush_job(ui, &mut job, list_stack.len(), in_blockquote, 4.0);
                    in_blockquote = true;
                }
                Tag::CodeBlock(kind) => {
                    flush_job(ui, &mut job, list_stack.len(), in_blockquote, 4.0);
                    in_code_block = true;
                    code_buf.clear();
                    code_lang = match kind {
                        CodeBlockKind::Fenced(l) => {
                            let l = l.trim().to_string();
                            if l.is_empty() { None } else { Some(l) }
                        }
                        CodeBlockKind::Indented => None,
                    };
                }
                Tag::List(start_num) => {
                    flush_job(ui, &mut job, list_stack.len(), in_blockquote, 2.0);
                    list_stack.push(start_num);
                }
                Tag::Item => {
                    flush_job(ui, &mut job, list_stack.len(), in_blockquote, 2.0);
                    item_prefix_pending = true;
                }
                Tag::Strong => style.bold = true,
                Tag::Emphasis => style.italic = true,
                Tag::Strikethrough => style.strike = true,
                Tag::Link { .. } => style.in_link = true,
                Tag::Table(_) => {
                    flush_job(ui, &mut job, list_stack.len(), in_blockquote, 4.0);
                    in_table = true;
                    table_headers.clear();
                    table_rows.clear();
                }
                Tag::TableHead => {
                    in_table_head = true;
                    current_row.clear();
                }
                Tag::TableRow => {
                    current_row.clear();
                }
                Tag::TableCell => {
                    job = egui::text::LayoutJob::default();
                    if in_table_head {
                        style.bold = true;
                    }
                }
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Heading(_) => {
                    flush_job(ui, &mut job, list_stack.len(), in_blockquote, 4.0);
                    style.heading = None;
                }
                TagEnd::Paragraph => {
                    let space = if list_stack.is_empty() { 6.0 } else { 2.0 };
                    flush_job(ui, &mut job, list_stack.len(), in_blockquote, space);
                }
                TagEnd::BlockQuote(_) => {
                    flush_job(ui, &mut job, list_stack.len(), in_blockquote, 4.0);
                    in_blockquote = false;
                }
                TagEnd::CodeBlock => {
                    in_code_block = false;
                    render_code_frame(ui, &code_buf, code_lang.as_deref(), code_lang.as_deref(), syntax_highlight);
                    code_buf.clear();
                    code_lang = None;
                }
                TagEnd::List(_) => {
                    flush_job(ui, &mut job, list_stack.len(), in_blockquote, 4.0);
                    list_stack.pop();
                }
                TagEnd::Item => {
                    flush_job(ui, &mut job, list_stack.len(), in_blockquote, 2.0);
                    item_prefix_pending = false;
                }
                TagEnd::Strong => style.bold = false,
                TagEnd::Emphasis => style.italic = false,
                TagEnd::Strikethrough => style.strike = false,
                TagEnd::Link => style.in_link = false,
                TagEnd::TableCell => {
                    if in_table_head {
                        style.bold = false;
                    }
                    current_row.push(std::mem::take(&mut job));
                }
                TagEnd::TableHead => {
                    in_table_head = false;
                    table_headers = std::mem::take(&mut current_row);
                }
                TagEnd::TableRow => {
                    table_rows.push(std::mem::take(&mut current_row));
                }
                TagEnd::Table => {
                    in_table = false;
                    render_table(ui, (chunk_idx, table_idx), &table_headers, &table_rows);
                    table_idx += 1;
                    table_headers.clear();
                    table_rows.clear();
                }
                _ => {}
            },
            Event::Text(t) => {
                if in_code_block {
                    code_buf.push_str(&t);
                } else {
                    if item_prefix_pending && !in_table {
                        let prefix = match list_stack.last_mut() {
                            Some(Some(n)) => {
                                let p = format!("{n}. ");
                                *n += 1;
                                p
                            }
                            _ => "• ".to_string(),
                        };
                        let fmt = InlineStyle::default().text_format(ui, false);
                        job.append(&prefix, 0.0, fmt);
                        item_prefix_pending = false;
                    }
                    let formatted = format_inline_math(&t);
                    let fmt = style.text_format(ui, false);
                    job.append(&formatted, 0.0, fmt);
                }
            }
            Event::Code(c) => {
                if item_prefix_pending && !in_table {
                    let prefix = match list_stack.last_mut() {
                        Some(Some(n)) => {
                            let p = format!("{n}. ");
                            *n += 1;
                            p
                        }
                        _ => "• ".to_string(),
                    };
                    let fmt = InlineStyle::default().text_format(ui, false);
                    job.append(&prefix, 0.0, fmt);
                    item_prefix_pending = false;
                }
                let fmt = style.text_format(ui, true);
                job.append(&format!(" {c} "), 0.0, fmt);
            }
            Event::SoftBreak => {
                if in_code_block {
                    code_buf.push('\n');
                } else {
                    let fmt = style.text_format(ui, false);
                    job.append(" ", 0.0, fmt);
                }
            }
            Event::HardBreak => {
                if in_code_block {
                    code_buf.push('\n');
                } else {
                    let fmt = style.text_format(ui, false);
                    job.append("\n", 0.0, fmt);
                }
            }
            Event::Rule => {
                flush_job(ui, &mut job, list_stack.len(), in_blockquote, 4.0);
                ui.separator();
                ui.add_space(4.0);
            }
            Event::TaskListMarker(checked) => {
                let mark = if checked { "☑ " } else { "☐ " };
                let fmt = InlineStyle::default().text_format(ui, false);
                job.append(mark, 0.0, fmt);
                item_prefix_pending = false;
            }
            _ => {}
        }
    }

    flush_job(ui, &mut job, list_stack.len(), in_blockquote, 0.0);
}

fn render_table(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    headers: &[egui::text::LayoutJob],
    rows: &[Vec<egui::text::LayoutJob>],
) {
    let col_count = headers
        .len()
        .max(rows.iter().map(|r| r.len()).max().unwrap_or(0));
    if col_count == 0 {
        return;
    }

    let max_col_w = ((ui.available_width() - 24.0) / col_count as f32).max(90.0);
    egui::Frame::none()
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .rounding(egui::Rounding::same(6.0))
        .inner_margin(egui::Margin::symmetric(8.0, 6.0))
        .show(ui, |ui| {
            egui::Grid::new(id_salt)
                .striped(true)
                .spacing([14.0, 6.0])
                .max_col_width(max_col_w)
                .show(ui, |ui| {
                    if !headers.is_empty() {
                        for cell in headers {
                            ui.add(egui::Label::new(cell.clone()).wrap().selectable(true));
                        }
                        ui.end_row();
                    }
                    for row in rows {
                        for c in 0..col_count {
                            if let Some(cell) = row.get(c) {
                                ui.add(egui::Label::new(cell.clone()).wrap().selectable(true));
                            } else {
                                ui.label("");
                            }
                        }
                        ui.end_row();
                    }
                });
        });
    ui.add_space(6.0);
}

