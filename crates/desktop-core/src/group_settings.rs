//! What each group of recordings trains from: the label columns its rows are read with, in order (`groups.json` in the
//! Model Lab folder).
//!
//! A row trains on the first chosen column that has a value; the next one is used where the first is blank. A hand label of
//! "no label" (`NO_LABEL`) in a chosen column clears the row, as it always has. A group with no setting, and a recording in
//! no group, train from the recorded column alone ([`DEFAULT_COLUMNS`]).
//!
//! The columns a recording trains from go into each run's spec (`label_training::build_spec`), which the run keeps, so a
//! model can always be traced back to the labels it learnt.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::host::{Host, State};
use serde::{Deserialize, Serialize};

use crate::dataset_files::MANUAL_LABEL_COLUMN;
use crate::model_lab::{self, ModelLabRuntime};

const FILE_NAME: &str = "groups.json";

/// The recorded label column: what the Recorder, an import or the camera wrote.
pub const RECORDED_COLUMN: &str = "label";

/// The columns a row can train from.
pub const COLUMNS: [&str; 2] = [MANUAL_LABEL_COLUMN, RECORDED_COLUMN];

/// What a group with no setting trains from.
pub const DEFAULT_COLUMNS: [&str; 1] = [RECORDED_COLUMN];

/// What runs trained from before groups had a setting: the hand label where there is one, otherwise the recorded one.
pub const HAND_THEN_RECORDED: [&str; 2] = [MANUAL_LABEL_COLUMN, RECORDED_COLUMN];

/// The group whose recordings were checked by hand, which trains from its hand labels until it is set otherwise.
const HAND_CHECKED_GROUP: &str = "Manual Verified";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupSetting {
    pub label_columns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupSettings {
    pub groups: BTreeMap<String, GroupSetting>,
}

impl Default for GroupSettings {
    /// Before anything is saved: the hand-checked group trains from its hand labels, every other from the recorded ones.
    fn default() -> Self {
        Self {
            groups: BTreeMap::from([(
                HAND_CHECKED_GROUP.to_string(),
                GroupSetting {
                    label_columns: HAND_THEN_RECORDED.iter().map(ToString::to_string).collect(),
                },
            )]),
        }
    }
}

impl GroupSettings {
    /// The columns a recording in `group` trains from.
    pub fn columns_for(&self, group: Option<&str>) -> Vec<String> {
        group
            .and_then(|g| self.groups.get(g))
            .map(|s| s.label_columns.clone())
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| DEFAULT_COLUMNS.iter().map(ToString::to_string).collect())
    }
}

/// Columns that can be saved: one or more of [`COLUMNS`], each once.
pub fn check_columns(columns: &[String]) -> Result<(), String> {
    if columns.is_empty() {
        return Err("choose at least one label column".into());
    }
    for (i, column) in columns.iter().enumerate() {
        if !COLUMNS.contains(&column.as_str()) {
            return Err(format!(
                "'{column}' is not a label column: use {}",
                COLUMNS.join(" or ")
            ));
        }
        if columns[..i].contains(column) {
            return Err(format!("'{column}' is chosen twice"));
        }
    }
    Ok(())
}

fn path(app: &Host) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join(model_lab::MODEL_LAB_DIR_NAME)
        .join(FILE_NAME))
}

/// The saved settings, or the defaults while none are saved. An unreadable file is reported, not replaced: it is the
/// user's choice of what each group trains on.
pub fn load_from(path: &Path) -> Result<GroupSettings, String> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|e| format!("could not read {}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(GroupSettings::default()),
        Err(e) => Err(format!("could not read {}: {e}", path.display())),
    }
}

pub fn load(app: &Host) -> Result<GroupSettings, String> {
    load_from(&path(app)?)
}

fn save_to(path: &Path, settings: &GroupSettings) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(
        &tmp,
        serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// Sets what `group` trains from (`columns` None: the default, recorded labels), and returns every group's setting.
pub fn set_in(
    path: &Path,
    group: &str,
    columns: Option<Vec<String>>,
) -> Result<GroupSettings, String> {
    let group = group.trim();
    if group.is_empty() {
        return Err("a recording in no group trains from its recorded labels".into());
    }
    let mut settings = load_from(path)?;
    match columns {
        Some(columns) => {
            check_columns(&columns)?;
            settings.groups.insert(
                group.to_string(),
                GroupSetting {
                    label_columns: columns,
                },
            );
        }
        None => {
            settings.groups.remove(group);
        }
    }
    save_to(path, &settings)?;
    Ok(settings)
}

/// Every group's setting. A group not listed trains from its recorded labels.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn get_group_settings(app: Host) -> Result<GroupSettings, String> {
    load(&app)
}

/// Sets which label columns a group trains from, in order (`columns` None: back to the recorded labels).
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn set_group_label_columns(
    group: String,
    columns: Option<Vec<String>>,
    app: Host,
    runtime: State<'_, ModelLabRuntime>,
) -> Result<GroupSettings, String> {
    let _guard = runtime
        .lock
        .lock()
        .map_err(|_| "model lab lock was poisoned".to_string())?;
    set_in(&path(&app)?, &group, columns)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cols(list: &[&str]) -> Vec<String> {
        list.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn with_nothing_saved_the_hand_checked_group_trains_from_hand_labels_and_the_rest_from_recorded_ones()
     {
        let dir = tempfile::tempdir().unwrap();
        let settings = load_from(&dir.path().join(FILE_NAME)).unwrap();
        assert_eq!(
            settings.columns_for(Some("Manual Verified")),
            cols(&["manual_label", "label"])
        );
        assert_eq!(settings.columns_for(Some("openwatch")), cols(&["label"]));
        assert_eq!(settings.columns_for(None), cols(&["label"]));
    }

    #[test]
    fn a_group_s_columns_are_saved_and_can_go_back_to_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        set_in(&path, "Noisy", Some(cols(&["manual_label", "label"]))).unwrap();
        let saved = load_from(&path).unwrap();
        assert_eq!(
            saved.columns_for(Some("Noisy")),
            cols(&["manual_label", "label"])
        );
        // Saving one group keeps the hand-checked group's default.
        assert_eq!(
            saved.columns_for(Some("Manual Verified")),
            cols(&["manual_label", "label"])
        );
        set_in(&path, "Manual Verified", None).unwrap();
        assert_eq!(
            load_from(&path)
                .unwrap()
                .columns_for(Some("Manual Verified")),
            cols(&["label"])
        );
    }

    #[test]
    fn only_known_columns_each_once_can_be_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        assert!(set_in(&path, "g", Some(vec![])).is_err());
        assert!(set_in(&path, "g", Some(cols(&["label_camera"]))).is_err());
        assert!(set_in(&path, "g", Some(cols(&["label", "label"]))).is_err());
        assert!(set_in(&path, " ", Some(cols(&["label"]))).is_err());
        assert!(!path.exists(), "nothing refused is saved");
    }

    #[test]
    fn an_unreadable_file_is_reported_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        fs::write(&path, "not json").unwrap();
        assert!(load_from(&path).is_err());
        assert!(set_in(&path, "g", Some(cols(&["label"]))).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "not json");
    }
}
