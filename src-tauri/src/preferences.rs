use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::Path,
};
use tauri::{AppHandle, Manager};
use tauri_plugin_autostart::ManagerExt as _;

const STORE: &str = "settings.json";
const VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Language {
    #[default]
    Ja,
    En,
}

impl Language {
    pub fn text(self, ja: &'static str, en: &'static str) -> &'static str {
        match self {
            Self::Ja => ja,
            Self::En => en,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

impl Theme {
    pub fn native(self) -> Option<tauri::Theme> {
        match self {
            Self::System => None,
            Self::Light => Some(tauri::Theme::Light),
            Self::Dark => Some(tauri::Theme::Dark),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Profile {
    battery_min_mv: u16,
    battery_max_mv: u16,
    pub swap_sides: bool,
    pub studio_port: String,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            battery_min_mv: 3300,
            battery_max_mv: 4200,
            swap_sides: false,
            studio_port: String::new(),
        }
    }
}

impl Profile {
    fn valid(&self) -> bool {
        self.battery_min_mv > 0
            && self.battery_min_mv < self.battery_max_mv
            && self.battery_max_mv <= 10000
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Preferences {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_first_profile: Option<Profile>,
    pub profiles: BTreeMap<String, Profile>,
    // Empty rotates through connected dongles, "auto" keeps the first ID.
    pub primary: String,
    pub show_disconnected_history: bool,
    pub autostart: bool,
    pub notifications: bool,
    pub low_threshold: u8,
    pub theme: Theme,
    pub language: Language,
    pub studio_rssi: bool,
    pub check_updates_on_startup: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            pending_first_profile: None,
            profiles: BTreeMap::new(),
            primary: String::new(),
            show_disconnected_history: false,
            autostart: false,
            notifications: true,
            low_threshold: 20,
            theme: Theme::System,
            language: Language::Ja,
            studio_rssi: true,
            check_updates_on_startup: true,
        }
    }
}

impl Preferences {
    pub fn primary_id<'a>(&self, connected: impl Iterator<Item = &'a String>) -> String {
        let mut connected = connected.peekable();
        let first = connected.peek().copied();
        connected
            .find(|id| **id == self.primary)
            .or(first)
            .cloned()
            .unwrap_or_default()
    }

    pub fn for_device(&self, id: &str) -> Profile {
        self.profiles.get(id).cloned().unwrap_or_default()
    }

    pub fn bind_first(&mut self, id: &str) -> bool {
        let Some(profile) = self.pending_first_profile.take() else {
            return false;
        };
        self.profiles.entry(id.to_owned()).or_insert(profile);
        true
    }

    pub fn forget(&mut self, id: &str) {
        self.profiles.remove(id);
        if self.primary == id {
            self.primary.clear();
        }
    }

    fn validate(&mut self) -> Result<(), String> {
        if !(1..=100).contains(&self.low_threshold) {
            return Err("Invalid low battery threshold".into());
        }
        for profile in self
            .profiles
            .values_mut()
            .chain(self.pending_first_profile.iter_mut())
        {
            if !profile.valid() {
                return Err("Invalid dongle voltage range".into());
            }
            profile.studio_port = profile.studio_port.trim().into();
        }
        Ok(())
    }

    fn decode(mut root: serde_json::Value) -> Result<Self, String> {
        let object = root.as_object_mut().ok_or("Invalid settings.json")?;
        // The old store could create an empty document before the first edit.
        if object.is_empty() {
            return Ok(Self::default());
        }
        let version = object.remove("version");
        let mut value = object.remove("preferences").ok_or("Missing preferences")?;
        if !object.is_empty() {
            return Err("Unexpected settings.json fields".into());
        }
        if let Some(version) = version {
            if version != VERSION {
                return Err(format!("Unsupported settings.json version: {version}"));
            }
        } else {
            // Unversioned single- and multi-dongle releases shared these global fields.
            let old = value.as_object_mut().ok_or("Invalid legacy preferences")?;
            let mut profile = serde_json::to_value(Profile::default()).unwrap();
            let mut found = false;
            for (key, field) in profile.as_object_mut().unwrap() {
                if let Some(v) = old.remove(key) {
                    *field = v;
                    found = true;
                }
            }
            if found {
                old.insert("pendingFirstProfile".into(), profile);
            }
            for (key, v) in serde_json::to_value(Self::default())
                .unwrap()
                .as_object()
                .unwrap()
            {
                old.entry(key).or_insert_with(|| v.clone());
            }
            if let Some(profiles) = old.get_mut("profiles").and_then(|v| v.as_object_mut()) {
                profiles.remove("Legacy");
            }
        }
        let mut settings: Self = serde_json::from_value(value).map_err(|e| e.to_string())?;
        settings.validate()?;
        Ok(settings)
    }

    fn write(&self, path: &Path) -> io::Result<()> {
        fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_extension("json.tmp");
        {
            let mut file = fs::File::create(&tmp)?;
            let document = serde_json::json!({"version":VERSION,"preferences":self});
            serde_json::to_writer_pretty(&mut file, &document).map_err(io::Error::other)?;
            file.write_all(b"\n")?;
            file.sync_all()?;
        }
        fs::rename(tmp, path)
    }

    fn read(path: &Path) -> io::Result<Self> {
        let (mut settings, mut changed) = match fs::read(path) {
            Ok(bytes) => {
                let document: serde_json::Value =
                    serde_json::from_slice(&bytes).map_err(io::Error::other)?;
                let legacy = document.get("version").is_none();
                (Self::decode(document).map_err(io::Error::other)?, legacy)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (Self::default(), true),
            Err(e) => return Err(e),
        };
        if settings.pending_first_profile.is_some() {
            let history = path.parent().unwrap().join("battery-history");
            if let Some(id) = crate::battery_history::first_device(&history, None)? {
                changed |= settings.bind_first(&id);
            }
        }
        if changed {
            settings.write(path)?;
        }
        Ok(settings)
    }

    pub fn load(app: &AppHandle) -> io::Result<Self> {
        let path = app
            .path()
            .app_data_dir()
            .map_err(io::Error::other)?
            .join(STORE);
        let mut settings =
            Self::read(&path).map_err(|e| io::Error::other(format!("{}: {e}", path.display())))?;
        if let Ok(enabled) = app.autolaunch().is_enabled() {
            settings.autostart = enabled;
        }
        Ok(settings)
    }

    pub fn save(&mut self, app: &AppHandle, previous: &Self) -> Result<(), String> {
        self.validate()?;
        let path = app
            .path()
            .app_data_dir()
            .map_err(|e| e.to_string())?
            .join(STORE);
        let changed_autostart = self.autostart != previous.autostart;
        let autolaunch = app.autolaunch();
        let set_autostart = |enabled| {
            if enabled {
                autolaunch.enable()
            } else {
                autolaunch.disable()
            }
        };
        if changed_autostart {
            set_autostart(self.autostart).map_err(|error| error.to_string())?;
        }
        if let Err(error) = self.write(&path) {
            if changed_autostart {
                set_autostart(previous.autostart)
                    .map_err(|rollback| format!("{error}. Autostart rollback: {rollback}"))?;
            }
            return Err(error.to_string());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_file_migrates_once_and_rejects_incompatible_schema_without_rewriting() {
        let root = std::env::temp_dir().join(format!("nemu-settings-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let path = root.join(STORE);
        let legacy = serde_json::json!({"preferences":{
            "batteryMinMv":3000,"batteryMaxMv":4100,"studioPort":" COM9 ","swapSides":true,"notifications":false
        }});
        fs::write(&path, legacy.to_string()).unwrap();
        let pending = Preferences::read(&path).unwrap();
        assert!(pending.pending_first_profile.is_some());
        assert!(!pending.notifications);
        crate::battery_history::first_device(&root.join("battery-history"), Some("USB-B")).unwrap();
        let migrated = Preferences::read(&path).unwrap();
        let b = migrated.for_device("USB-B");
        assert_eq!(
            (
                b.battery_min_mv,
                b.battery_max_mv,
                b.swap_sides,
                b.studio_port.as_str()
            ),
            (3000, 4100, true, "COM9")
        );
        assert_eq!(migrated.for_device("USB-A"), Profile::default());
        let document: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(document["version"], VERSION);
        for key in [
            "pendingFirstProfile",
            "swapSides",
            "batteryMinMv",
            "batteryMaxMv",
            "studioPort",
        ] {
            assert!(document["preferences"].get(key).is_none());
        }
        assert!(Preferences::read(&path)
            .unwrap()
            .pending_first_profile
            .is_none());
        let mut future = document.clone();
        future["version"] = serde_json::json!(VERSION + 1);
        let mut invalid = document.clone();
        invalid["preferences"]["profiles"]["USB-B"]["batteryMaxMv"] = serde_json::json!(2000);
        let mut missing = document;
        missing["preferences"]
            .as_object_mut()
            .unwrap()
            .remove("profiles");
        for bad in [future, invalid, missing] {
            fs::write(&path, bad.to_string()).unwrap();
            assert!(Preferences::read(&path).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), bad.to_string());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn explicit_profiles_win_and_forgetting_resets_only_the_matching_pin() {
        let mut prefs=Preferences::decode(serde_json::json!({"preferences":{
            "primary":"USB-A","swapSides":true,
            "profiles":{"USB-A":{"batteryMinMv":3200,"batteryMaxMv":4000,"studioPort":"COM3","swapSides":false}}
        }})).unwrap();
        assert!(prefs.bind_first("USB-A"));
        assert!(!prefs.for_device("USB-A").swap_sides);
        assert_eq!(prefs.for_device("USB-A").studio_port, "COM3");
        prefs.forget("USB-B");
        assert_eq!(prefs.primary, "USB-A");
        prefs.forget("USB-A");
        assert!(prefs.primary.is_empty());
        assert!(prefs.profiles.is_empty());
    }

    #[test]
    fn existing_defaults_and_dongle_overrides_are_independent() {
        let mut settings: Preferences = Preferences::decode(
            serde_json::json!({"preferences":{"batteryMinMv":3100,"batteryMaxMv":4100}}),
        )
        .unwrap();
        assert!(settings.primary.is_empty());
        assert!(!settings.show_disconnected_history);
        let first = "USB-A".to_string();
        assert!(settings.bind_first(&first));
        assert_eq!(settings.primary_id([&first].into_iter()), first);
        settings.primary = "USB-B".into();
        settings.profiles.insert(
            "USB-B".into(),
            Profile {
                battery_min_mv: 3350,
                battery_max_mv: 4250,
                swap_sides: true,
                studio_port: "COM8".into(),
            },
        );
        let saved: Preferences =
            serde_json::from_value(serde_json::to_value(settings).unwrap()).unwrap();
        assert_eq!(saved.primary_id([&first].into_iter()), first);
        let a = saved.for_device(&first);
        let b = saved.for_device("USB-B");
        assert_eq!(
            (a.battery_min_mv, a.battery_max_mv, a.swap_sides),
            (3100, 4100, false)
        );
        assert_eq!(
            (b.battery_min_mv, b.battery_max_mv, b.swap_sides),
            (3350, 4250, true)
        );
        assert!(a.studio_port.is_empty());
        assert_eq!(b.studio_port, "COM8");
    }
}
