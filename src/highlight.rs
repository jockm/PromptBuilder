use std::sync::OnceLock;

#[cfg(feature = "gui")]
use eframe::egui;
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, ThemeSet};
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;

static SYNTAX_SET: OnceLock<SyntaxSet> = OnceLock::new();
static THEME_SET: OnceLock<ThemeSet> = OnceLock::new();

fn syntax_set() -> &'static SyntaxSet {
    SYNTAX_SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

fn theme_set() -> &'static ThemeSet {
    THEME_SET.get_or_init(ThemeSet::load_defaults)
}

fn normalize_token(lang: &str) -> &str {
    let token = lang.trim().split_whitespace().next().unwrap_or("");
    match token.to_ascii_lowercase().as_str() {
        "rust" | "rs" => "rs",
        "python" | "py" => "py",
        "javascript" | "js" | "jsx" => "js",
        "typescript" | "ts" | "tsx" => "js",
        "c" | "h" => "c",
        "cpp" | "c++" | "cc" | "cxx" | "hpp" => "cpp",
        "bash" | "sh" | "zsh" | "shell" => "sh",
        "markdown" | "md" => "md",
        "yaml" | "yml" => "yaml",
        "html" | "htm" => "html",
        "xml" | "svg" => "xml",
        "json" => "json",
        "css" => "css",
        "go" | "golang" => "go",
        "java" => "java",
        "sql" => "sql",
        _ => token,
    }
}

/// Highlight `code` using syntect if `lang` matches a known syntax.
/// Returns `None` for unrecognized languages so the caller falls back to plain monospace.
#[cfg(feature = "gui")]
pub fn highlight_code(code: &str, lang: &str, dark_mode: bool) -> Option<egui::text::LayoutJob> {
    let ss = syntax_set();
    let token = normalize_token(lang);
    if token.is_empty() {
        return None;
    }

    let syntax = ss
        .find_syntax_by_token(token)
        .or_else(|| ss.find_syntax_by_name(lang.trim()))?;

    let ts = theme_set();
    let preferred = if dark_mode {
        "base16-ocean.dark"
    } else {
        "InspiredGitHub"
    };
    let theme = ts
        .themes
        .get(preferred)
        .or_else(|| ts.themes.values().next())?;

    let mut h = HighlightLines::new(syntax, theme);
    let mut job = egui::text::LayoutJob::default();
    let font_id = egui::FontId::monospace(13.0);

    for line in LinesWithEndings::from(code) {
        let ranges = h.highlight_line(line, ss).ok()?;
        for (style, piece) in ranges {
            let color = egui::Color32::from_rgb(
                style.foreground.r,
                style.foreground.g,
                style.foreground.b,
            );
            let italics = style.font_style.contains(FontStyle::ITALIC);
            let underline = if style.font_style.contains(FontStyle::UNDERLINE) {
                egui::Stroke::new(1.0_f32, color)
            } else {
                egui::Stroke::NONE
            };
            job.append(
                piece,
                0.0,
                egui::TextFormat {
                    font_id: font_id.clone(),
                    color,
                    italics,
                    underline,
                    ..Default::default()
                },
            );
        }
    }

    Some(job)
}

/// Highlight `code` using syntect into ratatui `Line`s (for TUI mode).
/// Returns `None` for unrecognized languages so the caller falls back to plain text.
#[cfg(feature = "tui")]
pub fn highlight_code_ratatui(
    code: &str,
    lang: &str,
    dark_mode: bool,
) -> Option<Vec<ratatui::text::Line<'static>>> {
    let ss = syntax_set();
    let token = normalize_token(lang);
    if token.is_empty() {
        return None;
    }

    let syntax = ss
        .find_syntax_by_token(token)
        .or_else(|| ss.find_syntax_by_name(lang.trim()))?;

    let ts = theme_set();
    let preferred = if dark_mode {
        "base16-ocean.dark"
    } else {
        "InspiredGitHub"
    };
    let theme = ts
        .themes
        .get(preferred)
        .or_else(|| ts.themes.values().next())?;

    let mut h = HighlightLines::new(syntax, theme);
    let mut lines = Vec::new();

    for raw_line in LinesWithEndings::from(code) {
        let ranges = h.highlight_line(raw_line, ss).ok()?;
        let mut spans = Vec::with_capacity(ranges.len());
        for (style, piece) in ranges {
            let text = piece.trim_end_matches(['\r', '\n']);
            if text.is_empty() {
                continue;
            }
            let mut rstyle = ratatui::style::Style::default().fg(ratatui::style::Color::Rgb(
                style.foreground.r,
                style.foreground.g,
                style.foreground.b,
            ));
            if style.font_style.contains(FontStyle::ITALIC) {
                rstyle = rstyle.add_modifier(ratatui::style::Modifier::ITALIC);
            }
            if style.font_style.contains(FontStyle::BOLD) {
                rstyle = rstyle.add_modifier(ratatui::style::Modifier::BOLD);
            }
            if style.font_style.contains(FontStyle::UNDERLINE) {
                rstyle = rstyle.add_modifier(ratatui::style::Modifier::UNDERLINED);
            }
            spans.push(ratatui::text::Span::styled(text.to_string(), rstyle));
        }
        lines.push(ratatui::text::Line::from(spans));
    }

    Some(lines)
}
