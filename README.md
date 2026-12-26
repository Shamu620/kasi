# Kasi

A fast, light editor for C and C++ only. No AI, no accounts, no telemetry, and no network access.

## Get the Windows app

**With GitHub (nothing to install).** Put this folder in a new GitHub repository. The *Build Kasi for Windows* action starts by itself, tests everything on Windows, and leaves **Kasi-Windows** under *Actions > the latest run > Artifacts*. Unzip it anywhere and open `Kasi.exe`.

**On your own computer.** Install [Rust](https://rustup.rs) and [Python](https://www.python.org), then double-click `build-windows.bat`.

You also need a C/C++ compiler. The MinGW that comes with Code::Blocks or CLion is found by itself; otherwise choose its folder in Settings.

## Keys

| | |
|---|---|
| Run (save, compile, run) | F5 or F9 |
| Stop | Shift+F5 |
| All commands | Ctrl+Shift+P |
| Terminal / Problems / Files | Ctrl+` / Ctrl+Shift+M / Ctrl+B |
| Suggestions now | Ctrl+Space |
| Go to definition / back | F12 or Ctrl+click / Alt+Left |
| Find / Replace / Go to line | Ctrl+F / Ctrl+H / Ctrl+G |
| Comment / Duplicate / Delete line | Ctrl+/ / Ctrl+D / Ctrl+Shift+K |
| Move line | Alt+Up, Alt+Down |
| Settings | Ctrl+, |

In the suggestion list, Enter inserts and Tab also replaces the rest of the word.
After a dot, try `value.if`, `list.for`, `n.fori`, `x.printf` or `x.return`.

## How programs are compiled

Fast (the default): `-O3 -march=native -Wall -Wextra`, C++17 or C17. On Windows AVX is switched off (`-mno-avx`), because GCC there can crash programs that use it. `-ffast-math` is not used, because it changes the results of floating-point sums. Debug uses `-O0 -g`.

One file is compiled at a time; projects with several source files are not supported yet.

## Where things are

`src/buffer.rs` text and undo, `src/syntax.rs` highlighting, `src/complete.rs` suggestions and ranking, `src/lsp.rs` clangd, `src/toolchain.rs` compiler, `src/term.rs` terminal, `src/app.rs` and `src/view.rs` the window, `src/theme.rs` themes and fonts. Settings and backups of unsaved work are in `%APPDATA%\Kasi`.

Tests: `cargo test`.

Kasi ships with clangd from the LLVM project (Apache 2.0 with LLVM exceptions) and fonts listed in `FONT-LICENSES.txt`.
