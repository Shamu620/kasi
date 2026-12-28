# Kasi

**A lightning-fast C and C++ editor written in RUST 🦀**

*Kasi* is Swahili for *speed*. Open it, write code, press **Run**. That's all there is to it.

![The Kasi window with a C++ program that asked for three marks and printed their average. Numbers mark its main parts.](assets/screenshot.png)

| | |
|---|---|
| **1. Your files** | Only `.c`, `.cpp` and `.txt`, so nothing else gets in the way. Drag one onto the code to open it |
| **2. Tabs** | Drag to reorder, scroll with the wheel. A dot means unsaved |
| **3. Fast or Debug** | Fast compiles with `-O3`. Click to switch |
| **4. Run** | One click saves, compiles and runs |
| **5. Tools** | Find, terminal, all commands, settings |
| **6. Your code** | C and C++, coloured and checked as you type |
| **7. Your program** | Runs right here and reads what you type |
| **8. Status** | Language, clangd, and the memory used by Kasi + clangd |

## Why Kasi

**It launches in less than 1.5 seconds!** Some heavier editors take 15 to 20 seconds to start on the same laptop, so Kasi opens **up to 10 times faster**. You are writing code while they are still loading.

**Lightning fast after that, too.** Kasi is a native Rust program with its own drawing code. It redraws only the parts of the window that changed, so typing stays instant even in a file with 60,000 lines.

**A fraction of the memory.** Most editors support every language and carry the weight of all of them. Kasi knows two, so it stays small: **about 20 MB** for the editor in the tests. clangd, the engine behind the smart suggestions, usually adds 50 to 200 MB (though for typical code, it stays about 85MB). It goes to sleep when you leave the editor, or minimize the editor (so as to save on memory used) and light mode turns it off.

**Completion that does the heavy lifting.** This is what Kasi cares about most:

![Suggestions in C and C++, side by side](assets/screens/completion.png)

- **The useful ones come first.** In C++, `pb` gives `push_back`. In C, `s->` lists the members of your struct
- **Forgotten headers are added for you.** `mal` gives `malloc` and `#include <stdlib.h>` in C; `sor` gives `std::sort` and `#include <algorithm>` in C++. Typing it all yourself works too: `true` in C brings `#include <stdbool.h>`
- **Parameter hints** show what a function expects while you fill it in
- **Templates** for `main`, `for`, `while`, `switch`, `struct` and `class`

**Write the value first, and Kasi writes the rest.** Type `marks.for`, press Enter, and you get the right loop for the language you are in. `score.if`, `n.fori`, `x.printf` and `x.return` work the same way.

![marks.for becoming a sizeof loop in C and a range-based loop in C++](assets/screens/postfix.png)

**Simple.** One button saves, compiles and runs your program in the built-in terminal, where it can read what you type. Nothing to configure.

**Made for learners.** Mistakes are underlined while you type: hover over one to see why. Click a compiler error to go to the line. When a program crashes, Kasi says what went wrong in plain words.

![A C++ typo explained on hover, a C compiler error, and a C crash explained in plain words](assets/screens/mistakes.png)

**Critical mistakes cannot hide.** Some mistakes compile and even seem to work: a file you never close, memory you never free. Most people scroll past those warnings, so Kasi stops **before** your program runs and shows you the line and the fix. **Run anyway** is always there. Ordinary warnings stay quietly in the Problems tab.

![Kasi stopping a C program with an unclosed file and a C++ program with memory that is never freed](assets/screens/critical.png)

| Kasi stops for | |
|---|---|
| Files | `fopen` without `fclose`, closed twice, used after closing, or read without checking that it opened |
| Memory | `malloc`, `calloc`, `realloc`, `strdup` or `new` that is never freed, freed twice, used after freeing, or freed the wrong way |
| Pointers and arrays | Going past the end of an array, returning the address of a local variable, a missing `&` in `scanf` |
| Values and functions | A variable used before it has a value, dividing by zero, a missing `return`, a function that calls itself forever |

It follows each path through a function, early returns included, and stays silent when it cannot be sure. So it will not catch everything. If you meant a line to be like that, add `// kasi: ok` to it, or turn the stop off in Settings.

**Tidy code with one shortcut.** Ctrl+Shift+I fixes the spacing and indentation, in C and C++. One Ctrl+Z undoes it.

![A messy C program before and after formatting](assets/screens/format.png)

