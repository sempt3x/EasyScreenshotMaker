# EasyScreenShot

A lightweight screenshot and annotation tool for Windows, written in Rust with
[egui](https://github.com/emilk/egui).

Press `Print`, select an area, mark it up with arrows, text, numbered steps or
blur, then save it or copy it to the clipboard.

## Features

- **Capture**
  - Region (on a frozen image of the desktop), full screen (all monitors) or the active window
  - Global hotkeys that work in every application
  - Runs in the notification area (tray), can start with Windows
- **Annotate**
  - Rectangle, ellipse, X mark, line, arrow, freehand
  - Text, text boxes, speech bubbles, numbered step labels
  - Highlighter, blur / pixelate for sensitive content
  - Color picker, crop, rotate and flip
  - Unlimited undo / redo
- **Layers:** every shape is a layer: show/hide, lock, rename, reorder by drag & drop
- **Tabs:** several images open at once; drag shapes from one tab to another
- **Files**
  - Open PNG, JPEG, BMP, GIF, WebP, TIFF and PSD
  - Save as PNG, JPEG, BMP or PSD. PSD files keep the annotations as editable
    shapes, so you can reopen them and change them later
  - Paste and copy images through the clipboard, open files by drag & drop, print
- **Settings:** light / dark / system theme, start-up options, every keyboard
  shortcut can be changed

## Installation

There are no prebuilt binaries yet, so build it from source.

Requirements:

- Windows 10 or 11
- [Rust](https://rustup.rs/) 1.85 or newer, with the MSVC toolchain
  (`x86_64-pc-windows-msvc`, which needs the Visual Studio Build Tools)

```sh
git clone https://github.com/sempt3x/EasyScreenShot.git
cd EasyScreenShot
cargo build --release
```

The program is then at `target\release\easyscreenshot.exe`. It is a single
file and needs no installer.

> macOS and Linux builds use the `xcap` crate for capturing and should compile,
> but they are not tested. Windows is the supported platform.

## Usage

Start `easyscreenshot.exe`. It sits in the notification area and waits for the
capture hotkeys:

| Keys | Action |
|---|---|
| `Print` | Capture a region |
| `Ctrl+Print` | Capture the full screen |
| `Alt+Print` | Capture the active window |

The capture opens in the editor. The most important shortcuts there:

| Keys | Action |
|---|---|
| `V` | Select / move |
| `R` / `E` / `L` / `A` | Rectangle / ellipse / line / arrow |
| `T` / `B` / `S` | Text / speech bubble / step label |
| `H` / `X` | Highlight / blur or pixelate |
| `C`, then `Enter` | Crop |
| `Ctrl+S` / `Ctrl+Shift+S` | Save / save as |
| `Ctrl+C` / `Ctrl+V` | Copy image / paste image |
| `Ctrl+Z` / `Ctrl+Y` | Undo / redo |
| `F7` | Layers panel |
| `Ctrl+,` | Settings |

Hold `Shift` while drawing for squares, circles and 45° lines. The tooltips in
the toolbar show every shortcut, and all of them can be changed under
Settings → Keyboard shortcuts.

Settings and the log file (`app.log`) are stored in `%APPDATA%\EasyScreenShot`.

## Development

```sh
cargo run            # debug build
cargo test           # unit and integration tests
```

The UI code lives in `src/ui/`; everything else (editor model, capture,
rendering, PSD reading and writing) is independent of the UI and testable
without a window.

## License

EasyScreenShot is released under the [MIT License](LICENSE).

It uses many open-source libraries; their licenses are listed in
[THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md).
