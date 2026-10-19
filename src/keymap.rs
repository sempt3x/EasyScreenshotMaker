//! The keyboard map: every shortcut of the app in one table.
//!
//! The editor window forwards each key press here ([`lookup`]), the global
//! capture hotkeys are registered from [`GLOBAL_BINDINGS`], and tooltips
//! ([`tooltip`]) and `docs/hotkeys.md` ([`markdown`]) are generated from the
//! same table, so a shortcut is defined in exactly one place.
//!
//! Keys are matched by the character the active keyboard layout produces
//! (what the UI toolkit reports), not by the physical key: Ctrl+Z is the key labeled
//! Z on QWERTY and QWERTZ alike. Letters match in either case, so Caps Lock
//! does not break shortcuts; Shift is part of the chord.

use std::fmt::Write as _;

use crate::editor::ToolKind;

/// A key, as the layout produces it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyCode {
    /// A printable character (letters in lower case, see [`Chord::new`]).
    Char(char),
    /// A function key, F1 to F12.
    F(u8),
    /// Esc.
    Escape,
    /// Enter / Return.
    Enter,
    /// Delete.
    Delete,
    /// Backspace.
    Backspace,
    /// Arrow left.
    Left,
    /// Arrow right.
    Right,
    /// Arrow up.
    Up,
    /// Arrow down.
    Down,
    /// Page up.
    PageUp,
    /// Page down.
    PageDown,
    /// Print screen.
    PrintScreen,
    /// Tab (Shift+Tab arrives as Tab with Shift).
    Tab,
    /// Space bar.
    Space,
    /// Home.
    Home,
    /// End.
    End,
    /// Insert.
    Insert,
}

/// A key with modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Chord {
    /// The key.
    pub key: KeyCode,
    /// Ctrl held.
    pub ctrl: bool,
    /// Shift held.
    pub shift: bool,
    /// Alt held.
    pub alt: bool,
}

impl Chord {
    /// A normalized chord: letters in lower case (Caps Lock and Shift
    /// produce upper case; Shift stays in `shift`), and Alt dropped for
    /// symbols, since AltGr (Ctrl+Alt on Windows) produces `[ ] { }` on
    /// many layouts.
    pub fn new(key: KeyCode, ctrl: bool, shift: bool, alt: bool) -> Self {
        let key = match key {
            KeyCode::Char(c) => KeyCode::Char(c.to_lowercase().next().unwrap_or(c)),
            other => other,
        };
        let symbol = matches!(key, KeyCode::Char(c) if !c.is_alphanumeric());
        Chord {
            key,
            ctrl,
            shift,
            alt: alt && !symbol,
        }
    }

    /// A plain key: typed text in a text field, so it must not trigger a
    /// shortcut while the user is typing (letters, Delete, arrows, Enter).
    /// Ctrl/Alt chords, function keys and Esc work everywhere.
    pub fn is_plain(&self) -> bool {
        !self.ctrl
            && !self.alt
            && !matches!(
                self.key,
                KeyCode::F(_) | KeyCode::Escape | KeyCode::PrintScreen
            )
    }

    /// Display label, e.g. `Ctrl+Shift+S`.
    pub fn label(&self) -> String {
        let mut label = String::new();
        for (held, name) in [
            (self.ctrl, "Ctrl+"),
            (self.alt, "Alt+"),
            (self.shift, "Shift+"),
        ] {
            if held {
                label.push_str(name);
            }
        }
        match self.key {
            KeyCode::Char(c) => label.extend(c.to_uppercase()),
            KeyCode::F(n) => {
                let _ = write!(label, "F{n}");
            }
            KeyCode::Escape => label.push_str("Esc"),
            KeyCode::Enter => label.push_str("Enter"),
            KeyCode::Delete => label.push_str("Del"),
            KeyCode::Backspace => label.push_str("Backspace"),
            KeyCode::Left => label.push('←'),
            KeyCode::Right => label.push('→'),
            KeyCode::Up => label.push('↑'),
            KeyCode::Down => label.push('↓'),
            KeyCode::PageUp => label.push_str("PgUp"),
            KeyCode::PageDown => label.push_str("PgDn"),
            KeyCode::PrintScreen => label.push_str("Print"),
            KeyCode::Tab => label.push_str("Tab"),
            KeyCode::Space => label.push_str("Space"),
            KeyCode::Home => label.push_str("Home"),
            KeyCode::End => label.push_str("End"),
            KeyCode::Insert => label.push_str("Ins"),
        }
        label
    }