**Up to three files side by side.** Drag a tab or a file to the side of the text, or press Ctrl+`\`. And rest the pointer on any function to see what it does: one click takes you to its code.

![A C and a C++ file side by side, with a box that describes a function and a button to see its code](assets/screens/beside.png)

**Edit many lines at once, and fold away the rest.** Alt+click puts a cursor on every line you want, and Alt+drag selects a column. Click the arrow beside a function, or a block of comments, to collapse it.

![Three cursors adding = 0 to three lines of C, and a C++ file with a struct and a function collapsed](assets/screens/editing.png)

**Easy to find your way around.** Pick C, C++ or text when you make a file, right-click one in the list to delete it (it goes to the Recycle Bin), search every command with Ctrl+Shift+P, or right-click for the common ones.

![The New file box, the right-click menu and the list of commands](assets/screens/tools.png)

**Yours to dress up.** 10 themes and 8 fonts.

![Six of the ten themes, showing C and C++ code](assets/screens/themes.png)

**Stays up to date by itself.** When there is a new version, Kasi tells you. One click gets it, checks that it is exactly the file that was published, and opens Kasi again with your files as you left them, also the unsaved ones.

## What Kasi is not

Kasi is for writing C and C++ and building it on your own computer. Nothing else, on purpose:

- No plugins, extensions or marketplace
- No embedded AI! (This is one of the major features that drove me to creating this application)
- No accounts or telemetry. Kasi goes online for one thing only: asking GitHub whether there is a newer Kasi. It sends nothing about you or your code, and you can switch it off in Settings
- No other languages: it shows and opens only `.c`, `.cpp` and `.txt` files, so your folders stay tidy

## Install

1. Open the latest green run under [Actions](../../actions) and download **Kasi-Setup** (you need to be signed in to GitHub).
2. Unzip it and run `Kasi-Setup.exe`. It needs no administrator rights.
3. Press the Windows key and type **Kasi**.

If Windows says the publisher is unknown, choose **More info**, then **Run anyway**: the app is not code-signed. **Kasi-Portable** is the same app without an installer.

You also need a C/C++ compiler. Kasi finds the MinGW that comes with Code::Blocks or CLion by itself; otherwise choose its folder in Settings.

## Keys

| | |
|---|---|
| Run (save, compile, run) | F5 or F9 |
| Stop | Shift+F5 |
| New file | Ctrl+N |
| All commands | Ctrl+Shift+P |
| Terminal / Problems / Files | Ctrl+` / Ctrl+Shift+M / Ctrl+B |
| Suggestions now | Ctrl+Space |
| Format code / Rename a variable or function | Ctrl+Shift+I / F2 |
| Go to definition / back | F12 or Ctrl+click / Alt+Left |
| Find / Replace / Go to line | Ctrl+F / Ctrl+H / Ctrl+G |
| Comment / Duplicate / Delete line | Ctrl+/ / Ctrl+D / Ctrl+Shift+K |
| Move line | Alt+Up, Alt+Down |
| More cursors | Alt+click, or Ctrl+Alt+Up / Ctrl+Alt+Down. Esc goes back to one |
| Select a column | Alt+drag |
| Select next / all same words | Alt+J / Ctrl+Shift+L |
| File beside this one / only this file | Ctrl+`\` / Ctrl+Shift+`\` |
| Go to the first, second or third file on screen | Ctrl+1, Ctrl+2, Ctrl+3 |
| Collapse / expand block | Ctrl+Shift+[ / Ctrl+Shift+] |
| Settings (10 themes, 8 fonts) | Ctrl+, |

In the suggestion list, Enter inserts and Tab also replaces the rest of the word.

## How programs are compiled

**Fast**, the default, uses `-O3 -march=native` with warnings on, as C17 or C++17. On Windows it adds `-mno-avx`, because GCC there can crash programs that use AVX. `-ffast-math` is left out because it changes the results of floating-point sums. **Debug** uses `-O0 -g`; click the button next to Run to switch.

One file is compiled at a time. Programs with several source files are not supported yet.

## Building Kasi

Every push builds and tests it on Windows. To build it yourself, install [Rust](https://rustup.rs), Microsoft's C++ Build Tools and [Python](https://www.python.org), then run `build-windows.bat`. Run the tests with `cargo test`.

| File | What it does |
|---|---|
| `src/complete.rs` | Suggestions and their order |
| `src/buffer.rs`, `src/syntax.rs`, `src/fold.rs` | Text, cursors, undo, highlighting and collapsing |
| `src/hover.rs` | What the box over a name says |
| `src/update.rs` | Finding, checking and starting updates |
| `src/clib.rs` | The C library's names and their headers |
| `src/checks.rs` | Critical mistakes |
| `src/lsp.rs`, `src/toolchain.rs`, `src/term.rs` | clangd, the compiler and the terminal |
| `src/raster.rs`, `src/window.rs` | Drawing and the window |
| `src/app.rs`, `src/view.rs`, `src/ui.rs`, `src/theme.rs` | The interface |

Settings, and backups of unsaved work, are kept in `%APPDATA%\Kasi`.

Kasi ships with clangd from the LLVM project (Apache 2.0 with LLVM exceptions) and with fonts under the licences in `FONT-LICENSES.txt`.
