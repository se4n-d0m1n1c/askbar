# askbar

A small popup for quick questions: press a hotkey, ask, get a short answer.
Made for "what's the command for…" moments. Written in Rust + GTK4, ~60–70 MB RAM.

## Use

| Key | Action |
|-----|--------|
| `Super+/` | show / hide (runs `askbar`) |
| `Enter` | ask |
| `Ctrl+C` | copy the first command (or the whole answer) |
| click a command | copy it |
| `Esc` / click outside | hide |

From a terminal: `askbar --ask "how do I extract a tar.gz"`

## Setup

Edit `~/.config/askbar/config.toml` (created on first run). Any OpenAI-compatible
API works: Ollama, LM Studio, llama.cpp, 9router, OpenRouter, Groq, … plus Claude's
native API (`kind = "anthropic"`). Add several `[profiles.*]` and pick one with `active`.

## Install (Cinnamon / X11)

```sh
cargo build --release
install -m755 target/release/askbar ~/.local/bin/askbar
```

- Autostart: `~/.config/autostart/askbar.desktop` running `askbar --background`
- Hotkey: Cinnamon *Keyboard → Shortcuts → Custom* running `~/.local/bin/askbar`

## Notes

- X11 only for now. `src/x11.rs` is the only X11-specific code; Wayland would swap
  it for gtk4-layer-shell.
- GPU rendering is turned off on purpose (`GDK_DISABLE=gl`). For a text popup it
  saves ~60 MB of Mesa/LLVM.
