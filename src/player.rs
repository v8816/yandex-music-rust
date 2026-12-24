use crate::api::{Api, Track};
use crate::equalizer::{self, Equalized};
use crate::preferences::WaveStation;
use crate::rpc::Client as DiscordIpcClient;
use crate::worker::{Loaded, Loader};
use anyhow::{Context, Result, bail, ensure};
use discord_rich_presence::DiscordIpc;
use rodio::{
    DeviceTrait, OutputStream, OutputStreamBuilder, Sink, Source, cpal::traits::HostTrait,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const READ_PATIENCE: Duration = Duration::from_secs(20);

pub type Reply = std::result::Result<Value, String>;

pub struct Job {
    pub name: String,
    pub args: Value,
    pub reply: mpsc::Sender<Reply>,
}

pub fn submit(tx: &SyncSender<Job>, name: &str, args: Value) -> Result<Receiver<Reply>> {
    let (reply, rx) = mpsc::channel();
    tx.try_send(Job {
        name: name.into(),
        args,
        reply,
    })
    .map_err(|_| anyhow::anyhow!("Плеер занят или закрыт"))?;
    Ok(rx)
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub track: Option<Track>,
    pub playing: bool,
    #[serde(default)]
    pub loading: bool,
    pub position: f64,
    pub duration: f64,
    pub volume: f32,
    pub codec: String,
    pub queue: Arc<Vec<Track>>,
    pub index: Option<usize>,
    pub repeat: String,
    pub shuffle: bool,
    pub wave: bool,
    #[serde(default)]
    pub wave_undo: bool,
    #[serde(default)]
    pub wave_station: Option<WaveStation>,
    #[serde(default)]
    pub wave_mood: Option<String>,
    pub equalizer: equalizer::Settings,
    pub logged_in: bool,
    #[serde(skip_serializing, default)]
    pub account_name: String,
    pub rpc: bool,
    #[serde(default)]
    pub rpc_status: String,
    #[serde(default)]
    pub liked: Arc<HashSet<u64>>,
    #[serde(default)]
    pub rpc_settings: crate::preferences::RpcSettings,
    pub lossless: bool,
    #[serde(skip, default)]
    pub(crate) uncensored: crate::uncensored::Settings,
    #[serde(skip, default)]
    pub(crate) uncensored_verified: Option<Result<usize, String>>,
    #[serde(skip, default)]
    pub(crate) uncensored_archive: Option<Result<usize, String>>,
    #[serde(skip, default)]
    pub(crate) audio_peak: f32,
    #[serde(skip, default)]
    pub(crate) playback_id: u64,
    #[cfg(target_os = "macos")]
    #[serde(skip)]
    pub(crate) has_audio: bool,
    pub error: String,
}

pub fn start(
    wake_ui: impl Fn() + Send + 'static,
    window: Option<isize>,
) -> (SyncSender<Job>, Arc<Mutex<Snapshot>>) {
    let (tx, rx) = mpsc::sync_channel::<Job>(12);
    let state = Arc::new(Mutex::new(Snapshot::default()));
    let published = state.clone();
    thread::spawn(move || {
        let mut player = match Player::new() {
            Ok(player) => player,
            Err(error) => {
                published.lock().unwrap().error = error.to_string();
                wake_ui();
                return;
            }
        };
        #[cfg(windows)]
        let ((media_tx, media_rx), mut media, mut media_window) =
            (mpsc::sync_channel::<Job>(8), None, window);
        #[cfg(not(windows))]
        let _ = window;
        #[cfg(windows)]
        let mut publish = |player: &mut Player| {
            let snapshot = player.snapshot();
            if snapshot.track.is_some()
                && let Some(hwnd) = media_window.take()
            {
                media = crate::media_session::Session::new(hwnd, media_tx.clone()).ok();
            }
            if let Some(media) = &mut media {
                media.update(&snapshot);
            }
            *published.lock().unwrap() = snapshot;
        };
        #[cfg(not(windows))]
        let publish = |player: &mut Player| {
            let snapshot = player.snapshot();
            let mut published = published.lock().unwrap();
            #[cfg(target_os = "macos")]
            crate::media::update(&snapshot);
            *published = snapshot;
        };
        publish(&mut player);
        wake_ui();
        loop {
            if player.poll_catalog() {
                publish(&mut player);
                wake_ui();
            }
            let wait = if player.state.loading {
                30
            } else if player.catalog_refresh.is_some() {
                100
            } else if player.state.playing {
                120
            } else {
                750
            };
            #[cfg(windows)]
            let job = media_rx
                .try_recv()
                .map_or_else(|_| rx.recv_timeout(Duration::from_millis(wait)), Ok);
            #[cfg(not(windows))]
            let job = rx.recv_timeout(Duration::from_millis(wait));
            match job {
                Ok(job) => {
                    if job.name == "uncensored_refresh" {
                        player.refresh_catalog(job);
                        continue;
                    }
                    if player.forward(&job) {
                        continue;
                    }
                    let result = player
                        .command(&job.name, &job.args)
                        .map_err(|e| e.to_string());
                    publish(&mut player);
                    let _ = job.reply.send(result);
                    wake_ui();
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let changed = player.tick();
                    if changed || player.state.playing || player.state.loading {
                        publish(&mut player);
                        wake_ui();
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        player.clear_rpc();
    });
    (tx, state)
}

struct Player {
    catalog_refresh: Option<(
        Receiver<Result<crate::uncensored::Catalog>>,
        mpsc::Sender<Reply>,
    )>,
    api: Api,
    state: Snapshot,
    stream: Option<OutputStream>,
    output_device: Option<String>,
    last_device_check: Option<Instant>,
    sink: Option<Sink>,
    discord: Option<DiscordIpcClient>,
    last_rpc_attempt: Option<Instant>,
    last_rpc_update: Option<Instant>,
    wave: Option<Wave>,
    wave_history: Option<WaveHistory>,
    resume_position: Option<f64>,
    seek_position: Option<(Duration, Duration)>,
    wave_pending: Option<(String, Receiver<Result<crate::api::WaveBatch>>)>,
    wave_retry: Option<Instant>,
    feedback: SyncSender<(Api, String, Value)>,
    eq_control: equalizer::Control,
    loader: Loader,
    reads: SyncSender<ReadTask>,
    generation: u64,
    autoplay: bool,
}

type ReadTask = (Api, String, Value, mpsc::Sender<Reply>);

#[derive(Clone)]
struct Wave {
    station: WaveStation,
    mood: Option<String>,
    session: String,
    batches: HashMap<u64, String>,
}

struct WaveHistory {
    wave: Wave,
    tracks: Arc<Vec<Track>>,
    index: usize,
    position: f64,
    autoplay: bool,
}

impl Player {
    fn new() -> Result<Self> {
        let mut api = Api::new()?;
        let uncensored = crate::uncensored::Settings::load();
        api.prefer_uncensored = uncensored.fallback;
        let (feedback, events) = mpsc::sync_channel::<(Api, String, Value)>(24);
        thread::spawn(move || {
            for (api, session, event) in events {
                api.wave_feedback(&session, &event);
            }
        });
        let (reads, tasks) = mpsc::sync_channel::<ReadTask>(16);
        thread::spawn(move || {
            for (api, name, args, reply) in tasks {
                let result = match name.as_str() {
                    "search" => api
                        .search(args["query"].as_str().unwrap_or_default())
                        .map(|tracks| json!(tracks)),
                    "library" => api.library().map(|tracks| json!(tracks)),
                    "recommendations" => api.recommendations().map(|tracks| json!(tracks)),
                    "playlists" => api.playlists().map(|playlists| json!(playlists)),
                    "playlist_create" => {
                        api.create_playlist(args["title"].as_str().unwrap_or_default())
                    }
                    "playlist_add" => api.add_to_playlist(
                        args["playlist_id"].as_str().unwrap_or_default(),
                        args["track_id"].as_u64().unwrap_or(0),
                    ),
                    "playlist_tracks" => api
                        .playlist_tracks(args["playlist_id"].as_str().unwrap_or_default())
                        .map(|tracks| json!(tracks)),
                    "artist" => api
                        .artist(args["artist_id"].as_u64().unwrap_or_default())
                        .map(|info| json!(info)),
                    _ => Err(anyhow::anyhow!("Неизвестный запрос: {name}")),
                }
                .map_err(|error| error.to_string());
                let _ = reply.send(result);
            }
        });
        Ok(Self {
            catalog_refresh: None,
            api,
            state: Snapshot {
                volume: 0.75,
                repeat: "off".into(),
                rpc: true,
                rpc_settings: crate::preferences::RpcSettings::load(),
                uncensored,
                ..Snapshot::default()
            },
            stream: None,
            output_device: None,
            last_device_check: None,
            sink: None,
            discord: None,
            last_rpc_attempt: None,
            last_rpc_update: None,
            wave: None,
            wave_history: None,
            resume_position: None,
            seek_position: None,
            wave_pending: None,
            wave_retry: None,
            feedback,
            eq_control: equalizer::Control::default(),
            loader: Loader::new(),
            reads,
            generation: 0,
            autoplay: true,
        })
    }

    fn snapshot(&mut self) -> Snapshot {
        let mut s = self.state.clone();
        s.playback_id = self.generation;
        s.wave_undo = self.wave_history.is_some();
        s.wave_station = self.wave.as_ref().map(|wave| wave.station.clone());
        s.wave_mood = self.wave.as_ref().and_then(|wave| wave.mood.clone());
        s.audio_peak = self.eq_control.peak();
        if let Some(sink) = &self.sink {
            let position = sink.get_pos();
            s.position = match self.seek_position {
                Some((stale, target)) if stale == position => target,
                _ => {
                    self.seek_position = None;
                    position
                }
            }
            .as_secs_f64();
            s.playing = !sink.is_paused() && !sink.empty();
            #[cfg(target_os = "macos")]
            {
                s.has_audio = !sink.empty();
            }
        }
        s
    }

    fn play_audio(&mut self, track: &Track, index: Option<usize>) -> u64 {
        self.generation = self.loader.play(&self.api, track, self.state.lossless);
        self.resume_position = None;
        self.seek_position = None;
        self.autoplay = true;
        self.sink = None;
        self.state.track = Some(track.clone());
        self.state.index = index;
        self.state.duration = track.duration_ms as f64 / 1000.0;
        self.state.position = 0.0;
        self.state.playing = false;
        self.state.loading = true;
        self.state.codec.clear();
        self.state.error.clear();
        self.update_rpc();
        self.generation
    }

    fn attach(&mut self, loaded: Loaded) {
        match loaded {
            Loaded::Stream { audio, .. } => {
                let buffer = audio.buffer.clone();
                let codec = audio.codec;
                let mut reader = audio.reader;
                match reader.clone().decoder() {
                    Ok(decoded) => {
                        buffer.set_patience(READ_PATIENCE);
                        self.start_source(decoded, codec);
                    }
                    Err(_) => {
                        buffer.wait_finished();
                        buffer.set_patience(READ_PATIENCE);
                        reader.rewind();
                        match reader.decoder() {
                            Ok(decoded) => self.start_source(decoded, codec),
                            Err(error) => {
                                self.fail(format!("Не удалось декодировать аудио: {error}"))
                            }
                        }
                    }
                }
            }
            Loaded::Failed { error, .. } => self.fail(error),
        }
    }

    fn start_source<S>(&mut self, audio: S, codec: String)
    where
        S: Source<Item = f32> + Send + 'static,
    {
        let device = rodio::cpal::default_host()
            .default_output_device()
            .map(|device| device.name().unwrap_or_default());
        if self.stream.is_none() || device != self.output_device {
            self.stream = None;
            match OutputStreamBuilder::open_default_stream() {
                Ok(stream) => {
                    self.stream = Some(stream);
                    self.output_device = device;
                }
                Err(error) => {
                    self.output_device = None;
                    return self.fail(format!("Устройство вывода недоступно: {error}"));
                }
            }
        }
        let sink = Sink::connect_new(self.stream.as_ref().unwrap().mixer());
        sink.pause();
        self.eq_control.set_volume(self.state.volume);
        self.eq_control
            .set_meter(self.state.uncensored.visual == crate::uncensored::Visual::Pulse);
        sink.append(Equalized::new(audio, self.eq_control.clone()));
        if let Some(position) = self.resume_position.take().filter(|seconds| *seconds > 0.0) {
            let target = Duration::from_secs_f64(position);
            match sink.try_seek(target) {
                Ok(()) => self.seek_position = Some((sink.get_pos(), target)),
                Err(error) => {
                    self.state.error = format!("Не удалось восстановить позицию трека: {error}");
                }
            }
        }
        if self.autoplay {
            sink.play();
        }
        self.sink = Some(sink);
        self.state.loading = false;
        self.state.playing = self.autoplay;
        self.state.codec = codec;
        if let Some(track) = self.state.track.as_ref().map(|track| track.id) {
            self.wave_event("trackStarted", track, None);
        }
        self.update_rpc();
        self.prefetch_next();
    }

    fn fail(&mut self, error: String) {
        self.state.loading = false;
        self.state.playing = false;
        self.state.error = error;
        self.update_rpc();
    }

    fn prefetch_next(&mut self) {
        let Some(index) = self.state.index else {
            return;
        };
        if let Some(next) = self.state.queue.get(index + 1).cloned() {
            self.loader.prefetch(&self.api, &next, self.state.lossless);
        }
    }

    fn active_sink(&self) -> Result<&Sink> {
        ensure!(!self.state.loading, "Трек ещё загружается");
        self.sink.as_ref().context("Сначала выберите трек")
    }

    fn current_has_replacement(&self) -> bool {
        self.state
            .track
            .as_ref()
            .is_some_and(|track| self.api.replacement(track.id).is_some())
    }

    fn reload_changed_recording(&mut self, preferred_before: bool) {
        if preferred_before == self.current_has_replacement() {
            return;
        }
        let Some(track) = self.state.track.clone() else {
            return;
        };
        let position = if self.sink.as_ref().is_some_and(|sink| !sink.empty()) {
            self.snapshot().position
        } else if self.state.loading {
            self.resume_position.unwrap_or(0.0)
        } else {
            return;
        };
        let autoplay = self.autoplay;
        self.play_audio(&track, self.state.index);
        self.state.position = position.min(self.state.duration);
        self.resume_position = Some(self.state.position);
        self.autoplay = autoplay;
    }

    fn forward(&self, job: &Job) -> bool {
        let (read, args) = match job.name.as_str() {
            "search" => match job.args["query"].as_str().map(str::trim) {
                Some(query) if !query.is_empty() && query.len() <= 500 => {
                    ("search", json!({ "query": query }))
                }
                _ => {
                    let _ = job.reply.send(Err("Введите запрос до 500 байт".into()));
                    return true;
                }
            },
            "library" => ("library", json!({})),
            "recommendations" => ("recommendations", json!({})),
            "playlists" => ("playlists", json!({})),
            "playlist_add" => ("playlist_add", job.args.clone()),
            "playlist_create" => ("playlist_create", job.args.clone()),
            "playlist_tracks" | "play_playlist" => match job.args["playlist_id"].as_str() {
                Some(id) if !id.is_empty() => ("playlist_tracks", json!({ "playlist_id": id })),
                _ => {
                    let _ = job.reply.send(Err("Укажите playlist_id".into()));
                    return true;
                }
            },
            "artist" => match job.args["artist_id"].as_u64() {
                Some(id) if id > 0 => ("artist", json!({ "artist_id": id })),
                _ => {
                    let _ = job.reply.send(Err("Укажите artist_id".into()));
                    return true;
                }
            },
            _ => return false,
        };
        let task = (self.api.clone(), read.to_owned(), args, job.reply.clone());
        if self.reads.try_send(task).is_err() {
            let _ = job.reply.send(Err("Плеер занят, повторите запрос".into()));
        }
        true
    }

    fn select(&mut self, index: usize) -> Result<()> {
        self.select_after(index, "skip")
    }

    fn select_after(&mut self, index: usize, event: &str) -> Result<()> {
        let track = self
            .state
            .queue
            .get(index)
            .context("Нет трека на этой позиции")?
            .clone();
        let old = self.wave_position();
        self.play_audio(&track, Some(index));
        if let Some((id, seconds)) = old {
            self.wave_event(event, id, Some(seconds));
        }
        Ok(())
    }

    fn replace_queue(&mut self, tracks: impl Into<Arc<Vec<Track>>>, index: usize) -> Result<()> {
        let tracks = tracks.into();
        let track = tracks.get(index).context("Трек не найден")?.clone();
        let old = self.wave_position();
        self.state.queue = tracks;
        self.state.index = Some(index);
        self.play_audio(&track, Some(index));
        if let Some((id, seconds)) = old {
            self.wave_event("skip", id, Some(seconds));
        }
        self.wave = None;
        self.wave_history = None;
        self.wave_pending = None;
        self.wave_retry = None;
        self.state.wave = false;
        Ok(())
    }

    fn wave_position(&self) -> Option<(u64, f64)> {
        self.wave.as_ref()?;
        let track = self.state.track.as_ref()?;
        let seconds = self.sink.as_ref()?.get_pos().as_secs_f64();
        Some((track.id, seconds.min(self.state.duration)))
    }

    fn wave_event(&self, kind: &str, track_id: u64, seconds: Option<f64>) {
        let Some(wave) = &self.wave else { return };
        let Some(batch_id) = wave.batches.get(&track_id) else {
            return;
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let mut event = json!({"type":kind,"timestamp":now});
        if kind != "radioStarted" {
            event["trackId"] = json!(track_id.to_string());
        }
        if let Some(seconds) = seconds {
            event["totalPlayedSeconds"] = json!(seconds);
        }
        let _ = self.feedback.try_send((
            self.api.clone(),
            wave.session.clone(),
            json!({
                "event":event,"batchId":batch_id,"from":"desktop"
            }),
        ));
    }

    fn start_wave(
        &mut self,
        station: WaveStation,
        mood: Option<String>,
        exclude: Vec<String>,
    ) -> Result<()> {
        ensure!(
            self.state.logged_in,
            "Войдите в Яндекс ID, чтобы запустить Мою волну"
        );
        let response = self
            .api
            .wave_start(station.seed_track, mood.as_deref(), exclude)?;
        let session = response
            .radio_session_id
            .clone()
            .context("Моя волна не выдала номер сессии")?;
        let batch_id = response.batch_id.clone();
        let mut unique = HashSet::new();
        let tracks = response
            .tracks()
            .into_iter()
            .filter(|track| unique.insert(track.id))
            .collect::<Vec<_>>();
        let first = tracks.first().context("Моя волна пока не нашла треки")?.id;
        let batches = tracks
            .iter()
            .map(|track| (track.id, batch_id.clone()))
            .collect();
        self.replace_queue(tracks, 0)?;
        self.wave_pending = None;
        self.wave_retry = None;
        self.wave = Some(Wave {
            station,
            mood,
            session,
            batches,
        });
        self.state.wave = true;
        self.wave_event("radioStarted", first, None);
        Ok(())
    }

    fn request_wave(&mut self) {
        if self.wave_pending.is_some()
            || self
                .wave_retry
                .is_some_and(|t| t.elapsed() < Duration::from_secs(15))
        {
            return;
        }
        let Some(wave) = &self.wave else {
            return;
        };
        let session = wave.session.clone();
        let seed_track = wave.station.seed_track;
        let mood = wave.mood.clone();
        let queue = self
            .state
            .queue
            .iter()
            .rev()
            .take(60)
            .map(|t| t.id.to_string())
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let api = self.api.clone();
        let (tx, rx) = mpsc::channel();
        let key = session.clone();
        thread::spawn(move || {
            let _ = tx.send(api.wave_more(&key, queue, seed_track, mood.as_deref()));
        });
        self.wave_pending = Some((session, rx));
        self.wave_retry = Some(Instant::now());
    }

    fn poll_wave(&mut self) {
        let Some((session, rx)) = &self.wave_pending else {
            return;
        };
        let Ok(result) = rx.try_recv() else {
            return;
        };
        let valid = self.wave.as_ref().is_some_and(|w| w.session == *session);
        self.wave_pending = None;
        if valid {
            match result.and_then(|batch| self.append_wave(batch)) {
                Ok(()) => self.prefetch_next(),
                Err(error) => self.state.error = format!("Не удалось обновить волну: {error}"),
            }
        }
    }

    fn extend_wave(&mut self) -> Result<()> {
        let wave = self.wave.as_mut().context("Моя волна выключена")?;
        let queue = self
            .state
            .queue
            .iter()
            .rev()
            .take(60)
            .map(|track| track.id.to_string())
            .collect::<Vec<_>>();
        let batch = self.api.wave_more(
            &wave.session,
            queue.into_iter().rev().collect(),
            wave.station.seed_track,
            wave.mood.as_deref(),
        )?;
        self.append_wave(batch)
    }

    fn append_wave(&mut self, batch: crate::api::WaveBatch) -> Result<()> {
        let wave = self.wave.as_mut().context("Моя волна выключена")?;
        let batch_id = batch.batch_id.clone();
        let replacement_session = batch
            .radio_session_id
            .clone()
            .filter(|id| id != &wave.session);
        let mut known = self
            .state
            .queue
            .iter()
            .map(|track| track.id)
            .collect::<HashSet<_>>();
        let tracks = batch
            .tracks()
            .into_iter()
            .filter(|track| known.insert(track.id))
            .collect::<Vec<_>>();
        ensure!(!tracks.is_empty(), "Моя волна пока не выдала новых треков");
        let first = tracks[0].id;
        let restarted = replacement_session.is_some();
        if let Some(session) = replacement_session {
            wave.session = session;
            wave.batches.clear();
        }
        for track in &tracks {
            wave.batches.insert(track.id, batch_id.clone());
        }
        let queue = Arc::make_mut(&mut self.state.queue);
        queue.extend(tracks);
        if let Some(index) = self.state.index.as_mut() {
            let excess = index.saturating_sub(120);
            for track in queue.drain(..excess) {
                wave.batches.remove(&track.id);
            }
            *index -= excess;
        }
        if restarted {
            self.wave_event("radioStarted", first, None);
        }
        Ok(())
    }

    fn advance(&mut self, previous: bool, automatic: bool) -> Result<()> {
        let index = self.state.index.context("Очередь пуста")?;
        let len = self.state.queue.len();
        let event = if automatic { "trackFinished" } else { "skip" };
        if self.wave.is_some() && !previous && !(automatic && self.state.repeat == "track") {
            if index + 1 >= len {
                self.extend_wave()?;
            }
            return self.select_after(self.state.index.unwrap_or(index) + 1, event);
        }
        let next = if automatic && self.state.repeat == "track" {
            index
        } else if previous {
            if index == 0 && self.state.repeat == "queue" {
                len - 1
            } else {
                index.saturating_sub(1)
            }
        } else if self.state.shuffle && len > 1 {
            let mut random = [0u8; 8];
            getrandom::fill(&mut random)
                .map_err(|_| anyhow::anyhow!("Не удалось перемешать очередь"))?;
            (index + 1 + (u64::from_ne_bytes(random) % (len - 1) as u64) as usize) % len
        } else if index + 1 < len {
            index + 1
        } else if self.state.repeat == "queue" {
            0
        } else {
            bail!("Достигнут конец очереди");
        };
        self.select_after(next, event)
    }

    fn tick(&mut self) -> bool {
        self.poll_wave();
        if self.wave.is_some()
            && self
                .state
                .index
                .is_some_and(|i| self.state.queue.len().saturating_sub(i + 1) <= 3)
        {
            self.request_wave();
        }
        let mut changed = false;
        if self.stream.is_some()
            && self.sink.is_some()
            && self
                .last_device_check
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(700))
        {
            self.last_device_check = Some(Instant::now());
            let device = rodio::cpal::default_host()
                .default_output_device()
                .map(|device| device.name().unwrap_or_default());
            if device != self.output_device {
                let position = self
                    .sink
                    .as_ref()
                    .map(|sink| sink.get_pos().as_secs_f64())
                    .unwrap_or(0.0);
                let track = self.state.track.clone();
                let index = self.state.index;
                let autoplay = self.state.playing;
                self.sink = None;
                self.stream = None;
                self.output_device = None;
                if let Some(track) = track {
                    self.play_audio(&track, index);
                    self.resume_position = Some(position);
                    self.autoplay = autoplay;
                    changed = true;
                }
            }
        }
        for loaded in self.loader.poll() {
            if loaded.generation() != self.generation {
                continue;
            }
            self.attach(loaded);
            changed = true;
        }
        if self.state.playing && self.sink.as_ref().is_some_and(Sink::empty) {
            self.state.playing = false;
            if let Err(error) = self.advance(false, true) {
                self.state.error = error.to_string();
                self.update_rpc();
            }
            changed = true;
        }
        if self.state.rpc
            && self.sink.as_ref().is_some_and(|sink| !sink.empty())
            && (self.discord.is_none()
                || self
                    .last_rpc_update
                    .is_none_or(|sent| sent.elapsed() >= Duration::from_secs(30)))
        {
            let previous_status = self.state.rpc_status.clone();
            self.update_rpc();
            changed |= previous_status != self.state.rpc_status;
        }
        changed
    }

    fn clear_rpc(&mut self) {
        self.state.rpc_status.clear();
        if let Some(mut rpc) = self.discord.take() {
            let _ = rpc.clear_activity();
            let _ = rpc.close();
        }
    }

    fn update_rpc(&mut self) {
        let state = self.snapshot();
        if !state.rpc {
            self.clear_rpc();
            return;
        }
        if state.loading {
            return;
        }
        self.last_rpc_update = Some(Instant::now());
        let Some(track) = state
            .track
            .filter(|_| self.sink.as_ref().is_some_and(|sink| !sink.empty()))
        else {
            self.clear_rpc();
            self.last_rpc_attempt = None;
            return;
        };
        let application_id = crate::rpc::application_id(&state.rpc_settings.language);
        if self
            .discord
            .as_ref()
            .is_some_and(|client| client.get_client_id() != application_id)
        {
            self.clear_rpc();
            self.last_rpc_attempt = None;
        }
        if self.discord.is_none() {
            if self
                .last_rpc_attempt
                .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
            {
                return;
            }
            self.last_rpc_attempt = Some(Instant::now());
            let result = DiscordIpcClient::new(application_id).and_then(|mut rpc| {
                rpc.connect()?;
                Ok(rpc)
            });
            match result {
                Ok(rpc) => self.discord = Some(rpc),
                Err(error) => {
                    self.state.rpc_status = format!("Discord недоступен: {error}");
                    return;
                }
            }
        }
        if let Some(rpc) = &mut self.discord {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64;
            let nonce = format!("{}-{now}-{}", track.id, state.position);
            let payload = crate::rpc::music_activity(
                &track,
                &state.rpc_settings,
                state.playing,
                state.position,
                state.duration,
                now,
            );
            match crate::rpc::publish(rpc, payload, &nonce) {
                Ok(()) => {
                    self.state.rpc_status = "Локальный клиент Discord принял активность".into()
                }
                Err(error) => {
                    self.state.rpc_status = format!("Ошибка Discord RPC: {error}");
                    self.discord = None;
                }
            }
        }
    }

    fn refresh_catalog(&mut self, job: Job) {
        if self.catalog_refresh.is_some() {
            let _ = job.reply.send(Err("Проверка уже запущена".into()));
            return;
        }
        let (tx, rx) = mpsc::channel();
        let archive = self.state.uncensored.archive;
        thread::spawn(move || {
            let _ = tx.send(crate::uncensored::Catalog::fetch(archive));
        });
        self.catalog_refresh = Some((rx, job.reply));
    }

    fn poll_catalog(&mut self) -> bool {
        let Some((rx, _)) = &self.catalog_refresh else {
            return false;
        };
        let response = match rx.try_recv() {
            Ok(response) => response.map_err(|error| error.to_string()),
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => Err("Проверка прервалась".into()),
        };
        let (_, reply) = self.catalog_refresh.take().unwrap();
        let result = response.map(|catalog| {
            let archive_status = catalog.archive_status();
            if archive_status.is_some() != self.state.uncensored.archive {
                return json!({"ok": true});
            }
            self.state.uncensored_verified = Some(catalog.verified_status());
            self.state.uncensored_archive = archive_status;
            let preferred_before = self.current_has_replacement();
            self.api.uncensored = Some(Arc::new(catalog));
            self.reload_changed_recording(preferred_before);
            json!({"ok": true})
        });
        let _ = reply.send(result);
        true
    }

    fn command(&mut self, name: &str, a: &Value) -> Result<Value> {
        let track_id = || {
            a["track_id"]
                .as_u64()
                .filter(|&id| id > 0)
                .context("Укажите track_id")
        };
        let number = |key: &str| {
            a[key]
                .as_f64()
                .filter(|n| n.is_finite())
                .context("Укажите число")
        };
        let boolean = || a["enabled"].as_bool().context("Укажите enabled");
        let query = || {
            a["query"]
                .as_str()
                .map(str::trim)
                .filter(|q| !q.is_empty() && q.len() <= 500)
                .context("Введите запрос до 500 байт")
        };
        match name {
            "state" => return Ok(serde_json::to_value(self.snapshot())?),
            "login" => {
                let token = a["token"]
                    .as_str()
                    .map(str::trim)
                    .filter(|t| !t.is_empty() && t.len() <= 8192)
                    .context("Введите OAuth-токен")?;
                self.state.account_name = self.api.login(token.to_owned())?;
                self.state.logged_in = true;
                self.state.liked = Arc::new(self.api.liked_ids().unwrap_or_default());
                let stored = if a["remember"].as_bool() == Some(true) {
                    crate::auth::save(token)
                } else if a["remember"].as_bool() == Some(false) {
                    crate::auth::clear()
                } else {
                    Ok(())
                };
                return Ok(json!({"storage_warning":stored.err().map(|e| e.to_string())}));
            }
            "logout" => {
                let storage_error = crate::auth::clear().err();
                self.generation = self.loader.cancel();
                self.autoplay = false;
                self.sink = None;
                self.stream = None;
                self.output_device = None;
                self.state.track = None;
                self.state.queue = Arc::default();
                self.state.index = None;
                self.state.playing = false;
                self.state.loading = false;
                self.wave = None;
                self.wave_history = None;
                self.wave_pending = None;
                self.wave_retry = None;
                self.resume_position = None;
                self.state.wave = false;
                self.state.position = 0.0;
                self.state.duration = 0.0;
                self.state.codec.clear();
                self.state.error.clear();
                self.api.logout();
                self.state.logged_in = false;
                self.state.account_name.clear();
                self.state.liked = Arc::default();
                self.update_rpc();
                if let Some(error) = storage_error {
                    self.state.error =
                        format!("Вы вышли. Не удалось удалить сохранённый токен: {error}");
                }
            }
            "play_query" => {
                let tracks = self.api.search(query()?)?;
                self.replace_queue(tracks, 0)?;
            }
            "wave_start" => self.start_wave(WaveStation::default(), None, Vec::new())?,
            "wave_mood" => {
                let mood = a["mood"].as_str().context("Укажите настрой волны")?;
                ensure!(
                    crate::preferences::WAVE_MOOD_IDS.contains(&mood),
                    "Неизвестный настрой волны"
                );
                self.start_wave(WaveStation::default(), Some(mood.to_owned()), Vec::new())?;
            }
            "wave_track" => {
                let title = a["title"]
                    .as_str()
                    .unwrap_or("По треку")
                    .chars()
                    .take(120)
                    .collect();
                self.start_wave(
                    WaveStation {
                        seed_track: Some(track_id()?),
                        title,
                    },
                    None,
                    Vec::new(),
                )?;
            }
            "wave_undo" => {
                let history = self.wave_history.take().context("Нет прежней волны")?;
                self.replace_queue(history.tracks, history.index)?;
                self.wave = Some(history.wave);
                self.state.wave = true;
                self.autoplay = history.autoplay;
                self.resume_position = Some(history.position);
            }
            "wave_shake" => {
                let wave = self
                    .wave
                    .as_ref()
                    .context("Сначала запустите Мою волну")?
                    .clone();
                let index = self
                    .state
                    .index
                    .filter(|&index| index < self.state.queue.len())
                    .context("Очередь волны пуста")?;
                let station = wave.station.clone();
                let mood = wave.mood.clone();
                let history = WaveHistory {
                    wave,
                    tracks: self.state.queue.clone(),
                    index,
                    position: self.wave_position().map_or(0.0, |(_, position)| position),
                    autoplay: self
                        .sink
                        .as_ref()
                        .map_or(self.autoplay, |sink| !sink.is_paused()),
                };
                let exclude = self
                    .state
                    .queue
                    .iter()
                    .rev()
                    .take(60)
                    .map(|track| track.id.to_string())
                    .collect();
                self.start_wave(station, mood, exclude)?;
                self.wave_history = Some(history);
            }
            "play_track" => {
                let track = self.api.track(track_id()?)?;
                self.replace_queue(vec![track], 0)?;
            }
            "play_results" => {
                let tracks: Vec<Track> = serde_json::from_value(a["tracks"].clone())?;
                let index = a["index"].as_u64().context("Укажите позицию")? as usize;
                self.replace_queue(tracks, index)?;
            }
            "queue_add" => {
                let track = self.api.track(track_id()?)?;
                Arc::make_mut(&mut self.state.queue).push(track);
            }
            "queue_play" => self.select(a["index"].as_u64().context("Укажите позицию")? as usize)?,
            "queue_remove" => {
                let index = a["index"].as_u64().context("Укажите позицию")? as usize;
                ensure!(index < self.state.queue.len(), "Нет трека на этой позиции");
                ensure!(
                    Some(index) != self.state.index,
                    "Сначала переключите текущий трек"
                );
                Arc::make_mut(&mut self.state.queue).remove(index);
                if let Some(current) = self
                    .state
                    .index
                    .as_mut()
                    .filter(|current| index < **current)
                {
                    *current -= 1;
                }
            }
            "play" | "pause" => {
                let play = name == "play";
                if self.state.loading {
                    self.autoplay = play;
                } else if play {
                    self.autoplay = true;
                    if self.sink.is_none() {
                        if self.state.queue.is_empty() {
                            bail!("Очередь пуста");
                        }
                        self.select(
                            self.state
                                .index
                                .unwrap_or(0)
                                .min(self.state.queue.len() - 1),
                        )?;
                    } else if self.sink.as_ref().is_some_and(Sink::empty) {
                        self.select(self.state.index.context("Очередь пуста")?)?;
                    } else {
                        self.sink.as_ref().unwrap().play();
                        self.state.playing = true;
                        self.update_rpc();
                    }
                } else {
                    self.autoplay = false;
                    self.active_sink()?.pause();
                    self.state.playing = false;
                    self.update_rpc();
                }
            }
            "next" => self.advance(false, false)?,
            "previous" => self.advance(true, false)?,
            "seek" => {
                if a["playback_id"]
                    .as_u64()
                    .is_some_and(|id| id != self.generation)
                {
                    return Ok(json!({"ok": true}));
                }
                let seconds = number("seconds")?;
                ensure!(
                    seconds >= 0.0 && seconds <= self.state.duration,
                    "Позиция за пределами трека"
                );
                let target = Duration::from_secs_f64(seconds);
                let sink = self.active_sink()?;
                sink.try_seek(target)
                    .map_err(|error| anyhow::anyhow!("Не удалось перемотать: {error}"))?;
                // Rodio publishes its position just before applying the seek.
                self.seek_position = Some((sink.get_pos(), target));
                self.update_rpc();
            }
            "volume" => {
                let volume = number("value")?;
                ensure!(
                    (0.0..=1.0).contains(&volume),
                    "Громкость должна быть от 0 до 1"
                );
                self.state.volume = volume as f32;
                self.eq_control.set_volume(self.state.volume);
            }
            "like" | "unlike" => {
                let id = if a.get("track_id").is_some() {
                    track_id()?
                } else {
                    self.state
                        .track
                        .as_ref()
                        .context("Сначала выберите трек")?
                        .id
                };
                self.api.like(id, name == "like")?;
                if name == "like" {
                    Arc::make_mut(&mut self.state.liked).insert(id);
                } else {
                    Arc::make_mut(&mut self.state.liked).remove(&id);
                }
            }
            "repeat" => {
                let mode = a["mode"].as_str().context("Укажите режим повтора")?;
                ensure!(
                    matches!(mode, "off" | "track" | "queue"),
                    "Неизвестный режим повтора"
                );
                self.state.repeat = mode.to_owned();
            }
            "shuffle" => {
                ensure!(!self.state.wave, "Порядок треков задаёт Моя волна");
                self.state.shuffle = boolean()?;
            }
            "equalizer" => {
                ensure!(
                    a.get("enabled").is_some() || a.get("gains").is_some(),
                    "Укажите enabled или gains"
                );
                let mut settings = self.state.equalizer;
                if a.get("enabled").is_some() {
                    settings.enabled = boolean()?;
                }
                if let Some(gains) = a.get("gains") {
                    settings.gains = serde_json::from_value(gains.clone())
                        .context("Нужны пять целых значений в дБ")?;
                    ensure!(
                        settings.gains.iter().all(|gain| (-12..=12).contains(gain)),
                        "Диапазон эквалайзера от −12 до +12 дБ"
                    );
                }
                self.eq_control.set(settings);
                self.state.equalizer = settings;
            }
            "lossless" => self.state.lossless = boolean()?,
            "uncensored_settings" => {
                let settings: crate::uncensored::Settings = serde_json::from_value(a.clone())?;
                settings.save()?;
                let preferred_before = self.current_has_replacement();
                if settings.archive != self.state.uncensored.archive {
                    self.state.uncensored_archive = None;
                    self.api.uncensored = None;
                }
                self.state.uncensored = settings;
                self.api.prefer_uncensored = settings.fallback;
                self.reload_changed_recording(preferred_before);
                self.eq_control
                    .set_meter(settings.visual == crate::uncensored::Visual::Pulse);
            }
            "stop" => {
                self.loader.cancel();
                self.sink = None;
                self.stream = None;
                self.output_device = None;
                self.state.playing = false;
                self.state.loading = false;
                self.clear_rpc();
            }
            "rpc_settings" => {
                let settings: crate::preferences::RpcSettings = serde_json::from_value(a.clone())?;
                settings.validate()?;
                settings.save()?;
                self.state.rpc_settings = settings;
                self.update_rpc();
            }
            "discord_rpc" => {
                self.state.rpc = boolean()?;
                self.update_rpc();
            }
            _ => bail!("Неизвестная команда"),
        }
        Ok(json!({"ok": true}))
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;

    #[test]
    fn late_seek_from_previous_playback_is_ignored() {
        let mut player = Player::new().unwrap();
        player.generation = 2;
        player.state.loading = true;
        player.state.duration = 20.0;

        assert_eq!(player.snapshot().playback_id, 2);
        assert!(
            player
                .command("seek", &json!({"seconds":60.0,"playback_id":1}))
                .is_ok()
        );
        assert_eq!(player.snapshot().position, 0.0);
        assert!(
            player
                .command("seek", &json!({"seconds":10.0,"playback_id":2}))
                .is_err()
        );
    }

    #[test]
    fn public_snapshot_round_trip_does_not_expose_account() {
        let state = super::Snapshot {
            account_name: "private account".into(),
            ..Default::default()
        };
        let json = serde_json::to_value(&state).unwrap();
        assert!(json.get("account_name").is_none());
        let restored: super::Snapshot = serde_json::from_value(json).unwrap();
        assert!(restored.account_name.is_empty());
    }
}

#[cfg(test)]
mod like_state_tests {
    #[test]
    fn snapshot_contains_all_liked_tracks_not_only_the_current_one() {
        let mut snapshot = super::Snapshot::default();
        std::sync::Arc::make_mut(&mut snapshot.liked).extend([123, 456]);
        let decoded: super::Snapshot =
            serde_json::from_value(serde_json::to_value(snapshot).unwrap()).unwrap();
        assert!(decoded.liked.contains(&123));
        assert!(decoded.liked.contains(&456));
        assert!(!decoded.liked.contains(&789));
    }
}

#[cfg(test)]
mod wave_history_tests {
    use super::*;

    #[test]
    fn undo_restores_the_previous_session_queue_and_paused_position() {
        let mut player = Player::new().unwrap();
        let tracks: Vec<Track> = serde_json::from_value(json!([
            {"id": 12, "title": "First"},
            {"id": 34, "title": "Second", "durationMs": 60000}
        ]))
        .unwrap();
        player.wave_history = Some(WaveHistory {
            wave: Wave {
                mood: None,
                station: WaveStation {
                    seed_track: Some(12),
                    title: "First".into(),
                },
                session: "previous-session".into(),
                batches: HashMap::from([(34, "previous-batch".into())]),
            },
            tracks: Arc::new(tracks),
            index: 1,
            position: 17.0,
            autoplay: false,
        });

        player.command("wave_undo", &json!({})).unwrap();

        let state = player.snapshot();
        assert!(state.wave);
        assert!(!state.wave_undo);
        assert_eq!(state.wave_station.unwrap().seed_track, Some(12));
        assert_eq!(player.wave.as_ref().unwrap().session, "previous-session");
        assert_eq!(
            state.queue.iter().map(|track| track.id).collect::<Vec<_>>(),
            [12, 34]
        );
        assert_eq!(state.index, Some(1));
        assert_eq!(player.resume_position, Some(17.0));
        assert!(!player.autoplay);
    }
}
