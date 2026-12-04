use serde::{Deserialize, Serialize};
use std::{io::Write, path::PathBuf};

pub(crate) fn data_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    let base = std::env::home_dir().map(|home| home.join("Library/Application Support"));
    #[cfg(not(target_os = "macos"))]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    base.unwrap_or_else(std::env::temp_dir)
        .join("YandexMusicRust")
}

pub(crate) fn save_json(name: &str, value: &impl Serialize) -> anyhow::Result<()> {
    let dir = data_dir();
    std::fs::create_dir_all(&dir)?;
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    file.write_all(&serde_json::to_vec(value)?)?;
    file.persist(dir.join(name))?;
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct RpcSettings {
    pub title: String,
    pub language: String,
    pub links: bool,
    pub activity_type: String,
}
impl Default for RpcSettings {
    fn default() -> Self {
        Self {
            title: "artist_track".into(),
            language: "ru".into(),
            links: true,
            activity_type: "playing".into(),
        }
    }
}
impl RpcSettings {
    pub fn load() -> Self {
        std::fs::read(data_dir().join("rpc.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Self>(&b).ok())
            .filter(|s| s.validate().is_ok())
            .unwrap_or_default()
    }
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            ["app", "artist", "artist_track", "track"].contains(&self.title.as_str())
                && ["ru", "en"].contains(&self.language.as_str())
                && ["listening", "playing"].contains(&self.activity_type.as_str()),
            "Некорректные настройки RPC"
        );
        Ok(())
    }
    pub fn save(&self) -> anyhow::Result<()> {
        save_json("rpc.json", self)
    }
    pub fn display_name(&self, artist: &str, title: &str) -> String {
        match self.title.as_str() {
            "artist" => artist.into(),
            "track" => title.into(),
            "artist_track" => format!("{artist} — {title}"),
            _ => "Яндекс Музыка".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaveStation {
    pub seed_track: Option<u64>,
    pub title: String,
}

impl Default for WaveStation {
    fn default() -> Self {
        Self {
            seed_track: None,
            title: "Моя волна".into(),
        }
    }
}

pub(crate) const WAVE_MOOD_IDS: &[&str] = &[
    "mood:calm",
    "mood:happy",
    "mood:sad",
    "mood:energetic",
    "mood:dream",
    "mood:dark",
    "mood:epic",
    "mood:relaxed",
    "activity:study-background",
    "activity:work-background",
    "activity:wake-up",
    "activity:run",
    "activity:workout",
    "activity:driving",
    "activity:road-trip",
    "activity:party",
    "activity:fall-asleep",
    "genre:alternative",
    "genre:indie",
    "genre:phonkgenre",
    "genre:ambientgenre",
    "genre:postpunk",
    "genre:jazz",
    "genre:electronics",
    "genre:allrock",
    "genre:classical",
    "genre:rap",
    "genre:soundtrack",
    "micro-genre:alternative-pop-rock",
    "micro-genre:alternative-indie-rock",
    "epoch:eighties",
    "epoch:nineties",
    "epoch:zeroes",
    "settingDiversity:discover",
    "settingDiversity:favorite",
    "settingDiversity:popular",
    "settingLanguage:russian",
    "settingLanguage:not-russian",
    "settingLanguage:without-words",
];

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_status_titles_show_the_selected_metadata() {
        let mut settings = RpcSettings::default();
        for (mode, expected) in [
            ("app", "Яндекс Музыка"),
            ("artist", "Автор"),
            ("artist_track", "Автор — Песня"),
            ("track", "Песня"),
        ] {
            settings.title = mode.into();
            assert_eq!(settings.display_name("Автор", "Песня"), expected);
            assert!(settings.validate().is_ok());
        }
        settings.title = "invalid".into();
        assert!(settings.validate().is_err());
    }
    #[test]
    fn old_rpc_settings_use_standard_activity_and_invalid_types_are_rejected() {
        let mut settings: RpcSettings = serde_json::from_value(serde_json::json!({
            "title": "track", "language": "ru", "links": true
        }))
        .unwrap();
        assert_eq!(settings.activity_type, "playing");
        settings.activity_type = "playing".into();
        assert!(settings.validate().is_ok());
        settings.activity_type = "unknown".into();
        assert!(settings.validate().is_err());
    }

    #[test]
    fn settings_round_trip_preserves_language_and_link_choice() {
        let settings = RpcSettings {
            title: "track".into(),
            language: "en".into(),
            links: false,
            activity_type: "playing".into(),
        };
        let decoded: RpcSettings =
            serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert_eq!(decoded.title, "track");
        assert_eq!(decoded.language, "en");
        assert!(!decoded.links);
        assert_eq!(decoded.activity_type, "playing");
    }
}