    /// Reads a [`label`](Self::label) back (as stored in the settings file).
    pub fn parse(text: &str) -> Option<Self> {
        let (mut ctrl, mut shift, mut alt) = (false, false, false);
        let mut rest = text.trim();
        loop {
            if let Some(r) = rest.strip_prefix("Ctrl+") {
                ctrl = true;
                rest = r;
            } else if let Some(r) = rest.strip_prefix("Alt+") {
                alt = true;
                rest = r;
            } else if let Some(r) = rest.strip_prefix("Shift+") {
                shift = true;
                rest = r;
            } else {
                break;
            }
        }
        let key = match rest {
            "Esc" => KeyCode::Escape,
            "Enter" => KeyCode::Enter,
            "Del" => KeyCode::Delete,
            "Backspace" => KeyCode::Backspace,
            "←" => KeyCode::Left,
            "→" => KeyCode::Right,
            "↑" => KeyCode::Up,
            "↓" => KeyCode::Down,
            "PgUp" => KeyCode::PageUp,
            "PgDn" => KeyCode::PageDown,
            "Print" => KeyCode::PrintScreen,
            "Tab" => KeyCode::Tab,
            "Space" => KeyCode::Space,
            "Home" => KeyCode::Home,
            "End" => KeyCode::End,
            "Ins" => KeyCode::Insert,
            _ => match rest.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()) {
                Some(n @ 1..=12) => KeyCode::F(n),
                _ => {
                    let mut chars = rest.chars();
                    let c = chars.next()?;
                    if chars.next().is_some() {
                        return None;
                    }
                    KeyCode::Char(c)
                }
            },
        };
        Some(Chord::new(key, ctrl, shift, alt))
    }

    /// Can be registered as a system-wide hotkey: a function key or Print,
    /// or a letter, digit or named key with Ctrl or Alt (a plain letter
    /// would be taken from every other application).
    pub fn can_be_global(&self) -> bool {
        match self.key {
            KeyCode::Char(c) if !c.is_ascii_alphanumeric() => false,
            KeyCode::F(_) | KeyCode::PrintScreen => true,
            _ => self.ctrl || self.alt,
        }
    }
}

/// Everything a shortcut (or a button) can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Command {
    /// Switch to a tool.
    Tool(ToolKind),
    /// Capture a region (global hotkey).
    CaptureRegion,
    /// Capture all screens (global hotkey).
    CaptureScreen,
    /// Capture the active window (global hotkey).
    CaptureWindow,
    /// Create an empty image of a chosen size.
    NewImage,
    /// Open an image file.
    OpenFile,
    /// Save.
    Save,
    /// Save under a new name / format.
    SaveAs,
    /// Copy the image with annotations.
    Copy,
    /// Paste an image.
    Paste,
    /// Print.
    Print,
    /// Undo.
    Undo,
    /// Redo.
    Redo,
    /// Select all shapes.
    SelectAll,
    /// Delete the selection.
    Delete,
    /// Rotate 90° clockwise.
    RotateCw,
    /// Rotate 90° counter-clockwise.
    RotateCcw,
    /// Rotate 180°.
    Rotate180,
    /// Flip horizontally.
    FlipHorizontal,
    /// Flip vertically.
    FlipVertical,
    /// One layer up.
    BringForward,
    /// One layer down.
    SendBackward,
    /// To the top.
    BringToFront,
    /// To the bottom.
    SendToBack,
    /// Duplicate the selection.
    Duplicate,
    /// Show/hide the layers panel.
    ToggleLayers,
    /// Show the next tab.
    NextTab,
    /// Show the previous tab.
    PreviousTab,
    /// Close the current tab.
    CloseTab,
    /// Zoom in.
    ZoomIn,
    /// Zoom out.
    ZoomOut,
    /// Fit the image into the window.
    ZoomFit,
    /// 100 %.
    ZoomActual,
    /// About card.
    About,
    /// The settings window.
    Settings,
    /// Cancel / finish editing / leave the tool.
    Escape,
    /// Apply the crop.
    Enter,
    /// Nudge the selection (Shift: 10 px).
    NudgeLeft,
    /// Nudge right.
    NudgeRight,
    /// Nudge up.
    NudgeUp,
    /// Nudge down.
    NudgeDown,
}

/// A shortcut: a chord and what it does. `primary` marks the chord shown
/// in tooltips and listed first; alternatives are listed after it.
#[derive(Debug, Clone, Copy)]
pub struct Binding {
    /// The keys.
    pub chord: Chord,
    /// What they do.
    pub command: Command,
    /// Shown in tooltips (one per command).
    pub primary: bool,
}

const fn chord(key: KeyCode, ctrl: bool, shift: bool, alt: bool) -> Chord {
    Chord {
        key,
        ctrl,
        shift,
        alt,
    }
}
const fn plain(c: char) -> Chord {
    chord(KeyCode::Char(c), false, false, false)
}
const fn ctrl(c: char) -> Chord {
    chord(KeyCode::Char(c), true, false, false)
}
const fn ctrl_shift(c: char) -> Chord {
    chord(KeyCode::Char(c), true, true, false)
}
const fn named(key: KeyCode) -> Chord {
    chord(key, false, false, false)
}
const fn bind(chord: Chord, command: Command) -> Binding {
    Binding {
        chord,
        command,
        primary: true,
    }
}
/// An alternative chord (not shown in tooltips).
const fn also(chord: Chord, command: Command) -> Binding {
    Binding {
        chord,
        command,
        primary: false,
    }
}

/// System-wide capture hotkeys (registered with the OS; they work while
/// another application is in front).
pub const GLOBAL_BINDINGS: &[Binding] = &[
    bind(named(KeyCode::PrintScreen), Command::CaptureRegion),
    bind(
        chord(KeyCode::PrintScreen, true, false, false),
        Command::CaptureScreen,
    ),
    bind(
        chord(KeyCode::PrintScreen, false, false, true),
        Command::CaptureWindow,
    ),
];

