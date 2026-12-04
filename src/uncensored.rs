use anyhow::{Result, ensure};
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
const ARCHIVE: &str = "https://raw.githubusercontent.com/Hazzz895/FckCensorData/refs/heads/main/";
const ARCHIVE_TEMPLATE: &str =
    "raw.githubusercontent.com/Hazzz895/FckCensorData/refs/heads/main/tracks/%%";
const MAX_CATALOG: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Visual {
    #[default]
    Cover,
    Pulse,
    Orbit,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub visual: Visual,
    pub fallback: bool,
    pub archive: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            visual: Visual::Cover,
            fallback: false,
            archive: true,
        }
    }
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
    verified: Result<HashMap<u64, Url>, String>,
    archive: Option<Result<HashMap<u64, u64>, String>>,
}

impl Catalog {
    pub fn fetch(use_archive: bool) -> Result<Self> {
        let http = Client::builder()
            .user_agent(concat!("YandexMusicRust/", env!("APP_VERSION")))
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(20))
            .build()?;
        Ok(Self::fetch_indexes(
            http,
            &format!("{DATA}catalog.json"),
            use_archive
                .then(|| format!("{ARCHIVE}list_v2.json"))
                .as_deref(),
        ))
    }

    fn fetch_indexes(http: Client, verified_url: &str, archive_url: Option<&str>) -> Self {
        let verified = fetch_index(&http, verified_url)
            .and_then(|bytes| parse(&bytes))
            .map_err(|error| error.to_string());
        let archive = archive_url.map(|url| {
            fetch_index(&http, url)
                .and_then(|bytes| parse_archive(&bytes))
                .map_err(|error| error.to_string())
        });
        Self {
            http,
            verified,
            archive,
        }
    }

    pub fn verified_status(&self) -> Result<usize, String> {
        self.verified
            .as_ref()
            .map(HashMap::len)
            .map_err(Clone::clone)
    }

    pub fn archive_status(&self) -> Option<Result<usize, String>> {
        self.archive
            .as_ref()
            .map(|index| index.as_ref().map(HashMap::len).map_err(Clone::clone))
    }

    fn verified_audio(&self, id: u64) -> Option<&Url> {
        self.verified.as_ref().ok()?.get(&id)
    }

    pub fn contains(&self, id: u64) -> bool {
        self.verified_audio(id).is_some() || self.archive_file(id).is_some()
    }

    fn archive_file(&self, id: u64) -> Option<u64> {
        self.archive.as_ref()?.as_ref().ok()?.get(&id).copied()
    }

    pub fn audio(&self, id: u64) -> Result<Response> {
        if let Some(url) = self.verified_audio(id) {
            let verified = self.get_audio(url.clone());
            if verified.is_ok() || self.archive_file(id).is_none() {
                return verified;
            }
        }
        let file = self
            .archive_file(id)
            .ok_or_else(|| anyhow::anyhow!("В каталоге нет записи этого трека"))?;
        self.get_audio(Url::parse(&format!("{ARCHIVE}tracks/{file}"))?)
    }

    fn get_audio(&self, url: Url) -> Result<Response> {
        let response = self.http.get(url).send()?.error_for_status()?;
        ensure!(response.status().is_success(), "Источник записи не ответил");
        Ok(response)
    }
}

fn fetch_index(http: &Client, url: &str) -> Result<Vec<u8>> {
    let response = http.get(url).send()?.error_for_status()?;
    ensure!(response.status().is_success(), "Каталог не ответил");
    let mut bytes = Vec::new();
    response.take(MAX_CATALOG + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_CATALOG, "Каталог слишком большой");
    Ok(bytes)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveStorage {
    #[serde(default)]
    url_template: String,
    #[serde(default)]
    track_ids: Vec<ArchiveTrack>,
    #[serde(default)]
    tracks: HashMap<u64, serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ArchiveTrack {
    Id(u64),
    Entry { id: u64 },
}

fn parse_archive(bytes: &[u8]) -> Result<HashMap<u64, u64>> {
    #[derive(Deserialize)]
    struct Index {
        sources: Vec<Source>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Source {
        #[serde(default)]
        tracks_storages: Vec<ArchiveStorage>,
    }
    let index: Index = serde_json::from_slice(bytes)?;
    let storages = index
        .sources
        .into_iter()
        .flat_map(|source| source.tracks_storages)
        .filter(|storage| storage.url_template == ARCHIVE_TEMPLATE)
        .collect::<Vec<_>>();
    let mut files = storages
        .iter()
        .flat_map(|storage| &storage.track_ids)
        .map(|track| match track {
            ArchiveTrack::Id(id) | ArchiveTrack::Entry { id } => *id,
        })
        .filter(|id| *id != 0)
        .map(|id| (id, id))
        .collect::<HashMap<_, _>>();
    for (track, alias) in storages.into_iter().flat_map(|storage| storage.tracks) {
        let alias = alias.get("url").unwrap_or(&alias);
        let file = alias.as_u64().or_else(|| alias.as_str()?.parse().ok());
        if track != 0
            && let Some(file) = file.filter(|id| files.get(id) == Some(id))
        {
            files.entry(track).or_insert(file);
        }
    }
    Ok(files)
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
    fn archive_loads_when_verified_catalog_returns_404() {
        use std::{
            io::{BufRead, BufReader},
            net::TcpListener,
        };

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let archive = json!({"sources":[{"tracksStorages":[
                {"urlTemplate": ARCHIVE_TEMPLATE, "trackIds": [42]}
            ]}]});
            let archive_body = archive.to_string();
            for (path, status, body) in [
                ("/verified", "404 Not Found", ""),
                ("/archive", "200 OK", archive_body.as_str()),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with(&format!("GET {path} ")));
                while !line.is_empty() && line != "\r\n" {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                }
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let http = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let catalog = Catalog::fetch_indexes(
            http,
            &format!("{root}/verified"),
            Some(&format!("{root}/archive")),
        );
        assert!(catalog.verified_status().unwrap_err().contains("404"));
        assert_eq!(catalog.archive_status().unwrap().unwrap(), 1);
        assert!(catalog.contains(42));
        server.join().unwrap();
    }

    #[test]
    fn archive_resolves_audio_ids_and_numeric_aliases() {
        let index = json!({"sources":[{
            "tracks": {"50": {"title": "Metadata only"}},
            "tracksStorages": [
                {"urlTemplate": ARCHIVE_TEMPLATE, "trackIds": [1, {"id": 2, "durationMs": 8000}, 1, 0],
                 "tracks": {"3": 2, "5": {"url": "2"}, "6": "https://example.org/2", "7": 99}},
                {"urlTemplate": "example.org/audio/%%", "trackIds": [4]}
            ]
        }]});
        assert_eq!(
            parse_archive(&serde_json::to_vec(&index).unwrap()).unwrap(),
            HashMap::from([(1, 1), (2, 2), (3, 2), (5, 2)])
        );
        let previous_settings: Settings = serde_json::from_str(r#"{"fallback":true}"#).unwrap();
        assert!(previous_settings.fallback);
        assert!(previous_settings.archive);
    }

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
