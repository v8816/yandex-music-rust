use anyhow::{Context, Result, ensure};
use reqwest::{
    Url,
    blocking::{Client, Response},
    redirect::Policy,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io::{Read, Write},
    path::PathBuf,
    time::Duration,
};

pub const PROJECT: &str = "https://github.com/Iakovyt/Yandex-Music-UnCensored";
const DATA: &str =
    "https://raw.githubusercontent.com/Iakovyt/Yandex-Music-UnCensored-Data/refs/heads/main/";
const MAX_CATALOG: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Visual {
    #[default]
    Cover,
    Pulse,
    Orbit,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub visual: Visual,
    pub fallback: bool,
}

fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("YandexMusicRust")
}

impl Settings {
    pub fn load() -> Self {
        std::fs::read(data_dir().join("uncensored.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(self) -> Result<()> {
        let dir = data_dir();
        std::fs::create_dir_all(&dir)?;
        let mut file = tempfile::NamedTempFile::new_in(&dir)?;
        file.write_all(&serde_json::to_vec(&self)?)?;
        file.persist(dir.join("uncensored.json"))?;
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    schema_version: u32,
    count: usize,
    tracks: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    id: serde_json::Value,
    status: String,
    url: String,
    provenance: Provenance,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Provenance {
    basis: String,
    evidence_url: String,
    verified_at: String,
}

pub(crate) struct Catalog {
    http: Client,
    entries: HashMap<u64, Url>,
}

impl Catalog {
    pub fn fetch() -> Result<Self> {
        let http = Client::builder()
            .user_agent(concat!("YandexMusicRust/", env!("CARGO_PKG_VERSION")))
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(20))
            .build()?;
        let response = http
            .get(format!("{DATA}catalog.json"))
            .send()?
            .error_for_status()?;
        ensure!(response.status().is_success(), "Каталог не ответил");
        let mut bytes = Vec::new();
        response.take(MAX_CATALOG + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 <= MAX_CATALOG, "Каталог слишком большой");
        Ok(Self {
            http,
            entries: parse(&bytes)?,
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn contains(&self, id: u64) -> bool {
        self.entries.contains_key(&id)
    }

    pub fn audio(&self, id: u64) -> Result<Response> {
        let url = self
            .entries
            .get(&id)
            .context("В каталоге нет проверенной записи этого трека")?;
        let response = self.http.get(url.clone()).send()?.error_for_status()?;
        ensure!(response.status().is_success(), "Источник записи не ответил");
        Ok(response)
    }
}

fn parse(bytes: &[u8]) -> Result<HashMap<u64, Url>> {
    let manifest: Manifest = serde_json::from_slice(bytes)?;
    ensure!(
        manifest.schema_version == 1 && manifest.count == manifest.tracks.len(),
        "Неизвестный формат каталога"
    );
    let mut entries = HashMap::new();
    for entry in manifest.tracks {
        let Some(id) = entry
            .id
            .as_u64()
            .or_else(|| entry.id.as_str()?.parse().ok())
            .filter(|id| *id != 0)
        else {
            continue;
        };
        let location = format!("{DATA}tracks/{id}");
        let provenance = entry.provenance;
        if entry.status == "verified"
            && matches!(
                provenance.basis.as_str(),
                "artist_permission"
                    | "rightsholder_permission"
                    | "permissive_license"
                    | "public_domain"
            )
            && Url::parse(&provenance.evidence_url)
                .is_ok_and(|url| url.scheme() == "https" && url.has_host())
            && !provenance.verified_at.trim().is_empty()
            && (entry.url == location || entry.url == format!("{location}.mp3"))
        {
            entries.insert(id, Url::parse(&entry.url)?);
        }
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn catalog_needs_evidence_and_exact_audio_id() {
        let entry = |id, file, status| {
            json!({
                "id": id, "status": status, "url": format!("{DATA}tracks/{file}.mp3"),
                "provenance": {"basis":"public_domain","evidenceUrl":"https://example.org/evidence","verifiedAt":"2026-01-01"}
            })
        };
        let manifest = json!({"schemaVersion":1,"count":3,"tracks":[entry(1,1,"verified"),entry(2,3,"verified"),entry(4,4,"pending")]});
        let entries = parse(&serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert_eq!(entries.keys().copied().collect::<Vec<_>>(), vec![1]);
        assert!(
            parse(br#"{"schemaVersion":1,"count":0,"tracks":[]}"#)
                .unwrap()
                .is_empty()
        );
    }
}