/// Shortcuts of the editor window.
pub const WINDOW_BINDINGS: &[Binding] = &[
    // Tools.
    bind(plain('v'), Command::Tool(ToolKind::Select)),
    bind(plain('r'), Command::Tool(ToolKind::Rectangle)),
    bind(plain('e'), Command::Tool(ToolKind::Ellipse)),
    bind(plain('k'), Command::Tool(ToolKind::Cross)),
    bind(plain('l'), Command::Tool(ToolKind::Line)),
    bind(plain('a'), Command::Tool(ToolKind::Arrow)),
    bind(plain('f'), Command::Tool(ToolKind::Freehand)),
    bind(plain('t'), Command::Tool(ToolKind::Text)),
    bind(plain('b'), Command::Tool(ToolKind::Bubble)),
    bind(plain('s'), Command::Tool(ToolKind::Step)),
    bind(plain('h'), Command::Tool(ToolKind::Highlight)),
    bind(plain('x'), Command::Tool(ToolKind::Obfuscate)),
    bind(plain('i'), Command::Tool(ToolKind::Pipette)),
    bind(plain('c'), Command::Tool(ToolKind::Crop)),
    // File and clipboard.
    bind(ctrl('n'), Command::NewImage),
    bind(ctrl('o'), Command::OpenFile),
    bind(ctrl('s'), Command::Save),
    bind(ctrl_shift('s'), Command::SaveAs),
    bind(ctrl('c'), Command::Copy),
    also(ctrl_shift('c'), Command::Copy),
    bind(ctrl('v'), Command::Paste),
    bind(ctrl('p'), Command::Print),
    // Tabs.
    bind(chord(KeyCode::Tab, true, false, false), Command::NextTab),
    bind(chord(KeyCode::Tab, true, true, false), Command::PreviousTab),
    bind(ctrl('w'), Command::CloseTab),
    // Editing.
    bind(ctrl('z'), Command::Undo),
    bind(ctrl('y'), Command::Redo),
    also(ctrl_shift('z'), Command::Redo),
    bind(ctrl('a'), Command::SelectAll),
    bind(named(KeyCode::Delete), Command::Delete),
    also(named(KeyCode::Backspace), Command::Delete),
    bind(ctrl('j'), Command::Duplicate),
    bind(named(KeyCode::Escape), Command::Escape),
    also(chord(KeyCode::Escape, false, true, false), Command::Escape),
    bind(named(KeyCode::Enter), Command::Enter),
    bind(named(KeyCode::Left), Command::NudgeLeft),
    also(chord(KeyCode::Left, false, true, false), Command::NudgeLeft),
    bind(named(KeyCode::Right), Command::NudgeRight),
    also(
        chord(KeyCode::Right, false, true, false),
        Command::NudgeRight,
    ),
    bind(named(KeyCode::Up), Command::NudgeUp),
    also(chord(KeyCode::Up, false, true, false), Command::NudgeUp),
    bind(named(KeyCode::Down), Command::NudgeDown),
    also(chord(KeyCode::Down, false, true, false), Command::NudgeDown),
    // Image.
    bind(ctrl_shift('r'), Command::RotateCw),
    bind(ctrl_shift('l'), Command::RotateCcw),
    bind(ctrl_shift('h'), Command::FlipHorizontal),
    bind(ctrl_shift('v'), Command::FlipVertical),
    // Layer order (the usual image-editor keys; PgUp/PgDn for layouts where the
    // brackets need AltGr; Shift turns [ ] into { } on US layouts).
    bind(ctrl(']'), Command::BringForward),
    also(
        chord(KeyCode::PageUp, true, false, false),
        Command::BringForward,
    ),
    bind(ctrl('['), Command::SendBackward),
    also(
        chord(KeyCode::PageDown, true, false, false),
        Command::SendBackward,
    ),
    bind(ctrl_shift(']'), Command::BringToFront),
    also(ctrl_shift('}'), Command::BringToFront),
    also(
        chord(KeyCode::PageUp, true, true, false),
        Command::BringToFront,
    ),
    bind(ctrl_shift('['), Command::SendToBack),
    also(ctrl_shift('{'), Command::SendToBack),
    also(
        chord(KeyCode::PageDown, true, true, false),
        Command::SendToBack,
    ),
    // View.
    bind(ctrl('+'), Command::ZoomIn),
    also(ctrl_shift('+'), Command::ZoomIn),
    also(ctrl('='), Command::ZoomIn),
    bind(ctrl('-'), Command::ZoomOut),
    bind(ctrl('0'), Command::ZoomActual),
    bind(named(KeyCode::F(7)), Command::ToggleLayers),
    bind(named(KeyCode::F(1)), Command::About),
    bind(ctrl(','), Command::Settings),
];

