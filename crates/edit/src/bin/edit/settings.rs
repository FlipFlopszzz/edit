use std::path::PathBuf;

use edit::buffer::TextBuffer;
use edit::cell::{Ref, SemiRefCell};
use edit::json;
use edit::lsh::{LANGUAGES, Language};
use stdext::arena::{read_to_string, scratch_arena};
use stdext::arena_format;

use crate::apperr;

#[derive(Clone, Debug)]
pub struct EditorConfig {
    pub line_ending: Option<LineEnding>,
    pub word_wrap: Option<bool>,
    pub indent_with_tabs: Option<bool>,
    pub tab_size: Option<u8>,
    /// Auto-pair characters. Default: ["\"", "'", "`", "(", "[", "{"]
    pub auto_pairs: Option<Vec<char>>,
}

#[derive(Clone, Copy, Debug)]
pub enum LineEnding {
    Lf,
    Crlf,
}

impl EditorConfig {
    pub const fn empty() -> Self {
        Self {
            line_ending: None,
            word_wrap: None,
            indent_with_tabs: None,
            tab_size: None,
            auto_pairs: None,
        }
    }

    /// Get auto-pair characters, using defaults if not configured
    pub fn auto_pairs(&self) -> Vec<char> {
        self.auto_pairs.clone().unwrap_or_else(|| vec!['"', '\'', '`', '(', '[', '{'])
    }
}

pub struct Settings {
    pub path: PathBuf,
    pub file_associations: Vec<(String, &'static Language)>,
    pub editor: EditorConfig,
}

struct SettingsCell(SemiRefCell<Settings>);
unsafe impl Sync for SettingsCell {}
static SETTINGS: SettingsCell = SettingsCell(SemiRefCell::new(Settings::new()));

impl Settings {
    /// Fills the given settings.json text buffer with some initial contents for convenience.
    pub fn bootstrap(tb: &mut TextBuffer) {
        tb.set_crlf(false);
        tb.write_raw(b"{\n}\n");
        tb.cursor_move_to_logical(Default::default());
        tb.mark_as_clean();
    }

    const fn new() -> Self {
        Settings {
            path: PathBuf::new(),
            file_associations: Vec::new(),
            editor: EditorConfig::empty(),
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

        if let Some(editor_obj) = root.get_object("editor") {
            self.editor = parse_editor_config(editor_obj)?;
        }

        Ok(())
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

fn parse_editor_config(obj: edit::json::Object) -> apperr::Result<EditorConfig> {
    let mut editor = EditorConfig::empty();

    for &(key, ref value) in obj.iter() {
        match key {
            "lineEnding" | "line_ending" => {
                if let Some(s) = value.as_str() {
                    editor.line_ending = Some(match s.to_ascii_lowercase().as_str() {
                        "lf" | "unix" => LineEnding::Lf,
                        "crlf" | "windows" => LineEnding::Crlf,
                        _ => return Err(apperr::Error::SettingsInvalid("invalid line ending")),
                    });
                }
            }
            "wordWrap" | "word_wrap" => {
                if let Some(b) = value.as_bool() {
                    editor.word_wrap = Some(b);
                }
            }
            "indentWithTabs" | "indent_with_tabs" => {
                if let Some(b) = value.as_bool() {
                    editor.indent_with_tabs = Some(b);
                }
            }
            "tabSize" | "tab_size" => {
                if let Some(n) = value.as_number() {
                    let size = n.trunc() as u64;
                    if size < 1 || size > 8 {
                        return Err(apperr::Error::SettingsInvalid("tabSize must be 1-8"));
                    }
                    editor.tab_size = Some(size as u8);
                }
            }
            "autoPairs" | "auto_pairs" => {
                // If set to false, use empty array to disable
                if let Some(b) = value.as_bool() {
                    editor.auto_pairs =
                        Some(if b { vec!['"', '\'', '`', '(', '[', '{'] } else { Vec::new() });
                }
            }
            "autoPairCharacters" | "auto_pair_characters" => {
                if let Some(arr) = value.as_array() {
                    let mut chars = Vec::new();
                    for val in arr.iter() {
                        if let Some(s) = val.as_str() {
                            // Take first character of each string
                            if let Some(c) = s.chars().next() {
                                chars.push(c);
                            }
                        }
                    }
                    editor.auto_pairs = Some(chars);
                }
            }
            _ => {}
        }
    }

    Ok(editor)
}
