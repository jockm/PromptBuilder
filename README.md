# PromptBuilder 0.2

A lightweight native desktop GUI (Rust + `egui`) for getting fast, reliable results from locally hosted Ollama models on constrained hardware. Instead of heavy agent wrappers, PromptBuilder lets you hand-pick exact files and line ranges, write terse outline prompts, control Ollama sampling/context settings directly, and keep context tight.

## Features

### Ollama Integration & Live Telemetry
* **Flexible Connection:** Connect to any local or remote Ollama URL, refresh available models, and switch models between turns.
* **Live `/api/ps` Status Strip:** Displays currently loaded models in memory, including GPU/CPU offload percentage, size in GB, and active `context_length`.
* **One-Click Unload:** Immediately free RAM/VRAM (`keep_alive: 0`) with the **Unload** button next to the model selector.
* **True Socket Cancellation:** Clicking **Stop** immediately aborts the async request and closes the HTTP connection—even during prompt prefill.
* **Real Speed & KV-Cache Metrics:** Parses Ollama's final stream chunk to display actual generation speed (`tok/s`), prompt token counts, **KV-cache hit %**, and model load time in both the footer and individual transcript replies.

### Model Options
A collapsible **Model Options** panel (persisted in `config.json`) lets you tune Ollama per-request:
* **Context Window (`num_ctx`):** Choose `Default` or explicitly set `4096` through `65536`.
* **Thinking Mode (`think`):** Toggle `Auto`, `Off`, `On`, `Low`, `Medium`, or `High` for reasoning models.
* **Sampling Controls:** Enable and adjust `temperature`, `repeat_penalty`, and `num_predict` (max output tokens), or apply the one-click **Coding Preset** (`temp: 0.2`, `repeat_penalty: 1.15`, `num_ctx: 8192`).

### Standing Rules & Presets
* **Built-In Presets:** Switch between **Coding (XML)** (includes a plain-text gatekeeping rule for general questions), **Code Review**, and **Plain Chat**.
* **Custom Presets:** Edit rules directly (auto-saved to disk) or save new named presets with **+ Save As**.
* **Include Rules Toggle:** Controls whether Standing Rules are attached on **both Copy and Send**.

### Project File Tree & Outline Editor
* **`.gitignore`-Aware Full-Width Tree:** Respects `.gitignore`, global gitignore, and `.git/info/exclude`, with a `↻` rescan button, checkboxes, optional line ranges (`start-end`), and right-aligned token estimates.
* **Outline Prompt Editor:** Write structured, direct bullet-point instructions with full keyboard navigation.
* **Auto-Fetch Directives:** Automatically fulfills `<list>` and `<file>` requests from the model (capped at 3 round-trips per turn).

### Diff Preview, Apply & Undo
* **Color-Coded Diff Preview:** Clicking **Apply (N)** on an assistant reply containing `<edit>` (`SEARCH/REPLACE`) or `<write>` blocks opens a preview modal showing matched/unmatched edits and file overwrites before touching disk.
* **Undo Apply:** Every applied batch records a snapshot; click **Undo Apply** in the footer to restore modified files or remove newly created ones.
* **Save As...:** Save individual file outputs directly via a native file dialog rooted in your open project folder.

### External LLM Workflow (Copy & Paste Reply)
* **Copy:** Copies the exact outgoing prompt (with or without Standing Rules) to the clipboard so you can paste it into an external LLM (such as the Gemini web app).
* **Paste Reply...:** Located in the bottom footer, this modal lets you paste an external LLM's response back into the transcript—optionally recording your current outline and selected files as the `YOU` turn first—so you can keep history unified and still use **Apply** / **Save As...** on the response.

### Transcript, History & UI
* **Transcript Controls:** Dotted dividers separate prompts from replies; heavy double dividers separate turns. Each message includes **Copy**, **Rewind** (prune from that message onward), and **×** (delete single message).
* **Persistent Conversations:** Switch between, create (**New**), **Clear**, or **Delete** saved chat histories.
* **Theme & Zoom:** Light/Dark mode toggle and `A-` / `100%` / `A+` scaling in the footer, saved to `config.json`.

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
| `Enter` | Add a new outline item below and focus it |
| `Tab` / `Shift+Tab` | Indent / outdent current outline item |
| `Up` / `Down` | Move focus between outline items |
| `Backspace` (on empty item) | Remove item and focus previous |
| `Cmd+Enter` / `Ctrl+Enter` | Send prompt |
| `Cmd+` / `Cmd-` / `Cmd+0` | Zoom UI in / out / reset (`Ctrl` on Windows/Linux) |

## Data Locations

* **Config (`config.json`):** Stored in your OS config directory (e.g., `~/Library/Application Support/promptbuilder/` on macOS).
* **Conversations:** Stored as JSON files in your OS local data directory under `promptbuilder/conversations/`.