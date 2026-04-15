use std::path::PathBuf;

use edit::buffer::TextBuffer;
use edit::cell::{Ref, SemiRefCell};
use edit::input::{InputKey, kbmod, vk};
use edit::json;
use edit::lsh::{LANGUAGES, Language};
use stdext::arena::{read_to_string, scratch_arena};
use stdext::arena_format;

use crate::apperr;

pub struct Settings {
    pub path: PathBuf,
    pub file_associations: Vec<(String, &'static Language)>,
    shortcut_overrides: Vec<(String, InputKey)>,
}

#[derive(Clone, Copy)]
pub enum ShortcutAction {
    FileNew,
    FileOpen,
    FileSave,
    FileSaveAs,
    FileClose,
    FileExit,
    EditUndo,
    EditRedo,
    EditCut,
    EditCopy,
    EditPaste,
    EditFind,
    EditReplace,
    EditFindNext,
    EditSelectAll,
    ViewGoToFile,
    ViewGoToLine,
    ViewWordWrap,
}

impl ShortcutAction {
    pub const fn id(self) -> &'static str {
        match self {
            ShortcutAction::FileNew => "file.new",
            ShortcutAction::FileOpen => "file.open",
            ShortcutAction::FileSave => "file.save",
            ShortcutAction::FileSaveAs => "file.save_as",
            ShortcutAction::FileClose => "file.close",
            ShortcutAction::FileExit => "file.exit",
            ShortcutAction::EditUndo => "edit.undo",
            ShortcutAction::EditRedo => "edit.redo",
            ShortcutAction::EditCut => "edit.cut",
            ShortcutAction::EditCopy => "edit.copy",
            ShortcutAction::EditPaste => "edit.paste",
            ShortcutAction::EditFind => "edit.find",
            ShortcutAction::EditReplace => "edit.replace",
            ShortcutAction::EditFindNext => "edit.find_next",
            ShortcutAction::EditSelectAll => "edit.select_all",
            ShortcutAction::ViewGoToFile => "view.go_to_file",
            ShortcutAction::ViewGoToLine => "view.goto_line",
            ShortcutAction::ViewWordWrap => "view.word_wrap",
        }
    }

    pub fn default_shortcut(self) -> InputKey {
        match self {
            ShortcutAction::FileNew => kbmod::CTRL | vk::N,
            ShortcutAction::FileOpen => kbmod::CTRL | vk::O,
            ShortcutAction::FileSave => kbmod::CTRL | vk::S,
            ShortcutAction::FileSaveAs => kbmod::CTRL_SHIFT | vk::S,
            ShortcutAction::FileClose => kbmod::CTRL | vk::W,
            ShortcutAction::FileExit => kbmod::CTRL | vk::Q,
            ShortcutAction::EditUndo => kbmod::CTRL | vk::Z,
            ShortcutAction::EditRedo => kbmod::CTRL | vk::Y,
            ShortcutAction::EditCut => kbmod::CTRL | vk::X,
            ShortcutAction::EditCopy => kbmod::CTRL | vk::C,
            ShortcutAction::EditPaste => kbmod::CTRL | vk::V,
            ShortcutAction::EditFind => kbmod::CTRL | vk::F,
            ShortcutAction::EditReplace => kbmod::CTRL | vk::R,
            ShortcutAction::EditFindNext => vk::F3,
            ShortcutAction::EditSelectAll => kbmod::CTRL | vk::A,
            ShortcutAction::ViewGoToFile => kbmod::CTRL | vk::P,
            ShortcutAction::ViewGoToLine => kbmod::CTRL | vk::G,
            ShortcutAction::ViewWordWrap => kbmod::ALT | vk::Z,
        }
    }
}

struct SettingsCell(SemiRefCell<Settings>);
unsafe impl Sync for SettingsCell {}
static SETTINGS: SettingsCell = SettingsCell(SemiRefCell::new(Settings::new()));

impl Settings {
    /// Fills the given settings.json text buffer with some initial contents for convenience.
    pub fn bootstrap(tb: &mut TextBuffer) {
        tb.set_crlf(false);
        tb.write_raw(b"{\n  \"keymap\": {\n    \"edit.replace\": \"Ctrl+R\"\n  }\n}\n");
        tb.cursor_move_to_logical(Default::default());
        tb.mark_as_clean();
    }

    const fn new() -> Self {
        Settings {
            path: PathBuf::new(),
            file_associations: Vec::new(),
            shortcut_overrides: Vec::new(),
        }
    }