/// The commands the user can bind in the settings window, grouped as
/// listed there. Esc, Enter and the arrow keys are fixed editing keys.
pub const GROUPS: &[(&str, &[Command])] = &[
    (
        "Capture (global)",
        &[
            Command::CaptureRegion,
            Command::CaptureScreen,
            Command::CaptureWindow,
        ],
    ),
    (
        "Tools",
        &[
            Command::Tool(ToolKind::Select),
            Command::Tool(ToolKind::Rectangle),
            Command::Tool(ToolKind::Ellipse),
            Command::Tool(ToolKind::Cross),
            Command::Tool(ToolKind::Line),
            Command::Tool(ToolKind::Arrow),
            Command::Tool(ToolKind::Freehand),
            Command::Tool(ToolKind::Text),
            Command::Tool(ToolKind::Bubble),
            Command::Tool(ToolKind::Step),
            Command::Tool(ToolKind::Highlight),
            Command::Tool(ToolKind::Obfuscate),
            Command::Tool(ToolKind::Pipette),
            Command::Tool(ToolKind::Crop),
        ],
    ),
    (
        "File",
        &[
            Command::NewImage,
            Command::OpenFile,
            Command::Save,
            Command::SaveAs,
            Command::Copy,
            Command::Paste,
            Command::Print,
        ],
    ),
    (
        "Tabs",
        &[Command::NextTab, Command::PreviousTab, Command::CloseTab],
    ),
    (
        "Edit",
        &[
            Command::Undo,
            Command::Redo,
            Command::SelectAll,
            Command::Delete,
            Command::Duplicate,
        ],
    ),
    (
        "Image",
        &[
            Command::RotateCw,
            Command::RotateCcw,
            Command::Rotate180,
            Command::FlipHorizontal,
            Command::FlipVertical,
        ],
    ),
    (
        "Layer order",
        &[
            Command::BringForward,
            Command::SendBackward,
            Command::BringToFront,
            Command::SendToBack,
        ],
    ),
    (
        "View",
        &[
            Command::ZoomIn,
            Command::ZoomOut,
            Command::ZoomFit,
            Command::ZoomActual,
            Command::ToggleLayers,
            Command::About,
            Command::Settings,
        ],
    ),
];

impl Command {
    /// A capture command: its shortcut is a system-wide hotkey.
    pub fn is_global(self) -> bool {
        matches!(
            self,
            Command::CaptureRegion | Command::CaptureScreen | Command::CaptureWindow
        )
    }

    /// The user can change its shortcut (it is listed in [`GROUPS`]).
    pub fn is_rebindable(self) -> bool {
        GROUPS.iter().any(|(_, commands)| commands.contains(&self))
    }

    /// Stable name in the settings file.
    pub fn id(self) -> &'static str {
        match self {
            Command::Tool(tool) => match tool {
                ToolKind::Select => "tool_select",
                ToolKind::Rectangle => "tool_rectangle",
                ToolKind::Ellipse => "tool_ellipse",
                ToolKind::Cross => "tool_cross",
                ToolKind::Line => "tool_line",
                ToolKind::Arrow => "tool_arrow",
                ToolKind::Freehand => "tool_freehand",
                ToolKind::Text => "tool_text",
                ToolKind::Bubble => "tool_bubble",
                ToolKind::Step => "tool_step",
                ToolKind::Highlight => "tool_highlight",
                ToolKind::Obfuscate => "tool_obfuscate",
                ToolKind::Pipette => "tool_pipette",
                ToolKind::Crop => "tool_crop",
            },
            Command::CaptureRegion => "capture_region",
            Command::CaptureScreen => "capture_screen",
            Command::CaptureWindow => "capture_window",
            Command::NewImage => "new_image",
            Command::OpenFile => "open_file",
            Command::Save => "save",
            Command::SaveAs => "save_as",
            Command::Copy => "copy",
            Command::Paste => "paste",
            Command::Print => "print",
            Command::Undo => "undo",
            Command::Redo => "redo",
            Command::SelectAll => "select_all",
            Command::Delete => "delete",
            Command::RotateCw => "rotate_cw",
            Command::RotateCcw => "rotate_ccw",
            Command::Rotate180 => "rotate_180",
            Command::FlipHorizontal => "flip_horizontal",
            Command::FlipVertical => "flip_vertical",
            Command::BringForward => "bring_forward",
            Command::SendBackward => "send_backward",
            Command::BringToFront => "bring_to_front",
            Command::SendToBack => "send_to_back",
            Command::Duplicate => "duplicate",
            Command::ToggleLayers => "toggle_layers",
            Command::NextTab => "next_tab",
            Command::PreviousTab => "previous_tab",
            Command::CloseTab => "close_tab",
            Command::ZoomIn => "zoom_in",
            Command::ZoomOut => "zoom_out",
            Command::ZoomFit => "zoom_fit",
            Command::ZoomActual => "zoom_actual",
            Command::About => "about",
            Command::Settings => "settings",
            Command::Escape => "escape",
            Command::Enter => "enter",
            Command::NudgeLeft => "nudge_left",
            Command::NudgeRight => "nudge_right",
            Command::NudgeUp => "nudge_up",
            Command::NudgeDown => "nudge_down",
        }
    }

    /// The rebindable command with this [`id`](Self::id).
    pub fn from_id(id: &str) -> Option<Self> {
        GROUPS
            .iter()
            .flat_map(|(_, commands)| commands.iter())
            .copied()
            .find(|c| c.id() == id)
    }
}

/// Shortcuts the user changed: each replaces all default chords of its
/// command (`None`: no shortcut).
pub type Overrides = Vec<(Command, Option<Chord>)>;

