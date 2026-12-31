//! Editing an existing configuration through the desktop backend.
use crate::{config::Config, setup_doctor::write_config, skills::sha256_hex};
use riposte_core::{
    clean::{clean_multiline, clean_single_line},
    pull::PrKey,
};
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
    /// Section, field and optional string value (removes key when trimmed value is empty).
    OptionalText(&'static str, &'static str, String),
    /// Position in the ordered team list, field and new value.
    Team(usize, &'static str, String),
}

fn remove_key_preserving_comments(doc: &mut DocumentMut, section: &str, key: &str) {
    let Some(table) = doc.get_mut(section).and_then(Item::as_table_mut) else {
        if let Some(table) = doc.get_mut(section).and_then(Item::as_table_like_mut) {
            table.remove(key);
        }
        return;
    };
    let keys: Vec<String> = table.iter().map(|(k, _)| k.to_owned()).collect();
    let Some(pos) = keys.iter().position(|k| k == key) else {
        return;
    };
    let prev_key = pos.checked_sub(1).and_then(|i| keys.get(i)).cloned();
    let next_key = keys.get(pos + 1).cloned();

    let Some((removed_key, removed_item)) = table.remove_entry(key) else {
        return;
    };

    let mut preserved = String::new();
    if let Some(prefix) = removed_key.leaf_decor().prefix().and_then(|r| r.as_str())
        && prefix.contains('#')
    {
        preserved.push_str(prefix);
        if !preserved.ends_with('\n') {
            preserved.push('\n');
        }
    }
    if let Some(suffix) = removed_item
        .as_value()
        .and_then(|v| v.decor().suffix())
        .and_then(|r| r.as_str())
        && let Some(hash_idx) = suffix.find('#')
    {
        preserved.push_str(suffix[hash_idx..].trim_end());
        preserved.push('\n');
    }

    if preserved.is_empty() {
        return;
    }

    if let Some(next_name) = next_key
        && let Some(mut next_k) = table.key_mut(&next_name)
    {
        let existing = next_k
            .leaf_decor()
            .prefix()
            .and_then(|r| r.as_str())
            .unwrap_or_default()
            .to_owned();
        next_k
            .leaf_decor_mut()
            .set_prefix(format!("{preserved}{existing}"));
    } else if let Some(prev_name) = prev_key
        && let Some(prev_val) = table.get_mut(&prev_name).and_then(Item::as_value_mut)
    {
        let existing = prev_val
            .decor()
            .suffix()
            .and_then(|r| r.as_str())
            .unwrap_or_default()
            .to_owned();
        prev_val
            .decor_mut()
            .set_suffix(format!("{existing}\n{}", preserved.trim_end_matches('\n')));
    } else {
        let existing = table
            .decor()
            .suffix()
            .and_then(|r| r.as_str())
            .unwrap_or_default()
            .to_owned();
        table
            .decor_mut()
            .set_suffix(format!("{existing}\n{}", preserved.trim_end_matches('\n')));
    }
}