    pub fn borrow() -> Ref<'static, Settings> {
        SETTINGS.0.borrow()
    }

    pub fn reload() -> apperr::Result<()> {
        let s = &mut *SETTINGS.0.borrow_mut();

        // Reset all members if we had been loaded previously.
        if !s.path.as_os_str().is_empty() {
            *s = Settings::new();
        }

        s.load()
    }

    pub fn shortcut(action: ShortcutAction) -> InputKey {
        let settings = Settings::borrow();
        settings.shortcut_for(action)
    }

    /// Get the shortcut for a specific action (non-static version for internal use)
    fn shortcut_for(&self, action: ShortcutAction) -> InputKey {
        let id = action.id();
        self.shortcut_overrides
            .iter()
            .find(|(key, _)| key == id)
            .map_or_else(|| action.default_shortcut(), |(_, key)| *key)
    }

    /// Get all editor-related shortcuts as a struct for efficient access
    pub fn editor_shortcuts() -> edit::input::EditorShortcuts {
        let settings = Settings::borrow();
        edit::input::EditorShortcuts {
            undo: settings.shortcut_for(ShortcutAction::EditUndo),
            redo: settings.shortcut_for(ShortcutAction::EditRedo),
            cut: settings.shortcut_for(ShortcutAction::EditCut),
            copy: settings.shortcut_for(ShortcutAction::EditCopy),
            paste: settings.shortcut_for(ShortcutAction::EditPaste),
            select_all: settings.shortcut_for(ShortcutAction::EditSelectAll),
            word_wrap: settings.shortcut_for(ShortcutAction::ViewWordWrap),
        }
    }

    fn load(&mut self) -> apperr::Result<()> {
        self.path = match settings_json_path() {
            Some(p) => p,
            None => return Ok(()),
        };

        let scratch = scratch_arena(None);
        let str = match read_to_string(&scratch, &self.path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
            Ok(str) => str,
        };
        let Ok(json) = json::parse(&scratch, &str) else {
            return Err(apperr::Error::SettingsInvalid("Invalid JSON"));
        };
        let Some(root) = json.as_object() else {
            return Err(apperr::Error::SettingsInvalid("Non-object root"));
        };

        if let Some(f) = root.get_object("files.associations") {
            for &(mut key, ref value) in f.iter() {
                if !key.contains('/') {
                    key = arena_format!(&*scratch, "**/{key}").leak();
                }

                let Some(id) = value.as_str() else {
                    return Err(apperr::Error::SettingsInvalid("files.associations"));
                };
                let Some(language) = LANGUAGES.iter().find(|lang| lang.id == id) else {
                    return Err(apperr::Error::SettingsInvalid("language ID"));
                };

                self.file_associations.push((key.to_string(), language));
            }
        }

        if let Some(km) = root.get_object("keymap") {
            for &(action, ref value) in km.iter() {
                let Some(shortcut_str) = value.as_str() else {
                    return Err(apperr::Error::SettingsInvalid("keymap value"));
                };

                let Some(shortcut) = parse_shortcut(shortcut_str) else {
                    return Err(apperr::Error::SettingsInvalid("keymap shortcut"));
                };

                self.shortcut_overrides.push((action.to_string(), shortcut));
            }
        }

        Ok(())
    }
}

fn parse_shortcut(s: &str) -> Option<InputKey> {
    let mut modifiers = kbmod::NONE;
    let mut key = None;

    for part in s.split('+') {
        let token = part.trim();
        if token.is_empty() {
            return None;
        }

        if token.eq_ignore_ascii_case("ctrl") || token.eq_ignore_ascii_case("control") {
            modifiers |= kbmod::CTRL;
            continue;
        }
        if token.eq_ignore_ascii_case("alt") {
            modifiers |= kbmod::ALT;
            continue;
        }
        if token.eq_ignore_ascii_case("shift") {
            modifiers |= kbmod::SHIFT;
            continue;
        }

        if key.is_some() {
            return None;
        }
        key = parse_shortcut_key(token);
        key?;
    }

    key.map(|k| modifiers | k)
}