/// The shortcuts in effect: the defaults with the user's [`Overrides`]
/// applied. A changed shortcut takes its chord away from whatever command
/// had it by default.
#[derive(Debug, Clone, Default)]
pub struct Keymap {
    overrides: Overrides,
    global: Vec<Binding>,
    window: Vec<Binding>,
}

impl Keymap {
    /// The defaults with `overrides` applied. Overrides of fixed commands,
    /// and a later override reusing an earlier one's chord, are dropped.
    pub fn new(overrides: Overrides) -> Self {
        let mut kept: Overrides = Vec::new();
        for (command, chord) in overrides {
            let duplicate = chord.is_some() && kept.iter().any(|(_, c)| *c == chord);
            if command.is_rebindable() && !duplicate && !kept.iter().any(|(c, _)| *c == command) {
                kept.push((command, chord));
            }
        }
        let overridden = |b: &Binding| {
            kept.iter()
                .any(|(c, chord)| *c == b.command || *chord == Some(b.chord))
        };
        let mut global: Vec<Binding> = GLOBAL_BINDINGS
            .iter()
            .filter(|b| !overridden(b))
            .copied()
            .collect();
        let mut window: Vec<Binding> = WINDOW_BINDINGS
            .iter()
            .filter(|b| !overridden(b))
            .copied()
            .collect();
        for &(command, chord) in &kept {
            if let Some(chord) = chord {
                let table = if command.is_global() {
                    &mut global
                } else {
                    &mut window
                };
                table.push(bind(chord, command));
            }
        }
        Self {
            overrides: kept,
            global,
            window,
        }
    }

    /// The user's changes.
    pub fn overrides(&self) -> &Overrides {
        &self.overrides
    }

    /// The system-wide capture hotkeys.
    pub fn global(&self) -> &[Binding] {
        &self.global
    }

    /// The command bound to `chord` in the editor window.
    pub fn lookup(&self, chord: Chord) -> Option<Command> {
        self.window
            .iter()
            .find(|b| b.chord == chord)
            .map(|b| b.command)
    }

    /// The command bound to `chord`, globally or in the editor window.
    pub fn owner(&self, chord: Chord) -> Option<Command> {
        self.global
            .iter()
            .chain(&self.window)
            .find(|b| b.chord == chord)
            .map(|b| b.command)
    }

    /// All chords of `command`, the primary one first.
    pub fn chords(&self, command: Command) -> Vec<Chord> {
        let mut bindings: Vec<&Binding> = self
            .global
            .iter()
            .chain(&self.window)
            .filter(|b| b.command == command)
            .collect();
        bindings.sort_by_key(|b| !b.primary);
        bindings.iter().map(|b| b.chord).collect()
    }

    /// The chord shown for `command`, if it has one: the primary binding,
    /// else the first remaining alternative.
    pub fn shortcut(&self, command: Command) -> Option<Chord> {
        self.chords(command).first().copied()
    }

    /// The user changed the shortcut of `command`.
    pub fn is_overridden(&self, command: Command) -> bool {
        self.overrides.iter().any(|(c, _)| *c == command)
    }
}

static ACTIVE: std::sync::LazyLock<std::sync::RwLock<Keymap>> =
    std::sync::LazyLock::new(|| std::sync::RwLock::new(Keymap::new(Vec::new())));

