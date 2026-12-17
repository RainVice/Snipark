# Snipark

**Snipark** is a fast, local-first, keyboard-driven desktop clipboard manager built with **Rust** and **GPUI** for **Windows** and **macOS**.

## Features (M1–M4 Local Release)

- **Instant Local Capture**: Native Win32 (`WM_CLIPBOARDUPDATE` + `OpenClipboard` exponential backoff) and macOS (`NSPasteboard.changeCount`) listeners with format-priority whitelisting to avoid delayed-rendering freezes.
- **Provenance Tracking**: Records source application with explicit confidence badges (`Exact`, `Inferred`, `Unknown`), including elevated Windows processes via `PROCESS_QUERY_LIMITED_INFORMATION`.
- **Keyboard-First Floating Workbench**: Summon at the text caret (`Ctrl + \`` on both Windows and macOS), filter by category, multi-term CJK/English search, and source app, then paste (`Enter`) or paste plain text (`Shift + Enter`).
- **Dual-Window Anchored Preview Bubble**: Independent borderless side preview window anchored to the selected row with right → left → embedded fallback, image decode budget protection, live local file status, and zero blur-dismiss interference.
- **Privacy & Storage Control**: Default full local capture with OS sensitive-item tagging (`is_sensitive`), optional skip-sensitive toggle, app blacklist, timed/manual pause, single-item size circuit breaker, and 4-dimensional retention limits with prune preview.
- **On-Demand Translation**: Optional OpenAI-compatible translation right inside the preview bubble (`Ctrl/Cmd + T`) with strict offline mode, first-use consent, sensitive-item secondary confirmation, and OS Keychain / Credential Manager secret storage.
- **Bilingual Live i18n**: Built-in Simplified Chinese (`zh-CN`) and English (`en-US`), following OS locale by default and switching live across main panel, preview bubble, settings, and tray menu without restarting.

## Architecture

```text
crates/
├── snipark-domain        # Pure models, classifier, settings, keybindings, geometry
├── snipark-i18n          # Static zh-CN / en-US dictionary + CI key/placeholder parity test
├── snipark-storage       # SQLite (WAL + FTS5 + CJK search), atomic attachments, OS keyring
├── snipark-translation   # On-demand OpenAI-compatible HTTP client with privacy/offline gates
├── snipark-application   # Unified ingest, echo suppression, multi-monitor positioner, sessions
├── snipark-platform      # Isolated Win32 & AppKit adapters, tray, global hotkeys, single instance
├── snipark-ui            # GPUI 0.3.0 views, IME TextInput, ThemeTokens, dual-window coordinator
└── snipark-desktop       # Binary entry point (`snipark`)
```

See [DESIGN.md](DESIGN.md) and [`doc/`](doc/) for product, interaction, theme, architecture, and verification specifications.

## Building & Testing

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --workspace --release --locked
```

> **Note:** CI artifacts are unsigned development/preview packages unless signed with your own Apple Developer / Windows Authenticode certificate.