/// Updates one setting without rebuilding the file from parsed defaults.
///
/// # Errors
/// Returns a diagnostic for invalid TOML or a missing team.
pub fn edit(text: &str, change: Edit) -> Result<String, String> {
    let mut doc = text
        .parse::<DocumentMut>()
        .map_err(|e| clean_single_line(&e.to_string()))?;
    if let Edit::OptionalText(section, key, value) = &change
        && value.trim().is_empty()
    {
        remove_key_preserving_comments(&mut doc, section, key);
        let out = doc.to_string();
        safe(&out)?;
        return Ok(if text.contains("\r\n") {
            out.replace("\r\n", "\n").replace('\n', "\r\n")
        } else {
            out
        });
    }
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
        Edit::Text(section, key, value) | Edit::OptionalText(section, key, value) => (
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

/// Adds or updates a `[[repo]]` entry for `repo_slug` pointing to `folder`, preserving
/// comments, formatting, line endings, and any existing `rex_session` or `agent` fields.
///
/// # Errors
/// Returns a display-safe diagnostic if `repo_slug`, `folder`, or the resulting TOML is invalid.
pub fn upsert_repo_folder(text: &str, repo_slug: &str, folder: &str) -> Result<String, String> {
    safe(text)?;
    let Some((owner, repo)) = repo_slug.trim().split_once('/') else {
        return Err("Invalid repository name; expected owner/repo.".into());
    };
    let canonical_slug = PrKey::new(owner, repo, 1)
        .map_err(|_| "Invalid repository name; expected owner/repo.".to_owned())?
        .repo_slug();

    if folder.contains(['\n', '\r', '\t']) || clean_multiline(folder) != folder {
        return Err("Folder path contains unsafe control or formatting characters.".into());
    }
    let valid_folder = (folder.starts_with('/') && folder.len() > 1)
        || folder
            .strip_prefix("~/")
            .is_some_and(|rest| !rest.is_empty());
    if !valid_folder {
        return Err("Folder path must start with \"/\" or \"~/\".".into());
    }

    let crlf = text.contains("\r\n");
    let mut doc = text
        .parse::<DocumentMut>()
        .map_err(|e| clean_single_line(&e.to_string()))?;

    let mut updated_existing = false;
    if let Some(tables) = doc.get_mut("repo").and_then(Item::as_array_of_tables_mut) {
        for table in tables.iter_mut() {
            if table
                .get("name")
                .and_then(Item::as_str)
                .is_some_and(|name| name.eq_ignore_ascii_case(&canonical_slug))
            {
                let mut val = Value::from(folder);
                if let Some(old) = table.get("folder").and_then(Item::as_value) {
                    *val.decor_mut() = old.decor().clone();
                }
                table.insert("folder", Item::Value(val));
                updated_existing = true;
                break;
            }
        }
    }

    let out = if updated_existing {
        let serialized = doc.to_string();
        if crlf {
            serialized.replace("\r\n", "\n").replace('\n', "\r\n")
        } else {
            serialized
        }
    } else {
        let newline = if crlf { "\r\n" } else { "\n" };
        let mut appended = text.to_owned();
        if !appended.is_empty() && !appended.ends_with('\n') {
            appended.push_str(newline);
        }
        if !appended.is_empty() && !appended.ends_with("\n\n") && !appended.ends_with("\r\n\r\n") {
            appended.push_str(newline);
        }
        let name_val = Value::from(canonical_slug.as_str()).to_string();
        let folder_val = Value::from(folder).to_string();
        appended.push_str("[[repo]]");
        appended.push_str(newline);
        appended.push_str("name = ");
        appended.push_str(&name_val);
        appended.push_str(newline);
        appended.push_str("folder = ");
        appended.push_str(&folder_val);
        appended.push_str(newline);
        appended
    };

    validate(&out)?;
    Ok(out)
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

    #[test]
    fn optional_text_sets_updates_and_clears_key_preserving_comments()
    -> Result<(), Box<dyn std::error::Error>> {
        let original = "owners = [\"acme\"]\n# keep\n[alerts]\nnotify = true\n";
        let with_quiet = edit(
            original,
            Edit::OptionalText("alerts", "quiet", "18:00-08:30".into()),
        )?;
        assert!(with_quiet.contains("quiet = \"18:00-08:30\""));
        assert!(validate(&with_quiet)?.alerts.quiet.is_some());

        let cleared = edit(
            &with_quiet,
            Edit::OptionalText("alerts", "quiet", "  ".into()),
        )?;
        assert!(!cleared.contains("quiet"));
        assert!(cleared.contains("# keep"));
        assert!(cleared.contains("notify = true"));
        assert!(validate(&cleared)?.alerts.quiet.is_none());
        Ok(())
    }

    #[test]
    fn upsert_repo_folder_appends_updates_in_place_and_validates()
    -> Result<(), Box<dyn std::error::Error>> {
        let original = "\
# Header comment
owners = [\"acme\"]

[[repo]]
name = \"acme/web-app\"
folder = \"~/old/web-app\" # moved later
rex_session = \"frontend\"
agent = \"codex\"
";
        // 1. Append a brand-new repo while preserving all existing comments and lines verbatim.
        let appended = upsert_repo_folder(original, "acme/api", "~/dev/api")?;
        assert!(appended.starts_with(original));
        assert!(appended.contains("[[repo]]\nname = \"acme/api\"\nfolder = \"~/dev/api\"\n"));
        let parsed = validate(&appended)?;
        assert_eq!(parsed.repos.len(), 2);
        assert_eq!(parsed.repos[1].name, "acme/api");
        assert_eq!(parsed.repos[1].folder, "~/dev/api");

        // 2. Update existing repo case-insensitively in place, keeping comments, rex_session, agent.
        let updated = upsert_repo_folder(&appended, "ACME/web-app", "~/Developer/web-app")?;
        assert!(updated.contains("# Header comment"));
        assert!(updated.contains("folder = \"~/Developer/web-app\" # moved later"));
        assert!(updated.contains("rex_session = \"frontend\""));
        assert!(updated.contains("agent = \"codex\""));
        let parsed = validate(&updated)?;
        assert_eq!(parsed.repos.len(), 2);
        assert_eq!(parsed.repos[0].folder, "~/Developer/web-app");
        assert_eq!(parsed.repos[0].rex_session, "frontend");

        // 3. CRLF preservation for both append and in-place update.
        let crlf =
            "owners = [\"acme\"]\r\n[[repo]]\r\nname = \"acme/web-app\"\r\nfolder = \"~/a\"\r\n";
        let crlf_updated = upsert_repo_folder(crlf, "acme/web-app", "~/b")?;
        assert!(crlf_updated.contains("\r\n"));
        assert!(!crlf_updated.replace("\r\n", "").contains('\n'));
        let crlf_appended = upsert_repo_folder(&crlf_updated, "acme/api", "~/c")?;
        assert!(!crlf_appended.replace("\r\n", "").contains('\n'));

        // 4. Consecutive spaces in real folder names are preserved intact.
        let spaced = upsert_repo_folder(original, "acme/design-kit", "~/dev/my  design  kit")?;
        let parsed_spaced = validate(&spaced)?;
        assert_eq!(parsed_spaced.repos[1].folder, "~/dev/my  design  kit");

        // 5. Reject invalid slugs, relative paths, leading whitespace, and control/bidi characters.
        assert!(upsert_repo_folder(original, "invalid-slug", "~/dev/x").is_err());
        assert!(upsert_repo_folder(original, "acme/api", "dev/api").is_err());
        assert!(upsert_repo_folder(original, "acme/api", " ~/dev/api").is_err());
        assert!(upsert_repo_folder(original, "acme/api", "/").is_err());
        assert!(upsert_repo_folder(original, "acme/api", "~/").is_err());
        assert!(upsert_repo_folder(original, "acme/api", "~/dev/\u{202e}api").is_err());
        assert!(upsert_repo_folder(original, "acme/api", "~/dev/\napi").is_err());
        Ok(())
    }

    #[test]
    fn optional_text_clear_preserves_standalone_and_inline_comments_in_all_positions()
    -> Result<(), String> {
        // 1. Middle key inside [alerts] with standalone comment above and inline comment on value.
        let middle = "\
# Before table
owners = [\"acme\"]

[alerts]
notify = true
# Quiet window after work
quiet = \"18:00-08:30\" # overnight quiet
sound = true
";
        let cleared = edit(middle, Edit::OptionalText("alerts", "quiet", String::new()))?;
        assert!(cleared.contains("# Before table"));
        assert!(cleared.contains("# Quiet window after work"));
        assert!(cleared.contains("# overnight quiet"));
        let parsed = validate(&cleared)?;
        assert!(parsed.alerts.quiet.is_none());
        assert!(parsed.alerts.sound);
        // Typing a replacement after clearing keeps both comments and produces valid TOML.
        let replaced = edit(
            &cleared,
            Edit::OptionalText("alerts", "quiet", "22:00-07:00".into()),
        )?;
        assert!(replaced.contains("# Quiet window after work"));
        assert!(replaced.contains("# overnight quiet"));
        assert!(validate(&replaced)?.alerts.quiet.is_some());

        // 2. Last key inside [alerts] followed by another table.
        let last = "\
owners = [\"acme\"]

[alerts]
notify = true # keep os alerts
# Evening silence
quiet = \"19:00-08:00\" # weeknights

[look]
motion = true
";
        let cleared_last = edit(last, Edit::OptionalText("alerts", "quiet", String::new()))?;
        assert!(cleared_last.contains("notify = true # keep os alerts"));
        assert!(cleared_last.contains("# Evening silence"));
        assert!(cleared_last.contains("# weeknights"));
        let parsed_last = validate(&cleared_last)?;
        assert!(parsed_last.alerts.quiet.is_none());
        assert!(parsed_last.look.motion);

        // 3. Only key inside [alerts].
        let only = "\
owners = [\"acme\"]

[alerts]
# Solo quiet comment
quiet = \"20:00-07:00\" # solo inline
";
        let cleared_only = edit(only, Edit::OptionalText("alerts", "quiet", String::new()))?;
        assert!(cleared_only.contains("# Solo quiet comment"));
        assert!(cleared_only.contains("# solo inline"));
        assert!(validate(&cleared_only)?.alerts.quiet.is_none());
        Ok(())
    }

    #[test]
    fn upsert_repo_folder_preserves_maintainer_flag_and_comments() -> Result<(), String> {
        let raw = "\
owners = [\"acme\"]

[[repo]]
name = \"acme/design-kit\"
folder = \"~/old/design-kit\"
rex_session = \"kit\"
agent = \"codex\"
maintainer = true # OSS repo
";
        let updated = upsert_repo_folder(raw, "acme/design-kit", "~/code/design-kit")?;
        assert!(updated.contains("maintainer = true # OSS repo"));
        let parsed = validate(&updated)?;
        assert_eq!(parsed.repos.len(), 1);
        assert_eq!(parsed.repos[0].folder, "~/code/design-kit");
        assert!(parsed.repos[0].maintainer);
        Ok(())
    }
}