/// The keymap in effect.
pub fn active() -> Keymap {
    ACTIVE.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Puts `keymap` into effect (tooltips and editor shortcuts follow at once;
/// the global hotkeys must be registered again by the caller).
pub fn set_active(keymap: Keymap) {
    *ACTIVE.write().unwrap_or_else(|e| e.into_inner()) = keymap;
}

/// The command bound to `chord` in the editor window.
pub fn lookup(chord: Chord) -> Option<Command> {
    ACTIVE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .lookup(chord)
}

/// The chord shown for `command`, if it has one.
pub fn shortcut(command: Command) -> Option<Chord> {
    ACTIVE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .shortcut(command)
}

/// Name and one-line description of a command.
pub fn info(command: Command) -> (&'static str, &'static str) {
    match command {
        Command::Tool(tool) => match tool {
            ToolKind::Select => (
                "Select / move",
                "Select, move and resize shapes. Del deletes, arrow keys nudge (Shift: 10 px).",
            ),
            ToolKind::Rectangle => ("Rectangle", "Draw a rectangle. Hold Shift for a square."),
            ToolKind::Ellipse => ("Ellipse", "Draw an ellipse. Hold Shift for a circle."),
            ToolKind::Cross => ("Cross", "Draw an X mark. Hold Shift for a square one."),
            ToolKind::Line => ("Line", "Draw a straight line. Hold Shift for 45° steps."),
            ToolKind::Arrow => ("Arrow", "Draw an arrow. Hold Shift for 45° steps."),
            ToolKind::Freehand => ("Freehand", "Draw freehand strokes."),
            ToolKind::Text => ("Text", "Click to type text, drag for a wrapping text box."),
            ToolKind::Bubble => (
                "Speech bubble",
                "Draw a speech bubble with text; drag the tail to point at something.",
            ),
            ToolKind::Step => ("Step label", "Click to place numbered step labels."),
            ToolKind::Highlight => ("Highlight", "Highlight an area like a text marker."),
            ToolKind::Obfuscate => (
                "Blur / Pixelate",
                "Hide sensitive content by blurring or pixelating an area.",
            ),
            ToolKind::Pipette => (
                "Color picker",
                "Click: pick a color, Shift+click: pick a fill color. Stays active for more picks.",
            ),
            ToolKind::Crop => ("Crop", "Drag the area to keep, then press Enter."),
        },
        Command::CaptureRegion => ("Capture region", "Select an area of the screen to capture."),
        Command::CaptureScreen => ("Capture full screen", "Capture all screens."),
        Command::CaptureWindow => ("Capture active window", "Capture the window in front."),
        Command::NewImage => (
            "New image",
            "Create an empty white image with a width and height you enter.",
        ),
        Command::OpenFile => ("Open", "Open an image file."),
        Command::Save => ("Save", "Save the image with its annotations."),
        Command::SaveAs => ("Save as", "Save under a new name or in another format."),
        Command::Copy => (
            "Copy",
            "Copy the image with its annotations to the clipboard.",
        ),
        Command::Paste => ("Paste", "Open the image on the clipboard."),
        Command::Print => ("Print", "Print the image."),
        Command::Undo => ("Undo", "Undo the last change."),
        Command::Redo => ("Redo", "Redo the last undone change."),
        Command::SelectAll => ("Select all", "Select every shape."),
        Command::Delete => ("Delete", "Delete the selected shapes."),
        Command::RotateCw => (
            "Rotate clockwise",
            "Rotate the image with its annotations by 90°.",
        ),
        Command::RotateCcw => (
            "Rotate counter-clockwise",
            "Rotate the image with its annotations by -90°.",
        ),
        Command::Rotate180 => (
            "Rotate 180°",
            "Turn the image with its annotations upside down.",
        ),
        Command::FlipHorizontal => (
            "Flip horizontally",
            "Mirror the image with its annotations left to right.",
        ),
        Command::FlipVertical => (
            "Flip vertically",
            "Mirror the image with its annotations top to bottom.",
        ),
        Command::BringForward => ("Bring forward", "Move the selected shapes one layer up."),
        Command::SendBackward => ("Send backward", "Move the selected shapes one layer down."),
        Command::BringToFront => ("Bring to front", "Move the selected shapes to the top."),
        Command::SendToBack => ("Send to back", "Move the selected shapes to the bottom."),
        Command::Duplicate => ("Duplicate", "Copy the selected shapes in place."),
        Command::ToggleLayers => ("Layers panel", "Show or hide the layers panel."),
        Command::NextTab => ("Next tab", "Show the next open image."),
        Command::PreviousTab => ("Previous tab", "Show the previous open image."),
        Command::CloseTab => (
            "Close tab",
            "Close the current image; asks first if it has unsaved changes.",
        ),
        Command::ZoomIn => ("Zoom in", "Enlarge the view (also Ctrl+mouse wheel)."),
        Command::ZoomOut => ("Zoom out", "Shrink the view (also Ctrl+mouse wheel)."),
        Command::ZoomFit => ("Fit to window", "Show the whole image."),
        Command::ZoomActual => ("Actual size", "Show the image at 100 %."),
        Command::About => ("About", "Version and licenses."),
        Command::Settings => ("Settings", "Appearance, start-up and keyboard shortcuts."),
        Command::Escape => (
            "Cancel",
            "Cancel the gesture, finish typing, clear the selection, then back to Select.",
        ),
        Command::Enter => ("Apply crop", "Crop to the selected rectangle."),
        Command::NudgeLeft => ("Nudge left", "Move the selection 1 px (Shift: 10 px)."),
        Command::NudgeRight => ("Nudge right", "Move the selection 1 px (Shift: 10 px)."),
        Command::NudgeUp => ("Nudge up", "Move the selection 1 px (Shift: 10 px)."),
        Command::NudgeDown => ("Nudge down", "Move the selection 1 px (Shift: 10 px)."),
    }
}

/// Tooltip text: `Name (Key) – description`.
pub fn tooltip(command: Command) -> String {
    let (name, description) = info(command);
    match shortcut(command) {
        Some(chord) => format!("{name} ({}) – {description}", chord.label()),
        None => format!("{name} – {description}"),
    }
}

/// The hotkey list as a Markdown document (`docs/hotkeys.md`).
pub fn markdown() -> String {
    let mut out = String::from(
        "# Keyboard shortcuts\n\n\
         The default shortcuts; each can be changed in Settings (gear button, Ctrl+,). \
         Generated from `src/keymap.rs` (the single definition of every shortcut; \
         tooltips use the same table). Regenerate with \
         `UPDATE_HOTKEYS_DOC=1 cargo test --lib keymap`.\n\n\
         Keys match the character of the active keyboard layout, so Ctrl+Z / Ctrl+Y are \
         the keys labeled Z / Y on QWERTY and QWERTZ alike. Letters work with Caps Lock. \
         Plain keys (letters, Del, arrows, Enter) are ignored while typing in a text box, \
         speech bubble, spin box or text field; Esc ends the editing there.\n",
    );
    for (title, bindings) in [
        ("Global (work in every application)", GLOBAL_BINDINGS),
        ("Editor window", WINDOW_BINDINGS),
    ] {
        let _ = write!(
            out,
            "\n## {title}\n\n| Keys | Action | Description |\n|---|---|---|\n"
        );
        let mut seen = Vec::new();
        for binding in bindings {
            if seen.contains(&binding.command) {
                continue;
            }
            seen.push(binding.command);
            let keys: Vec<String> = bindings
                .iter()
                .filter(|b| b.command == binding.command)
                .map(|b| format!("`{}`", b.chord.label()))
                .collect();
            let (name, description) = info(binding.command);
            let _ = writeln!(out, "| {} | {name} | {description} |", keys.join(" / "));
        }
    }
    let defaults = Keymap::new(Vec::new());
    let unbound: Vec<&str> = ALL_BUTTON_COMMANDS
        .iter()
        .filter(|&&c| defaults.shortcut(c).is_none())
        .map(|&c| info(c).0)
        .collect();
    let _ = write!(
        out,
        "\nWithout a shortcut (toolbar only): {}.\n",
        unbound.join(", ")
    );
    out
}

/// Commands that have a toolbar button (to list those without a shortcut).
const ALL_BUTTON_COMMANDS: &[Command] = &[Command::Rotate180, Command::ZoomFit];

#[cfg(test)]
mod tests {
    use super::*;

    fn press(c: char, ctrl: bool, shift: bool) -> Option<Command> {
        lookup(Chord::new(KeyCode::Char(c), ctrl, shift, false))
    }

    #[test]
    fn no_chord_is_bound_twice() {
        for bindings in [GLOBAL_BINDINGS, WINDOW_BINDINGS] {
            for (i, a) in bindings.iter().enumerate() {
                for b in &bindings[i + 1..] {
                    assert_ne!(
                        a.chord,
                        b.chord,
                        "{} is bound to {:?} and {:?}",
                        a.chord.label(),
                        a.command,
                        b.command
                    );
                }
            }
        }
    }

    #[test]
    fn bindings_are_normalized() {
        // A binding that Chord::new would change could never match.
        for b in GLOBAL_BINDINGS.iter().chain(WINDOW_BINDINGS) {
            let c = b.chord;
            assert_eq!(
                Chord::new(c.key, c.ctrl, c.shift, c.alt),
                c,
                "{}",
                c.label()
            );
        }
    }

    #[test]
    fn every_command_has_one_primary_binding_at_most() {
        let all = GLOBAL_BINDINGS.iter().chain(WINDOW_BINDINGS);
        for b in all.clone() {
            let primaries = all
                .clone()
                .filter(|o| o.command == b.command && o.primary)
                .count();
            assert_eq!(primaries, 1, "{:?}", b.command);
        }
    }

    #[test]
    fn undo_redo_on_qwerty_and_qwertz() {
        // The layout delivers the character printed on the key, so the
        // same characters arrive on QWERTY and QWERTZ.
        assert_eq!(press('z', true, false), Some(Command::Undo));
        assert_eq!(press('y', true, false), Some(Command::Redo));
        assert_eq!(press('Z', true, true), Some(Command::Redo), "Ctrl+Shift+Z");
        // Caps Lock: upper case without Shift.
        assert_eq!(press('Z', true, false), Some(Command::Undo));
        assert_eq!(press('Y', true, false), Some(Command::Redo));
    }

    #[test]
    fn letters_ignore_case_but_not_shift() {
        assert_eq!(
            press('V', false, false),
            Some(Command::Tool(ToolKind::Select)),
            "Caps Lock"
        );
        assert_eq!(press('V', false, true), None, "Shift+V is not V");
        assert_eq!(press('S', true, true), Some(Command::SaveAs));
        assert_eq!(press('s', true, true), Some(Command::SaveAs));
        assert_eq!(press('S', true, false), Some(Command::Save));
        assert_eq!(press('v', true, false), Some(Command::Paste));
        assert_eq!(press('V', true, true), Some(Command::FlipVertical));
    }

    #[test]
    fn altgr_brackets_order_layers() {
        // QWERTZ: AltGr+9 = "]" arrives as Ctrl+Alt.
        assert_eq!(
            lookup(Chord::new(KeyCode::Char(']'), true, false, true)),
            Some(Command::BringForward)
        );
        assert_eq!(press('}', true, true), Some(Command::BringToFront));
    }

    #[test]
    fn tab_shortcuts() {
        assert_eq!(
            lookup(Chord::new(KeyCode::Tab, true, false, false)),
            Some(Command::NextTab)
        );
        assert_eq!(
            lookup(Chord::new(KeyCode::Tab, true, true, false)),
            Some(Command::PreviousTab)
        );
        assert_eq!(
            lookup(Chord::new(KeyCode::Tab, false, false, false)),
            None,
            "plain Tab moves the focus"
        );
        assert_eq!(press('W', true, false), Some(Command::CloseTab));
        assert_eq!(
            Chord::new(KeyCode::Tab, true, true, false).label(),
            "Ctrl+Shift+Tab"
        );
    }

    #[test]
    fn plain_keys_are_blocked_while_typing() {
        assert!(Chord::new(KeyCode::Char('r'), false, false, false).is_plain());
        assert!(Chord::new(KeyCode::Delete, false, false, false).is_plain());
        assert!(!Chord::new(KeyCode::Char('z'), true, false, false).is_plain());
        assert!(!Chord::new(KeyCode::Escape, false, false, false).is_plain());
        assert!(!Chord::new(KeyCode::F(7), false, false, false).is_plain());
    }

    #[test]
    fn tooltips_show_the_shortcut() {
        assert_eq!(
            tooltip(Command::Tool(ToolKind::Rectangle)),
            "Rectangle (R) – Draw a rectangle. Hold Shift for a square."
        );
        assert!(tooltip(Command::SaveAs).starts_with("Save as (Ctrl+Shift+S) – "));
        assert!(tooltip(Command::CaptureScreen).starts_with("Capture full screen (Ctrl+Print) – "));
        assert!(tooltip(Command::Rotate180).starts_with("Rotate 180° – "));
    }

    /// `docs/hotkeys.md` matches the table (set UPDATE_HOTKEYS_DOC=1 to rewrite it).
    #[test]
    fn hotkeys_doc_is_current() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/hotkeys.md");
        let expected = markdown();
        if std::env::var_os("UPDATE_HOTKEYS_DOC").is_some() {
            std::fs::create_dir_all(path.parent().expect("docs dir")).expect("create docs");
            std::fs::write(&path, &expected).expect("write docs/hotkeys.md");
        }
        let actual = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        assert_eq!(
            actual, expected,
            "docs/hotkeys.md is outdated: UPDATE_HOTKEYS_DOC=1 cargo test --lib keymap"
        );
    }

    #[test]
    fn labels_parse_back() {
        for b in GLOBAL_BINDINGS.iter().chain(WINDOW_BINDINGS) {
            assert_eq!(
                Chord::parse(&b.chord.label()),
                Some(b.chord),
                "{}",
                b.chord.label()
            );
        }
        for chord in [
            Chord::new(KeyCode::F(12), false, true, true),
            Chord::new(KeyCode::Space, true, false, false),
            ctrl('+'),
        ] {
            assert_eq!(
                Chord::parse(&chord.label()),
                Some(chord),
                "{}",
                chord.label()
            );
        }
        assert_eq!(Chord::parse("Ctrl+"), None);
        assert_eq!(Chord::parse("Ctrl+Foo"), None);
        assert_eq!(Chord::parse("F13"), None);
    }

    #[test]
    fn every_rebindable_command_has_a_unique_id() {
        let all: Vec<Command> = GROUPS.iter().flat_map(|(_, c)| c.iter().copied()).collect();
        for (i, a) in all.iter().enumerate() {
            assert_eq!(Command::from_id(a.id()), Some(*a));
            assert!(!all[i + 1..].contains(a), "{a:?} listed twice");
        }
        for b in GLOBAL_BINDINGS.iter().chain(WINDOW_BINDINGS) {
            let fixed = matches!(
                b.command,
                Command::Escape
                    | Command::Enter
                    | Command::NudgeLeft
                    | Command::NudgeRight
                    | Command::NudgeUp
                    | Command::NudgeDown
            );
            assert_eq!(b.command.is_rebindable(), !fixed, "{:?}", b.command);
        }
    }

    #[test]
    fn overrides_replace_and_steal_chords() {
        let f9 = named(KeyCode::F(9));
        let keymap = Keymap::new(vec![
            (Command::Copy, Some(ctrl('s'))),
            (Command::Redo, None),
            (Command::CaptureRegion, Some(f9)),
            // Fixed commands cannot be changed.
            (Command::Escape, None),
        ]);
        assert_eq!(keymap.lookup(ctrl('s')), Some(Command::Copy));
        assert_eq!(
            keymap.lookup(ctrl('c')),
            None,
            "default chord of Copy is gone"
        );
        assert_eq!(keymap.lookup(ctrl_shift('c')), None, "and its alternative");
        assert_eq!(
            keymap.shortcut(Command::Save),
            None,
            "Ctrl+S was taken away from Save"
        );
        assert_eq!(keymap.lookup(ctrl('y')), None);
        assert_eq!(keymap.lookup(ctrl_shift('z')), None);
        assert_eq!(keymap.lookup(named(KeyCode::Escape)), Some(Command::Escape));
        assert_eq!(keymap.overrides().len(), 3);
        assert_eq!(
            keymap
                .global()
                .iter()
                .filter(|b| b.command == Command::CaptureRegion)
                .count(),
            1
        );
        assert_eq!(keymap.shortcut(Command::CaptureRegion), Some(f9));
        // An override that takes a global hotkey from another capture.
        let keymap = Keymap::new(vec![(
            Command::CaptureWindow,
            Some(named(KeyCode::PrintScreen)),
        )]);
        assert_eq!(keymap.shortcut(Command::CaptureRegion), None);
        assert_eq!(
            keymap.owner(named(KeyCode::PrintScreen)),
            Some(Command::CaptureWindow)
        );
    }

    #[test]
    fn global_hotkeys_need_a_modifier_or_special_key() {
        assert!(named(KeyCode::PrintScreen).can_be_global());
        assert!(named(KeyCode::F(5)).can_be_global());
        assert!(ctrl_shift('k').can_be_global());
        assert!(!plain('k').can_be_global());
        assert!(!ctrl(']').can_be_global());
    }
}
