//! Editing an existing configuration through the desktop backend.
use crate::{config::Config, setup_doctor::write_config, skills::sha256_hex};
use riposte_core::clean::{clean_multiline, clean_single_line};
use std::{
    fs,
    path::{Path, PathBuf},
};
use toml_edit::{DocumentMut, Item, Table, Value};

/// A snapshot kept separate from the draft, including the original symlink target.
#[derive(Debug)]
pub struct SettingsDocument {
    original: String,
    target: Option<PathBuf>,
    label: String,
}

fn safe(text: &str) -> Result<(), String> {
    if clean_multiline(text) != text.replace("\r\n", "\n").replace('\t', " ") {
        return Err("Remove control or invisible formatting characters in a text editor.".into());
    }
    Ok(())
}

impl SettingsDocument {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let target = path.canonicalize().map_err(|e| e.to_string())?;
        let original = fs::read_to_string(&target).map_err(|e| e.to_string())?;
        safe(&original)?;
        Ok(Self {
            original,
            target: Some(target),
            label: clean_single_line(&path.to_string_lossy()),
        })
    }

    pub(crate) fn demo(original: String) -> Self {
        Self {
            original,
            target: None,
            label: "Demo · config.toml · In memory only".into(),
        }
    }

    /// Original text, including comments.
    pub fn text(&self) -> &str {
        &self.original
    }

    /// Display path or demo scope.
    pub fn label(&self) -> &str {
        &self.label
    }

    pub(crate) fn save(&self, path: &Path, text: &str) -> Result<(), String> {
        safe(text)?;
        let target = path.canonicalize().map_err(|e| e.to_string())?;
        if self.target.as_ref() != Some(&target) {
            return Err("Configuration path changed. Reopen Settings.".into());
        }
        write_config(
            path,
            &target,
            Some(&sha256_hex(self.original.as_bytes())),
            text,
            |_| {},
        )
        .map_err(|e| clean_single_line(&e.to_string()))
    }
}

/// Validates an editable draft with the same rules as a live reload.
///
/// # Errors
/// Returns a display-safe diagnostic for invalid syntax, values or unsafe text.
pub fn validate(text: &str) -> Result<Config, String> {
    safe(text)?;
    Config::parse_str(text, Path::new("config.toml")).map_err(|e| clean_single_line(&e.to_string()))
}

/// A guided edit to a single field of the current draft.
#[derive(Clone, Debug)]
pub enum Edit {
    /// Section, field and desired toggle state.
    Toggle(&'static str, &'static str, bool),
    /// Section, field and new string value.
    Text(&'static str, &'static str, String),
    /// Position in the ordered team list, field and new value.
    Team(usize, &'static str, String),
}

/// Updates one setting without rebuilding the file from parsed defaults.
///
/// # Errors
/// Returns a diagnostic for invalid TOML or a missing team.
pub fn edit(text: &str, change: Edit) -> Result<String, String> {
    let mut doc = text
        .parse::<DocumentMut>()
        .map_err(|e| clean_single_line(&e.to_string()))?;
    let (parent, key, mut value) = match change {
        Edit::Team(index, key, value) => (
            doc.get_mut("team").and_then(|t| t.get_mut(index)),
            key,
            Value::from(value),
        ),
        Edit::Toggle(section, key, value) => (
            Some(doc.entry(section).or_insert(Item::Table(Table::new()))),
            key,
            Value::from(value),
        ),
        Edit::Text(section, key, value) => (
            Some(doc.entry(section).or_insert(Item::Table(Table::new()))),
            key,
            Value::from(value),
        ),
    };
    let table = parent
        .and_then(Item::as_table_like_mut)
        .ok_or("Check the table in config.toml.")?;
    if let Some(old) = table.get(key).and_then(Item::as_value) {
        *value.decor_mut() = old.decor().clone();
    }
    table.insert(key, Item::Value(value));
    let out = doc.to_string();
    safe(&out)?;
    Ok(if text.contains("\r\n") {
        out.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        out
    })
}

/// Reads the explicit value of a text field for guided editing.
pub fn field(text: &str, section: &str, key: &str) -> Option<String> {
    let doc = text.parse::<DocumentMut>().ok()?;
    doc.get(section)?.get(key)?.as_str().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{backend::UiBackend, demo::DemoBackend};

    #[test]
    fn guarded_save() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        let text = "owners = ['acme']\n# keep\n[look]\nmotion = true # keep this too\n";
        fs::write(&path, text)?;
        let doc = SettingsDocument::open(&path)?;
        let new = edit(text, Edit::Toggle("look", "motion", false))?;
        assert_eq!(new, text.replace("true", "false"));
        assert!(doc.save(&path, "broken").is_err());
        assert_eq!(fs::read_to_string(&path)?, text);
        doc.save(&path, &new)?;
        assert!(doc.save(&path, text).is_err());
        assert_eq!(fs::read_to_string(&path)?, new);
        fs::write(&path, "# \u{202e}")?;
        assert!(SettingsDocument::open(&path).is_err());
        Ok(())
    }

    #[test]
    fn demo_edits_are_local_and_published() -> Result<(), Box<dyn std::error::Error>> {
        let backend = DemoBackend::new();
        let doc = backend.open_settings()?;
        let new = edit(doc.text(), Edit::Team(1, "key", "TEST".into()))?;
        let new = edit(&new, Edit::Toggle("look", "motion", false))?;
        let new = edit(&new, Edit::Team(0, "finish", "auto".into()))?;
        backend.save_settings(&doc, &new)?;
        let snapshot = backend.current_snapshot();
        let warning = snapshot
            .config
            .auto_exposure
            .as_ref()
            .ok_or("missing warning")?;
        assert_eq!(warning.newly_exposed_teams, ["WEB"]);
        assert!(!backend.current_snapshot().config.motion);
        assert_eq!(backend.current_snapshot().config.team_keys[1], "TEST");
        assert_eq!(DemoBackend::new().open_settings()?.text(), doc.text());
        Ok(())
    }
}