fn parse_shortcut_key(token: &str) -> Option<InputKey> {
    let upper = token.to_ascii_uppercase();
    let key = match upper.as_str() {
        "A" => vk::A,
        "B" => vk::B,
        "C" => vk::C,
        "D" => vk::D,
        "E" => vk::E,
        "F" => vk::F,
        "G" => vk::G,
        "H" => vk::H,
        "I" => vk::I,
        "J" => vk::J,
        "K" => vk::K,
        "L" => vk::L,
        "M" => vk::M,
        "N" => vk::N,
        "O" => vk::O,
        "P" => vk::P,
        "Q" => vk::Q,
        "R" => vk::R,
        "S" => vk::S,
        "T" => vk::T,
        "U" => vk::U,
        "V" => vk::V,
        "W" => vk::W,
        "X" => vk::X,
        "Y" => vk::Y,
        "Z" => vk::Z,
        "0" => vk::N0,
        "1" => vk::N1,
        "2" => vk::N2,
        "3" => vk::N3,
        "4" => vk::N4,
        "5" => vk::N5,
        "6" => vk::N6,
        "7" => vk::N7,
        "8" => vk::N8,
        "9" => vk::N9,
        "TAB" => vk::TAB,
        "ENTER" | "RETURN" => vk::RETURN,
        "ESC" | "ESCAPE" => vk::ESCAPE,
        "SPACE" => vk::SPACE,
        "BACK" | "BACKSPACE" => vk::BACK,
        "DELETE" | "DEL" => vk::DELETE,
        "INSERT" | "INS" => vk::INSERT,
        "HOME" => vk::HOME,
        "END" => vk::END,
        "UP" => vk::UP,
        "DOWN" => vk::DOWN,
        "LEFT" => vk::LEFT,
        "RIGHT" => vk::RIGHT,
        "PAGEUP" | "PGUP" => vk::PRIOR,
        "PAGEDOWN" | "PGDN" => vk::NEXT,
        "F1" => vk::F1,
        "F2" => vk::F2,
        "F3" => vk::F3,
        "F4" => vk::F4,
        "F5" => vk::F5,
        "F6" => vk::F6,
        "F7" => vk::F7,
        "F8" => vk::F8,
        "F9" => vk::F9,
        "F10" => vk::F10,
        "F11" => vk::F11,
        "F12" => vk::F12,
        "F13" => vk::F13,
        "F14" => vk::F14,
        "F15" => vk::F15,
        "F16" => vk::F16,
        "F17" => vk::F17,
        "F18" => vk::F18,
        "F19" => vk::F19,
        "F20" => vk::F20,
        "F21" => vk::F21,
        "F22" => vk::F22,
        "F23" => vk::F23,
        "F24" => vk::F24,
        _ => return None,
    };
    Some(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_shortcut() {
        assert!(parse_shortcut("Ctrl+N") == Some(kbmod::CTRL | vk::N));
        assert!(parse_shortcut("Ctrl+Shift+S") == Some(kbmod::CTRL_SHIFT | vk::S));
        assert!(parse_shortcut("F3") == Some(vk::F3));
        assert!(parse_shortcut("Alt+Z") == Some(kbmod::ALT | vk::Z));
    }

    #[test]
    fn test_settings_override() {
        // Manually inject an override
        {
            let s = &mut *SETTINGS.0.borrow_mut();
            s.shortcut_overrides.push(("file.new".to_string(), kbmod::CTRL_SHIFT | vk::N));
            s.shortcut_overrides.push(("edit.replace".to_string(), vk::F5));
        }

        assert!(Settings::shortcut(ShortcutAction::FileNew) == (kbmod::CTRL_SHIFT | vk::N));
        assert!(Settings::shortcut(ShortcutAction::EditReplace) == vk::F5);
        assert!(Settings::shortcut(ShortcutAction::FileOpen) == (kbmod::CTRL | vk::O));

        // Clean up
        {
            let s = &mut *SETTINGS.0.borrow_mut();
            s.shortcut_overrides.clear();
        }
    }
}

fn settings_json_path() -> Option<PathBuf> {
    let mut config_dir = config_dir()?;
    config_dir.push("settings.json");
    Some(config_dir)
}

fn config_dir() -> Option<PathBuf> {
    fn var_path(key: &str) -> Option<PathBuf> {
        std::env::var_os(key).map(PathBuf::from)
    }

    fn push(mut path: PathBuf, suffix: &str) -> PathBuf {
        path.push(suffix);
        path
    }

    #[cfg(target_os = "windows")]
    {
        var_path("APPDATA").map(|p| push(p, "Microsoft\\Edit"))
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        var_path("HOME").map(|p| push(p, "Library/Application Support/com.microsoft.edit"))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "ios")))]
    {
        var_path("XDG_CONFIG_HOME")
            .or_else(|| var_path("HOME").map(|p| push(p, ".config")))
            .map(|p| push(p, "msedit"))
    }
}
