# PromptBuilder

A lightweight native desktop GUI (Rust + `egui`) for getting fast, reliable results from locally hosted Ollama models on constrained hardware. Instead of heavy agent wrappers, PromptBuilder lets you hand-pick exact files/line ranges, write terse outline prompts, and keep context tight.

## Features

* **Ollama Integration:** Connect to any local or remote Ollama URL, refresh available models, switch models between turns, and stream responses with a **Stop** button.
* **Project File Tree:** Browse a project folder, check files to include, specify optional line ranges (`start-end`), and monitor approximate token counts.
* **Outline Prompt Editor:** Build structured, direct bullet-point prompts with keyboard navigation.
* **Collapsible Standing Rules:** Auto-saved to disk with defaults using an XML protocol (`<file>`, `<list>`, `<edit>`, `<write>`).
* **Auto-Fetch Directives:** Automatically fulfills `<list>` and `<file>` requests from the model (capped at 3 rounds per turn).
* **Apply & Save Changes:** One-click **Apply** for `<edit>` (`SEARCH/REPLACE`) and `<write>` blocks, plus **Save As...** for file outputs.
* **Copy to Clipboard:** Copy the composed prompt (with or without Standing Rules) to paste into external LLMs.
* **Persistent Conversations:** Switch between, create, clear, or delete saved chat histories.
* **Theme & Zoom:** Light/dark mode toggle and UI scaling, persisted in `config.json`.

## Prerequisites

* [Rust toolchain](https://rustup.rs/) (`cargo`)
* A running [Ollama](https://ollama.com/) instance (local or remote)

## Running

```zsh
cargo run
```

For an optimized release binary:

```zsh
cargo build --release
./target/release/promptbuilder
```

## Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Enter` | Add a new outline item below |
| `Tab` / `Shift+Tab` | Indent / outdent current outline item |
| `Up` / `Down` | Move between outline items |
| `Backspace` (on empty item) | Remove item and focus previous |
| `Cmd+Enter` / `Ctrl+Enter` | Send prompt |
| `Cmd+` / `Cmd-` / `Cmd+0` | Zoom UI in / out / reset (`Ctrl` on Windows/Linux) |

## Data Locations

* **Config (`config.json`):** Stored in your OS config directory (e.g., `~/Library/Application Support/promptbuilder/` on macOS).
* **Conversations:** Stored as JSON files in your OS local data directory under `promptbuilder/conversations/`.