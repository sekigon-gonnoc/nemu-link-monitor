use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use tauri::AppHandle;
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_store::StoreExt as _;

const STORE: &str = "settings.json";
const KEY: &str = "preferences";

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

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    battery_min_mv: u16,
    battery_max_mv: u16,
    swap_sides: bool,
    studio_port: String,
}

impl Profile {
    fn valid(&self) -> bool {
        self.battery_min_mv > 0
            && self.battery_min_mv < self.battery_max_mv
            && self.battery_max_mv <= 10000
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Preferences {
    pub profiles: BTreeMap<String, Profile>,
    // Empty rotates through connected dongles, "auto" keeps the first ID.
    pub primary: String,
    pub show_disconnected_history: bool,
    pub autostart: bool,
    pub notifications: bool,
    pub swap_sides: bool,
    pub low_threshold: u8,
    pub battery_min_mv: u16,
    pub battery_max_mv: u16,
    pub theme: Theme,
    pub language: Language,
    pub studio_rssi: bool,
    pub studio_port: String,
    pub check_updates_on_startup: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            profiles: BTreeMap::new(),
            primary: String::new(),
            show_disconnected_history: false,
            autostart: false,
            notifications: true,
            swap_sides: false,
            low_threshold: 20,
            battery_min_mv: 3300,
            battery_max_mv: 4200,
            theme: Theme::System,
            language: Language::Ja,
            studio_rssi: true,
            studio_port: String::new(),
            check_updates_on_startup: true,
        }
    }
}

impl Preferences {
    pub fn primary_id(&self, first: Option<&String>) -> String {
        if self.primary.is_empty() || self.primary == "auto" {
            first.cloned().unwrap_or_default()
        } else {
            self.primary.clone()
        }
    }

    pub fn for_device(&self, id: &str) -> Self {
        let mut result = self.clone();
        if let Some(profile) = self.profiles.get(id) {
            result.battery_min_mv = profile.battery_min_mv;
            result.battery_max_mv = profile.battery_max_mv;
            result.swap_sides = profile.swap_sides;
            result.studio_port = profile.studio_port.clone();
        }
        result
    }

    pub fn load(app: &AppHandle) -> Self {
        let mut settings: Self = app
            .store_builder(STORE)
            .disable_auto_save()
            .build()
            .ok()
            .and_then(|store| store.get(KEY))
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default();
        settings.profiles.remove("Legacy");
        settings.profiles.retain(|_, profile| profile.valid());
        settings.low_threshold = settings.low_threshold.clamp(1, 100);
        settings.battery_min_mv = settings.battery_min_mv.clamp(1, 10_000);
        settings.battery_max_mv = settings.battery_max_mv.clamp(1, 10_000);
        if settings.battery_min_mv >= settings.battery_max_mv {
            settings.battery_min_mv = 3300;
            settings.battery_max_mv = 4200;
        }
        if let Ok(enabled) = app.autolaunch().is_enabled() {
            settings.autostart = enabled;
        }
        settings
    }

    pub fn save(&mut self, app: &AppHandle, previous: &Self) -> Result<(), String> {
        if !(1..=100).contains(&self.low_threshold) {
            return Err("Battery threshold must be between 1 and 100".into());
        }
        if !(1..=10_000).contains(&self.battery_min_mv)
            || !(1..=10_000).contains(&self.battery_max_mv)
            || self.battery_min_mv >= self.battery_max_mv
        {
            return Err("Battery voltage range must satisfy 1 <= min < max <= 10000 mV".into());
        }
        for profile in self.profiles.values_mut() {
            if !profile.valid() {
                return Err("Invalid dongle voltage range".into());
            }
            profile.studio_port = profile.studio_port.trim().into();
        }
        self.studio_port = self.studio_port.trim().to_owned();
        let store = app
            .store_builder(STORE)
            .disable_auto_save()
            .build()
            .map_err(|error| error.to_string())?;
        let previous_value = serde_json::to_value(previous).map_err(|error| error.to_string())?;
        let value = serde_json::to_value(&*self).map_err(|error| error.to_string())?;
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
        store.set(KEY, value);
        if let Err(error) = store.save() {
            store.set(KEY, previous_value);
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
    fn existing_defaults_and_dongle_overrides_are_independent() {
        let mut settings: Preferences =
            serde_json::from_str(r#"{"batteryMinMv":3100,"batteryMaxMv":4100}"#).unwrap();
        assert!(settings.primary.is_empty());
        assert!(!settings.show_disconnected_history);
        let first = "USB-A".to_string();
        assert_eq!(settings.primary_id(Some(&first)), first);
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
        assert_eq!(saved.primary_id(Some(&first)), "USB-B");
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
