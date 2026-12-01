# Keyboard shortcuts

The default shortcuts; each can be changed in Settings (gear button, Ctrl+,). Generated from `src/keymap.rs` (the single definition of every shortcut; tooltips use the same table). Regenerate with `UPDATE_HOTKEYS_DOC=1 cargo test --lib keymap`.

Keys match the character of the active keyboard layout, so Ctrl+Z / Ctrl+Y are the keys labeled Z / Y on QWERTY and QWERTZ alike. Letters work with Caps Lock. Plain keys (letters, Del, arrows, Enter) are ignored while typing in a text box, speech bubble, spin box or text field; Esc ends the editing there.

## Global (work in every application)

| Keys | Action | Description |
|---|---|---|
| `Print` | Capture region | Select an area of the screen to capture. |
| `Ctrl+Print` | Capture full screen | Capture all screens. |
| `Alt+Print` | Capture active window | Capture the window in front. |

## Editor window

| Keys | Action | Description |
|---|---|---|
| `V` | Select / move | Select, move and resize shapes. Del deletes, arrow keys nudge (Shift: 10 px). |
| `R` | Rectangle | Draw a rectangle. Hold Shift for a square. |
| `E` | Ellipse | Draw an ellipse. Hold Shift for a circle. |
| `K` | Cross | Draw an X mark. Hold Shift for a square one. |
| `L` | Line | Draw a straight line. Hold Shift for 45° steps. |
| `A` | Arrow | Draw an arrow. Hold Shift for 45° steps. |
| `F` | Freehand | Draw freehand strokes. |
| `T` | Text | Click to type text, drag for a wrapping text box. |
| `B` | Speech bubble | Draw a speech bubble with text; drag the tail to point at something. |
| `S` | Step label | Click to place numbered step labels. |
| `H` | Highlight | Highlight an area like a text marker. |
| `X` | Blur / Pixelate | Hide sensitive content by blurring or pixelating an area. |
| `I` | Color picker | Click: pick a color, Shift+click: pick a fill color. Stays active for more picks. |
| `C` | Crop | Drag the area to keep, then press Enter. |
| `Ctrl+N` | New image | Create an empty white image with a width and height you enter. |
| `Ctrl+O` | Open | Open an image file. |
| `Ctrl+S` | Save | Save the image with its annotations. |
| `Ctrl+Shift+S` | Save as | Save under a new name or in another format. |
| `Ctrl+C` / `Ctrl+Shift+C` | Copy | Copy the image with its annotations to the clipboard. |
| `Ctrl+V` | Paste | Open the image on the clipboard. |
| `Ctrl+P` | Print | Print the image. |
| `Ctrl+Tab` | Next tab | Show the next open image. |
| `Ctrl+Shift+Tab` | Previous tab | Show the previous open image. |
| `Ctrl+W` | Close tab | Close the current image; asks first if it has unsaved changes. |
| `Ctrl+Z` | Undo | Undo the last change. |
| `Ctrl+Y` / `Ctrl+Shift+Z` | Redo | Redo the last undone change. |
| `Ctrl+A` | Select all | Select every shape. |
| `Del` / `Backspace` | Delete | Delete the selected shapes. |
| `Ctrl+J` | Duplicate | Copy the selected shapes in place. |
| `Esc` / `Shift+Esc` | Cancel | Cancel the gesture, finish typing, clear the selection, then back to Select. |
| `Enter` | Apply crop | Crop to the selected rectangle. |
| `←` / `Shift+←` | Nudge left | Move the selection 1 px (Shift: 10 px). |
| `→` / `Shift+→` | Nudge right | Move the selection 1 px (Shift: 10 px). |
| `↑` / `Shift+↑` | Nudge up | Move the selection 1 px (Shift: 10 px). |
| `↓` / `Shift+↓` | Nudge down | Move the selection 1 px (Shift: 10 px). |
| `Ctrl+Shift+R` | Rotate clockwise | Rotate the image with its annotations by 90°. |
| `Ctrl+Shift+L` | Rotate counter-clockwise | Rotate the image with its annotations by -90°. |
| `Ctrl+Shift+H` | Flip horizontally | Mirror the image with its annotations left to right. |
| `Ctrl+Shift+V` | Flip vertically | Mirror the image with its annotations top to bottom. |
| `Ctrl+]` / `Ctrl+PgUp` | Bring forward | Move the selected shapes one layer up. |
| `Ctrl+[` / `Ctrl+PgDn` | Send backward | Move the selected shapes one layer down. |
| `Ctrl+Shift+]` / `Ctrl+Shift+}` / `Ctrl+Shift+PgUp` | Bring to front | Move the selected shapes to the top. |
| `Ctrl+Shift+[` / `Ctrl+Shift+{` / `Ctrl+Shift+PgDn` | Send to back | Move the selected shapes to the bottom. |
| `Ctrl++` / `Ctrl+Shift++` / `Ctrl+=` | Zoom in | Enlarge the view (also Ctrl+mouse wheel). |
| `Ctrl+-` | Zoom out | Shrink the view (also Ctrl+mouse wheel). |
| `Ctrl+0` | Actual size | Show the image at 100 %. |
| `F7` | Layers panel | Show or hide the layers panel. |
| `F1` | About | Version and licenses. |
| `Ctrl+,` | Settings | Appearance, start-up and keyboard shortcuts. |

Without a shortcut (toolbar only): Rotate 180°, Fit to window.
