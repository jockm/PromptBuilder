# PromptBuilder

A lightweight, native Rust (`egui`) desktop workbench for building structured LLM prompts from a local codebase, streaming responses from **Ollama** or **llamafile / OpenAI-compatible** servers, executing approved commands with live output pruning, and applying code changes safely with diff previews and undo.

## Screenshot 

![App Screenshot](screenshots/screenshot.png)

## Motivation
This project came from an attempts to use [Ollama](https://ollama.com) and [Llamafile](https://docs.mozilla.ai/llamafile) to supppliment paid LLM usage.  After trying OpenCode, Aider, and others it became clear the more successful approach on limited hardware would be to create as thin of a shell as possible between the user and the LLM. Since llamafile is OpenAI compatible, support for OpenAI came along "for free".  It attempts to encourage the user to write simpler, more directed, outline prompts, formalizes how replies should be presented, keeps the user in control of writing files to disk, and what commands can be run on the local system.

The experiment proved to be reasonably successful, so more features and niceties were added, and the project is shared with the world under a a [BSD 2-Clause License](LICENSE). 

## Features

### Backends & Authentication

* **Backend Switcher (`Ollama` | `llamafile / OpenAI`):** Switch cleanly between Ollama and any OpenAI-compatible server (`llamafile`, `llama-server`, LM Studio, etc.) with separate persisted URLs.
* **Live Server Status:** Polls `/api/ps` on Ollama (VRAM %, size, context length, plus one-click **Unload**) and `/props` / `/health` on `llamafile` / `llama.cpp` servers.
* **Streaming & Metrics:** Streams responses live with `<think>` / `reasoning_content` support and per-message token speed, prompt size, and KV-cache hit metrics.
* **Cross-Platform Completion Notifications:** Persisted **Notify** toggle requests OS window attention (Dock bounce on macOS, taskbar flash on Windows/Linux) when a streaming response finishes while PromptBuilder is unfocused.
* **Secure Per-URL API Keys:** Optional `Authorization: Bearer <key>` authentication stored in your OS's native credential store (**macOS Keychain**, **Windows Credential Manager**, or **Linux Secret Service**) — never written to `config.json`.
* **Non-Exposing Key Linking:** Reuse a saved key from another URL via the **Own key / Use: `<url>`** selector; the key is read directly from the OS Keychain in memory and never displayed on screen.

### Transcript, Markdown, Math & Syntax Highlighting

* **Hide Thinking (`<think>`):** Persisted **Hide Thinking** toggle collapses `<think>...</think>` blocks (including active streaming thoughts) into per-message `Thinking (~Nt)` disclosures while keeping full history intact and copying only the visible answer.
* **Markdown Preview vs. Raw Toggle:** Persisted **Markdown** toggle renders assistant replies with headings, bold/italic/strikethrough, inline code, blockquotes, horizontal rules, nested lists, GFM tables, and fenced code blocks. Use the per-message **Raw / MD** button to inspect the exact raw text or XML on any individual reply.
* **Unicode & Display Math Rendering:** Converts inline `$...$` expressions (subscripts, superscripts, fractions, square roots, Greek letters, and math operators) cleanly before Markdown parsing, and renders `$$...$$` display equations in centered, framed blocks with raw LaTeX hover tooltips.
* **Syntax Highlighting (`syntect`):** Persisted **Syntax** toggle highlights fenced code blocks and `<write>`, `<edit>`, and `<run>` directive bodies using the `lang="..."` attribute (falling back to the file extension when omitted) and automatically adapts to Light (`InspiredGitHub`) and Dark (`base16-ocean.dark`) themes.

### Interactive Command Execution (`<run>`)

* **Human-in-the-Loop Run Cards:** When the model emits a `<run>` block (single command or multi-line shell script, with optional `after="..."` and `lines="N"` hints), PromptBuilder renders an interactive **Run Command** card directly below the reply.
* **Audit & Execute Safely:** Edit the command or script inline before clicking **Run** (always locked to the active project root, with `#!` shebang support on Unix and PowerShell on Windows), watch live streaming output, or click **Kill** to stop a hanging process.
* **App-Side Output Pruning:** Adjust output filtering *after* execution without re-running the command—choose **Tail `N`**, **Head `N`**, **After Match** (`"search string"` + `N` lines with overlapping window merging and case-insensitive toggle), or **Full**.
* **Structured `<output>` Feedback:** Send the pruned slice straight back to the model (**Send Output**), insert it into your prompt outline to add notes (**Insert**), or **Copy** it wrapped in `<output cmd="..." exit="...">...</output>`.

### Prompt Composer & Project Tree

* **`.gitignore`-Aware File Tree:** Browse any project folder with case-insensitive alphabetical sorting (directories grouped first), per-file approximate token counts (`~Nt`), and optional `start-end` line ranges.
* **Collapsible Project Files Bar:** Open folders directly from the **Project Files** header and collapse the tree to expand the **Prompt Outline** area while keeping a `(N selected)` badge visible.
* **Keyboard-First Prompt Outline:** Build hierarchical bullet instructions with `Enter` (add item), `Tab` / `Shift+Tab` (indent/outdent), `↑` / `↓` (navigate), `Backspace` on empty items (remove), and `⌘+Enter` / `Ctrl+Enter` (send).
* **Standing Rules & Presets:** Built-in presets (`Coding (XML)` with `<write>`, `<edit>`, and `<run>` rules, `Code Review`, `Plain Chat`) plus custom saved presets, with an **Include Rules** toggle that applies to both **Copy** and **Send**.
* **Model Options:** Configure `Temperature`, `Repeat Penalty`, `Max Tokens`, and a one-click **Coding Preset** (plus Ollama-specific `num_ctx` and `Think` controls).

### Directives, Code Editing & External LLMs

* **File/Directory Directives (`<file>`, `<list>`):** Toggle **Auto-fetch** to automatically fulfill model file requests (up to 3 rounds), or uncheck it to approve manually with **Fulfill & Send** / **Fulfill & Copy**.
* **Diff Preview & Undo (`<edit>`, `<write>`):** Preview `SEARCH/REPLACE` edits and file writes in a modal before applying, with one-click **Undo Apply** in the footer and **Save As...** for generated files.
* **External LLM Workflow:** Use **Copy** to grab the composed prompt and **Paste Reply...** to bring responses from web LLMs into the transcript with full directive/apply/run support.

### Interface & History

* **Persistent Conversations:** Switch, create, clear, or delete conversations from the right-justified header bar, and **Rewind** or delete individual messages.
* **Custom Theme & Native Typography:** Loads native OS UI and monospace fonts with refined light/dark palettes, card-based transcript messages (`YOU` / `LLM` badges), clean panel resize bounds, and zoom controls (`A-` / `100%` / `A+`).

## Getting Started

### Prerequisites

* [Rust toolchain](https://rustup.rs/) (`cargo`)
* A running **Ollama** instance (`http://localhost:11434`) or **llamafile / OpenAI-compatible** server (`http://127.0.0.1:8080`)

### Build & Run

```zsh
cargo run --release
```

### Connecting to a Remote `llamafile` / `llama-server`

Start the server bound to `0.0.0.0` (with an optional `--api-key`):

```zsh
./llama-server -m your-model.gguf --host 0.0.0.0 --port 8080 --ctx-size 16384 --api-key "your-secret-key"
```

In PromptBuilder, select **llamafile / OpenAI**, enter `http://<host>:8080`, paste the key into **API Key** and click **Save**, then click **Refresh**.

## Project Structure

```text
src/
├── main.rs        # Application entry point & window setup
├── app.rs         # Main egui UI, state management, Run Cards, and async worker loop
├── config.rs      # Persisted AppConfig, rule presets, and model options
├── secrets.rs     # Native OS Keychain / Credential Manager API key storage
├── ollama.rs      # HTTP & SSE streaming clients (Ollama + OpenAI-compatible)
├── directives.rs  # <file>, <list>, <edit>, <write>, <run> parsing, preview, apply, undo
├── runner.rs      # Background shell command runner, live capture, and output pruner
├── markdown.rs    # pulldown-cmark Markdown, GFM table, math, and directive renderer
├── highlight.rs   # Cached syntect syntax highlighting (light/dark theme synced)
├── tree.rs        # .gitignore-aware, case-insensitively sorted file tree
├── history.rs     # Conversation persistence
└── theme.rs       # Native font loading, light/dark palettes, and UI styling
```

## Configuration & Data Locations

* **Config:** `~/Library/Application Support/promptbuilder/config.json` (macOS) / `%APPDATA%\promptbuilder\config.json` (Windows) / `~/.config/promptbuilder/config.json` (Linux)
* **API Keys:** Stored securely under service `promptbuilder-api-keys` in macOS Keychain, Windows Credential Manager, or Linux Secret Service.

## LLM Use
In the interest of full disclosure: Google Gemini was used heavily in the creation of  PromptBuilder. Normally there is a lot more human oversight, but this was a weekend experiment; so very little of the code has been hand reviewed at this point. This may change in the future, in which case this message will be revised.
