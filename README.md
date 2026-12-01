<p align="center">
  <img src="assets/logo.svg" alt="EasyScreenShotMaker logo" width="128" height="128">
</p>

<h1 align="center"><b>EasyScreenShotMaker</b></h1>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT"></a>
  <a href="https://github.com/sempt3x/EasyScreenshotMaker/releases"><img src="https://img.shields.io/github/v/release/sempt3x/EasyScreenshotMaker" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/platform-Windows-0078D6.svg" alt="Platform: Windows">
  <img src="https://img.shields.io/badge/rust-1.85%2B-orange.svg" alt="Rust 1.85+">
</p>

A lightweight screenshot and annotation tool for Windows, written in
[Rust](https://www.rust-lang.org/) with [egui](https://github.com/emilk/egui).

> This program was written with the help of **Claude Opus 5.5**, Anthropic's
> AI model, using [Claude Code](https://claude.com/claude-code).

Press `Print`, select an area, mark it up with arrows, text, numbered steps or
blur, then save it or copy it to the clipboard.

<p align="center">
  <img src="docs/screenshots/annotated.png" alt="A screenshot annotated with EasyScreenShotMaker: blurred API key, highlight, rectangle, ellipse, speech bubble and numbered steps" width="787">
</p>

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

## Screenshots

<p align="center">
  <img src="docs/screenshots/editor.png" alt="The editor: toolbar, tools, tabs, canvas and layers panel" width="800"><br>
  <sub>The editor (dark theme): tools on the left, tabs above the canvas, every shape a layer on the right</sub>
</p>

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/options-bar.png" alt="A selected speech bubble with its options bar"><br>
      <sub>Select a shape to change its color, border, font and opacity</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/light-theme.png" alt="The editor in the light theme"><br>
      <sub>Light, dark or system theme</sub>
    </td>
  </tr>
  <tr>
    <td align="center" colspan="2">
      <img src="docs/screenshots/settings.png" alt="Settings: keyboard shortcuts" width="460"><br>
      <sub>Every keyboard shortcut can be changed</sub>
    </td>
  </tr>
</table>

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
Settings → Keyboard shortcuts. The full list is in
[docs/hotkeys.md](docs/hotkeys.md).

Settings and the log file (`app.log`) are stored in `%APPDATA%\EasyScreenShotMaker`. The open tabs kept across restarts are stored in
`%LOCALAPPDATA%\EasyScreenShotMaker\session`, so they do not travel with a
roaming profile.

## Installation

### Prebuilt binary

Download the latest `EasyScreenShotMaker-<version>-windows-x64.zip` from the
[Releases](https://github.com/sempt3x/EasyScreenshotMaker/releases) page,
unpack it and start `easyscreenshot.exe`. The archive also contains the
license files.

### Build from source

Requirements:

- Windows 10 or 11
- [Rust](https://rustup.rs/) 1.85 or newer, with the MSVC toolchain
  (`x86_64-pc-windows-msvc`, which needs the Visual Studio Build Tools)

```sh
git clone https://github.com/sempt3x/EasyScreenshotMaker.git
cd EasyScreenshotMaker
cargo build --release
```

The program is then at `target\release\easyscreenshot.exe`. It is a single
file and needs no installer.

> macOS and Linux builds use the `xcap` crate for capturing and should compile,
> but they are not tested. Windows is the supported platform.

## Development

```sh
cargo run            # debug build
cargo test           # unit and integration tests
```

### Releases

Every push to `main` and every pull request is built and tested by
`.github/workflows/ci.yml`. Releases are built by
`.github/workflows/release.yml`: pushing a version tag runs the tests, builds
the Windows binary, packs it together with `LICENSE`,
`THIRD-PARTY-LICENSES.md` and `README.md` into a zip and publishes it as a
GitHub release together with a SHA-256 checksum file:

```sh
git tag v0.1.0
git push origin v0.1.0
```

The UI code lives in `src/ui/`; everything else (editor model, capture,
rendering, PSD reading and writing) is independent of the UI and testable
without a window.

## Security

Please report security problems privately, see [SECURITY.md](SECURITY.md).

## Disclaimer

EasyScreenShotMaker is provided **"as is", without warranty of any kind**,
express or implied. Use it at your own risk. The authors are not liable for
any damage or loss of data resulting from its use (see the [LICENSE](LICENSE)
for the full terms).

- **Blur and pixelate are not a guarantee of privacy.** Depending on the
  strength used, blurred or pixelated text can sometimes be reconstructed.
  For passwords, keys and other secrets, cover the area with a filled
  rectangle, or crop it away, before you share an image. In a saved PSD file
  the annotations stay editable, so the original pixels under a blur are
  still in the file: share an exported PNG or JPEG instead.
- **Open tabs are kept on disk.** With "Reopen the open images at the next
  start" enabled, the open images, including the original pixels under
  blurred areas, are written to `%LOCALAPPDATA%\EasyScreenShotMaker\session`
  whenever the program quits or goes to the notification area. Turn the
  option off in the settings if you do not want that.
- **Screenshots may contain content of third parties.** You are responsible
  for respecting copyrights and the privacy of others when capturing and
  sharing screenshots.
- Windows is a trademark of Microsoft Corporation. This project is not
  affiliated with or endorsed by Microsoft or Anthropic.

## License

EasyScreenShotMaker is released under the [MIT License](LICENSE).

It uses many open-source libraries; their licenses are listed in
[THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md).
