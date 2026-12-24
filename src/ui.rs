use crate::{
    api::{ArtistInfo, Playlist, Track},
    auth::{self, BrowserLogin},
    covers::Covers,
    equalizer::{FREQUENCIES, PRESETS, Settings as EqualizerSettings},
    mcp::Bridge,
    media::{self, MediaKeys},
    player::{self, Job, Reply, Snapshot},
};
use eframe::egui::{
    self, Align, Color32, Context, FontData, FontDefinitions, FontFamily, Frame, Key, Layout,
    Margin, RichText, ScrollArea, Slider, TextEdit, ViewportBuilder, ViewportCommand,
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, SyncSender},
    },
    time::{Duration, Instant},
};

const YELLOW: Color32 = Color32::from_rgb(255, 220, 60);
const MIN_VOLUME_DB: f32 = -60.0;
const SURFACE: Color32 = Color32::from_rgb(27, 27, 30);
const MUTED: Color32 = Color32::from_gray(167);
const SHORTCUT_MODIFIER: &str = if cfg!(target_os = "macos") {
    "⌘"
} else {
    "Ctrl"
};

fn shortcut_modifier(modifiers: egui::Modifiers) -> bool {
    modifiers.ctrl || (cfg!(target_os = "macos") && modifiers.mac_cmd)
}

type WaveMoodGroup = (&'static str, &'static [(&'static str, &'static str)]);
const WAVE_MOODS: &[WaveMoodGroup] = &[
    (
        "Подбор",
        &[
            ("settingDiversity:discover", "Незнакомое"),
            ("settingDiversity:favorite", "Знакомое"),
            ("settingDiversity:popular", "Популярное"),
            ("settingLanguage:russian", "Только на русском"),
            ("settingLanguage:not-russian", "На других языках"),
            ("settingLanguage:without-words", "Без слов"),
        ],
    ),
    (
        "Настроение",
        &[
            ("mood:calm", "Спокойствие"),
            ("mood:happy", "Хорошее настроение"),
            ("mood:sad", "Погрустить"),
            ("mood:energetic", "Больше энергии"),
            ("mood:dream", "Помечтать"),
            ("mood:dark", "Мрачное"),
            ("mood:epic", "Эпическое"),
            ("mood:relaxed", "Расслабиться"),
        ],
    ),
    (
        "Занятие",
        &[
            ("activity:study-background", "Для учёбы"),
            ("activity:work-background", "Для работы"),
            ("activity:wake-up", "Проснуться"),
            ("activity:run", "На пробежку"),
            ("activity:workout", "На тренировку"),
            ("activity:driving", "За рулём"),
            ("activity:road-trip", "В дальнюю дорогу"),
            ("activity:party", "На вечеринку"),
            ("activity:fall-asleep", "Перед сном"),
        ],
    ),
    (
        "Жанр",
        &[
            ("genre:alternative", "Альтернатива"),
            ("micro-genre:alternative-pop-rock", "Альт-поп-рок"),
            ("micro-genre:alternative-indie-rock", "Инди-рок"),
            ("genre:indie", "Инди"),
            ("genre:phonkgenre", "Фонк"),
            ("genre:ambientgenre", "Эмбиент"),
            ("genre:postpunk", "Постпанк"),
            ("genre:jazz", "Джаз"),
            ("genre:electronics", "Электроника"),
            ("genre:allrock", "Рок"),
            ("genre:classical", "Классика"),
            ("genre:rap", "Рэп"),
            ("genre:soundtrack", "Саундтреки"),
        ],
    ),
    (
        "Десятилетие",
        &[
            ("epoch:eighties", "80-е"),
            ("epoch:nineties", "90-е"),
            ("epoch:zeroes", "2000-е"),
        ],
    ),
];

#[cfg(windows)]
#[derive(Default)]
enum UpdateUi {
    #[default]
    Idle,
    Checking(
        Receiver<anyhow::Result<Option<crate::updater::Update>>>,
        bool,
    ),
    Offer(crate::updater::Update),
    Installing(crate::updater::Update, Receiver<anyhow::Result<()>>),
    Failed(crate::updater::Update, String),
    Status(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Search,
    Library,
    Playlists,
    Artist,
    Queue,
    Settings,
}

pub(crate) struct App {
    tx: SyncSender<Job>,
    state: Arc<Mutex<Snapshot>>,
    page: Page,
    uncensored_open: bool,
    uncensored_error: String,
    bridge: Option<Bridge>,
    token: String,
    browser_login: Option<BrowserLogin>,
    callback_url: String,
    remember: bool,
    account_status: String,
    query: String,
    submitted_query: String,
    search_after: Option<Instant>,
    search_error: String,
    focus_search: bool,
    covers: Covers,
    results: Vec<Track>,
    library: Vec<Track>,
    playlists: Vec<Playlist>,
    opened_playlist: Option<Playlist>,
    playlist_tracks: Vec<Track>,
    playlist_error: String,
    opened_artist: Option<(u64, String)>,
    artist_info: Option<ArtistInfo>,
    artist_error: String,
    previous_page: Page,
    pending: Vec<(String, Receiver<Reply>)>,
    status: String,
    mini: bool,
    seek: Option<(u64, f64)>,
    seek_target: Option<(u64, f64)>,
    volume_target: Option<f32>,
    volume_sent: Option<f32>,
    equalizer_open: bool,
    eq_draft: EqualizerSettings,
    eq_dragging: bool,
    media: Option<MediaKeys>,
    media_error: String,
    text_focus: bool,
    #[cfg(any(windows, target_os = "macos"))]
    tray: Option<crate::desktop::Tray>,
    #[cfg(windows)]
    quitting: bool,
    #[cfg(windows)]
    updates: UpdateUi,
    detail_track: Option<Track>,
    detail_playback_id: Option<u64>,
    recommendations: Vec<Track>,
    recommendations_error: String,
    playlist_dialog: bool,
    playlist_title: String,
    create_track: Option<Track>,
}

pub fn run() -> anyhow::Result<()> {
    let viewport = ViewportBuilder::default()
        .with_title("Яндекс Музыка · Rust")
        .with_icon(crate::desktop::icon())
        .with_inner_size([1060.0, 710.0])
        .with_min_inner_size([560.0, 480.0]);
    #[cfg(windows)]
    if !std::env::args().any(|arg| arg == "--gpu") {
        return crate::software_window::run(viewport);
    }
    eframe::run_native(
        "Яндекс Музыка · Rust",
        eframe::NativeOptions {
            viewport,
            ..Default::default()
        },
        Box::new(|cc| {
            #[cfg(windows)]
            let window = {
                use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                cc.window_handle()
                    .ok()
                    .and_then(|handle| match handle.as_raw() {
                        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
                        _ => None,
                    })
            };
            #[cfg(not(windows))]
            let window = None;
            Ok(Box::new(App::new_internal(&cc.egui_ctx, true, window)))
        }),
    )
    .map_err(|error| anyhow::anyhow!("{error}"))
}

impl App {
    pub(crate) fn new_internal(ctx: &Context, connect: bool, window: Option<isize>) -> Self {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::from_rgb(17, 17, 20);
        visuals.window_fill = SURFACE;
        visuals.window_corner_radius = 12.into();
        visuals.window_shadow = egui::epaint::Shadow::NONE;
        visuals.extreme_bg_color = Color32::from_gray(13);
        visuals.widgets.inactive.bg_fill = Color32::from_gray(37);
        visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(36, 36, 39);
        visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(48, 48, 51);
        for widget in [
            &mut visuals.widgets.inactive,
            &mut visuals.widgets.hovered,
            &mut visuals.widgets.active,
        ] {
            widget.corner_radius = 8.into();
        }
        visuals.selection.bg_fill = Color32::from_rgb(105, 86, 16);
        ctx.set_visuals(visuals);
        ctx.style_mut(|style| {
            style.spacing.item_spacing = egui::vec2(8.0, 8.0);
            style.spacing.button_padding = egui::vec2(12.0, 6.0);
        });
        let mut fonts = FontDefinitions::default();
        if let Some(windows) = std::env::var_os("WINDIR")
            && let Ok(bytes) =
                std::fs::read(std::path::PathBuf::from(&windows).join("Fonts/segoeui.ttf"))
        {
            fonts
                .font_data
                .insert("segoe".into(), Arc::new(FontData::from_owned(bytes)));
            fonts.font_data.retain(|name, _| name == "segoe");
            for names in fonts.families.values_mut() {
                *names = vec!["segoe".into()];
            }
            if let Ok(bytes) =
                std::fs::read(std::path::PathBuf::from(&windows).join("Fonts/consola.ttf"))
            {
                fonts
                    .font_data
                    .insert("consolas".into(), Arc::new(FontData::from_owned(bytes)));
                fonts
                    .families
                    .insert(FontFamily::Monospace, vec!["consolas".into()]);
            }
        }
        ctx.set_fonts(fonts);
        let repaint = ctx.clone();
        let (tx, state) = if connect {
            player::start(move || repaint.request_repaint(), window)
        } else {
            let (tx, _) = std::sync::mpsc::sync_channel(1);
            (tx, Arc::new(Mutex::new(Snapshot::default())))
        };
        #[cfg(any(windows, target_os = "macos"))]
        let tray = if connect {
            crate::desktop::Tray::new(ctx, tx.clone(), state.clone())
        } else {
            None
        };
        let mut app = Self {
            tx,
            state,
            page: Page::Home,
            uncensored_open: false,
            uncensored_error: String::new(),
            bridge: None,
            token: String::new(),
            browser_login: None,
            callback_url: String::new(),
            remember: true,
            account_status: String::new(),
            query: String::new(),
            submitted_query: String::new(),
            search_after: None,
            search_error: String::new(),
            focus_search: false,
            covers: Covers::new(ctx),
            results: vec![],
            library: vec![],
            playlists: vec![],
            opened_playlist: None,
            playlist_tracks: vec![],
            playlist_error: String::new(),
            opened_artist: None,
            artist_info: None,
            artist_error: String::new(),
            previous_page: Page::Search,
            pending: vec![],
            status: String::new(),
            mini: false,
            seek: None,
            seek_target: None,
            volume_target: None,
            volume_sent: None,
            equalizer_open: false,
            eq_draft: EqualizerSettings::default(),
            eq_dragging: false,
            media: None,
            media_error: String::new(),
            text_focus: false,
            #[cfg(any(windows, target_os = "macos"))]
            tray,
            #[cfg(windows)]
            quitting: false,
            #[cfg(windows)]
            updates: UpdateUi::Idle,
            detail_track: None,
            detail_playback_id: None,
            recommendations: Vec::new(),
            recommendations_error: String::new(),
            playlist_dialog: false,
            playlist_title: String::new(),
            create_track: None,
        };
        if !connect {
            return app;
        }
        #[cfg(windows)]
        app.check_updates(ctx, false);
        match media::start(app.tx.clone(), app.state.clone()) {
            Some(keys) => app.media = Some(keys),
            None => {
                app.media_error = "Не удалось включить мультимедийные клавиши".into();
            }
        }
        if let Ok(token) = std::env::var("YANDEX_MUSIC_TOKEN") {
            app.send("login", json!({"token":token}));
        } else {
            match auth::read() {
                Ok(Some(token)) => app.send("login", json!({"token":token})),
                Ok(None) => {}
                Err(_) => app.account_status = "Не удалось прочитать сохранённую сессию".into(),
            }
        }
        if crate::uncensored::Settings::load().fallback {
            app.send("uncensored_refresh", json!({}));
        }
        app
    }

    fn send(&mut self, name: &str, args: Value) {
        match player::submit(&self.tx, name, args) {
            Ok(rx) => self.pending.push((name.to_owned(), rx)),
            Err(err) => self.status = err.to_string(),
        }
    }

    fn busy(&self) -> bool {
        self.pending.iter().any(|(name, _)| {
            matches!(
                name.as_str(),
                "search"
                    | "library"
                    | "playlists"
                    | "playlist_tracks"
                    | "play_playlist"
                    | "artist"
                    | "play_query"
                    | "play_track"
                    | "play_results"
                    | "wave_start"
                    | "wave_mood"
                    | "wave_track"
                    | "wave_shake"
                    | "wave_undo"
                    | "queue_add"
                    | "login"
                    | "logout"
            )
        })
    }

    fn flush_volume(&mut self, s: &Snapshot) {
        let Some(target) = self.volume_target else {
            return;
        };
        if (s.volume - target).abs() <= 0.002 {
            self.volume_target = None;
            self.volume_sent = None;
            return;
        }
        if self
            .volume_sent
            .is_some_and(|sent| (sent - target).abs() < f32::EPSILON)
        {
            return;
        }
        if let Ok(reply) = player::submit(&self.tx, "volume", json!({"value":target})) {
            drop(reply);
            self.volume_sent = Some(target);
        }
    }

    fn poll(&mut self) {
        let mut pending = std::mem::take(&mut self.pending);
        for (name, rx) in pending.drain(..) {
            match rx.try_recv() {
                Ok(Ok(v)) => match name.as_str() {
                    "search" if self.query.trim() == self.submitted_query => match tracks_from(v) {
                        Ok(tracks) => self.results = tracks,
                        Err(error) => self.search_error = error,
                    },
                    "search" => {}
                    "recommendations" => match tracks_from(v) {
                        Ok(tracks) => {
                            self.recommendations = tracks;
                            self.recommendations_error.clear();
                        }
                        Err(error) => self.recommendations_error = error,
                    },
                    "library" => match tracks_from(v) {
                        Ok(tracks) => {
                            self.status = if tracks.is_empty() {
                                "Треки не найдены".into()
                            } else {
                                String::new()
                            };
                            self.library = tracks;
                        }
                        Err(error) => self.status = error,
                    },
                    "playlists" => match playlists_from(v) {
                        Ok(playlists) => {
                            self.status = if playlists.is_empty() {
                                "Плейлисты не найдены".into()
                            } else {
                                String::new()
                            };
                            self.playlists = playlists;
                        }
                        Err(error) => self.status = error,
                    },
                    "playlist_tracks" => match tracks_from(v) {
                        Ok(tracks) => {
                            self.playlist_error = if tracks.is_empty() {
                                "В плейлисте нет доступных треков".into()
                            } else {
                                String::new()
                            };
                            self.playlist_tracks = tracks;
                        }
                        Err(error) => {
                            self.playlist_error = error;
                            self.playlist_tracks.clear();
                        }
                    },
                    "play_playlist" => match tracks_from(v) {
                        Ok(tracks) if !tracks.is_empty() => {
                            self.status.clear();
                            self.send("play_results", json!({ "tracks": tracks, "index": 0 }));
                        }
                        Ok(_) => self.status = "В плейлисте нет доступных треков".into(),
                        Err(error) => self.status = error,
                    },
                    "artist" => match serde_json::from_value::<ArtistInfo>(v) {
                        Ok(info) => {
                            self.artist_error.clear();
                            self.artist_info = Some(info);
                        }
                        Err(_) => {
                            self.artist_error = "Не удалось прочитать данные исполнителя".into()
                        }
                    },
                    "login" => {
                        self.recommendations.clear();
                        self.recommendations_error.clear();
                        self.send("recommendations", json!({}));
                        self.token.clear();
                        self.callback_url.clear();
                        self.browser_login = None;
                        self.account_status = if v["storage_warning"].is_string() {
                            "Вход выполнен. Не удалось обновить сохранённую сессию.".into()
                        } else {
                            "Вход выполнен".into()
                        };
                        if self.page == Page::Library {
                            self.send("library", json!({}));
                        }
                    }
                    "logout" => {
                        self.recommendations.clear();
                        self.recommendations_error.clear();
                        self.library.clear();
                        self.playlists.clear();
                        self.opened_playlist = None;
                        self.playlist_tracks.clear();
                        self.playlist_error.clear();
                        self.account_status = "Вы вышли из аккаунта".into();
                    }
                    "playlist_add" => {
                        self.status = "Трек добавлен в плейлист".into();
                    }
                    "playlist_create" => {
                        self.playlist_dialog = false;
                        if let Some(track) = self.create_track.take()
                            && let Some(kind) = v["kind"]
                                .as_u64()
                                .map(|n| n.to_string())
                                .or_else(|| v["kind"].as_str().map(str::to_owned))
                        {
                            self.send(
                                "playlist_add",
                                json!({"playlist_id":kind,"track_id":track.id}),
                            );
                        }
                        self.send("playlists", json!({}));
                    }
                    "like" => self.status = "Добавлено в любимое".into(),
                    "unlike" => self.status = "Убрано из любимого".into(),
                    "uncensored_settings" | "uncensored_refresh" => self.uncensored_error.clear(),
                    _ => self.status.clear(),
                },
                Ok(Err(e)) if matches!(name.as_str(), "login" | "logout") => {
                    self.account_status = e;
                }
                Ok(Err(e)) if name == "recommendations" => self.recommendations_error = e,
                Ok(Err(e)) if name.starts_with("uncensored_") => self.uncensored_error = e,
                Ok(Err(e)) if name == "search" => {
                    if self.query.trim() == self.submitted_query {
                        self.search_error = e;
                    }
                }
                Ok(Err(e)) => self.status = e,
                Err(std::sync::mpsc::TryRecvError::Empty) => self.pending.push((name, rx)),
                Err(_) => self.status = "Плеер завершил работу".into(),
            }
        }
    }

    fn navigate(&mut self, page: Page, signed_in: bool) {
        self.uncensored_open = false;
        if page == Page::Playlists {
            self.opened_playlist = None;
            self.playlist_tracks.clear();
            self.playlist_error.clear();
        }
        if page == Page::Search {
            self.focus_search = true;
        }
        if self.page != page {
            self.page = page;
            if page == Page::Library && signed_in {
                self.send("library", json!({}));
            }
            if page == Page::Playlists && signed_in {
                self.send("playlists", json!({}));
            }
        }
    }

    fn open_playlist(&mut self, playlist: &Playlist) {
        self.opened_playlist = Some(playlist.clone());
        self.playlist_tracks.clear();
        self.playlist_error.clear();
        self.send("playlist_tracks", json!({ "playlist_id": playlist.id }));
    }

    fn close_playlist(&mut self) {
        self.opened_playlist = None;
        self.playlist_tracks.clear();
        self.playlist_error.clear();
    }

    fn open_artist(&mut self, id: u64, name: &str) {
        if id == 0 {
            return;
        }
        if self.page != Page::Artist {
            self.previous_page = self.page;
        }
        self.page = Page::Artist;
        self.opened_artist = Some((id, name.to_owned()));
        self.artist_info = None;
        self.artist_error.clear();
        self.send("artist", json!({ "artist_id": id }));
    }

    fn shortcuts(&mut self, ctx: &Context, s: &Snapshot) {
        if self.text_focus {
            return;
        }
        let (ctrl, shift, pressed) = ctx.input(|input| {
            let pressed = [
                Key::ArrowRight,
                Key::ArrowLeft,
                Key::ArrowUp,
                Key::ArrowDown,
                Key::Space,
            ]
            .into_iter()
            .find(|&key| input.key_pressed(key));
            (
                shortcut_modifier(input.modifiers),
                input.modifiers.shift,
                pressed,
            )
        });
        if pressed == Some(Key::Space) && ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        if let Some((name, args)) = shortcut_command(ctrl, shift, pressed, s) {
            self.send(name, args);
        }
    }

    fn nav(&mut self, ctx: &Context, s: &Snapshot) {
        egui::SidePanel::left("nav")
            .exact_width(200.0)
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(20, 20, 24))
                    .inner_margin(16),
            )
            .show(ctx, |ui| {
                ScrollArea::vertical()
                    .id_salt("navigation")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        ui.label(RichText::new("Яндекс Музыка").size(20.0));
                        ui.add_space(16.0);
                        for (page, title) in [(Page::Home, "Главная"), (Page::Search, "Поиск")]
                        {
                            if nav_item(ui, title, Some(page), self.page == page) {
                                self.navigate(page, s.logged_in);
                            }
                        }
                        ui.add_space(12.0);
                        ui.separator();
                        for (page, title) in [
                            (Page::Library, "Любимое"),
                            (Page::Playlists, "Плейлисты"),
                            (Page::Queue, "Очередь"),
                        ] {
                            if nav_item(ui, title, Some(page), self.page == page) {
                                self.navigate(page, s.logged_in);
                            }
                        }
                        ui.add_space(12.0);
                        ui.separator();
                        if nav_item(
                            ui,
                            "Настройки",
                            Some(Page::Settings),
                            self.page == Page::Settings,
                        ) {
                            self.navigate(Page::Settings, s.logged_in);
                        }
                        let account = if s.logged_in {
                            s.account_name.as_str()
                        } else {
                            "Войти в Яндекс ID"
                        };
                        if nav_item(ui, account, None, false) {
                            self.navigate(Page::Settings, s.logged_in);
                        }
                    });
            });
    }

    fn start_browser_login(&mut self, ctx: &Context) {
        match BrowserLogin::new() {
            Ok(login) => {
                ctx.open_url(egui::OpenUrl::new_tab(login.url()));
                self.browser_login = Some(login);
                self.callback_url.clear();
                self.account_status.clear();
            }
            Err(error) => self.account_status = error.to_string(),
        }
    }

    fn account(&mut self, ui: &mut egui::Ui, s: &Snapshot) {
        ui.label(RichText::new("Аккаунт").size(18.0).strong());
        let busy = self
            .pending
            .iter()
            .any(|(name, _)| matches!(name.as_str(), "login" | "logout"));
        if s.logged_in {
            ui.label(RichText::new(&s.account_name).strong());
            if ui.add_enabled(!busy, egui::Button::new("Выйти")).clicked() {
                self.send("logout", json!({}));
            }
        } else {
            ui.label("Войдите, чтобы слушать треки и синхронизировать любимое.");
            ui.add_enabled_ui(!busy, |ui| {
                let browser_opened = ui.add(primary(if self.browser_login.is_some() { "Открыть Яндекс ID заново" } else { "Войти через Яндекс ID" })).clicked();
                if browser_opened {
                    self.start_browser_login(ui.ctx());
                }
                ui.checkbox(&mut self.remember, "Запомнить меня на этом компьютере");
                if let Some(login) = &self.browser_login {
                    ui.small(format!("Подтвердите вход в браузере. На открывшейся странице нажмите {SHORTCUT_MODIFIER}+L и {SHORTCUT_MODIFIER}+C, затем вставьте адрес сюда."));
                    let field = ui.add(TextEdit::singleline(&mut self.callback_url)
                        .password(true)
                        .desired_width(f32::INFINITY)
                        .hint_text(format!("Вставьте адрес после входа ({SHORTCUT_MODIFIER}+V)")));
                    if browser_opened {
                        field.request_focus();
                    }
                    if field.has_focus() {
                        self.text_focus = true;
                    }
                    let pasted = field.changed() && ui.input(|input| input.events.iter().any(|event| matches!(event, egui::Event::Paste(_))));
                    let finish = ui.button("Завершить вход").clicked();
                    if pasted || finish
                        || (field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))) {
                        match login.token(&self.callback_url) {
                            Ok(token) => {
                                self.callback_url.clear();
                                self.account_status.clear();
                                self.send("login", json!({"token":token, "remember":self.remember}));
                            }
                            Err(error) => self.account_status = error.to_string(),
                        }
                    }
                }
                ui.collapsing("Другой способ входа", |ui| {
                    ui.small("Если у вас уже есть OAuth-токен, его можно ввести вручную.");
                    let token_field =
                        ui.add(TextEdit::singleline(&mut self.token).password(true).hint_text("OAuth-токен"));
                    if token_field.has_focus() {
                        self.text_focus = true;
                    }
                    if ui.add_enabled(!self.token.trim().is_empty(), egui::Button::new("Войти с токеном")).clicked() {
                        let token = std::mem::take(&mut self.token);
                        self.send("login", json!({"token":token, "remember":self.remember}));
                    }
                });
            });
        }
        if busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.small("Проверяем сессию…");
            });
        }
        if !self.account_status.is_empty() {
            ui.label(RichText::new(&self.account_status).color(Color32::from_gray(183)));
        }
    }

    fn settings(&mut self, ui: &mut egui::Ui, s: &Snapshot) {
        if self.uncensored_open {
            self.uncensored_settings(ui, s);
            return;
        }
        ui.label(RichText::new("Настройки").size(30.0).strong());
        ui.add_space(8.0);
        ScrollArea::vertical().id_salt("settings").show(ui, |ui| {
            if ui.button("Yandex Music UnCensored").clicked() {
                self.uncensored_open = true;
            }
            card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.account(ui, s);
            });
            card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Воспроизведение").size(18.0).strong());
                ui.small(format!(
                    "Пробел — плей/пауза, {SHORTCUT_MODIFIER}+←/→ — треки, \
                     {SHORTCUT_MODIFIER}+Shift+←/→ — ±10 с, {SHORTCUT_MODIFIER}+↑/↓ — громкость."
                ));
                if ui.button("Открыть эквалайзер").clicked() {
                    self.equalizer_open = true;
                }
                let mut lossless = s.lossless;
                if ui
                    .checkbox(&mut lossless, "Звук без потерь (lossless)")
                    .changed()
                {
                    self.send("lossless", json!({"enabled":lossless}));
                }
                ui.separator();
                let mut media = self.media.is_some();
                if ui
                    .checkbox(&mut media, "Мультимедийные клавиши")
                    .on_hover_text(
                        "Плей/пауза, следующий и предыдущий трек работают при свёрнутом окне",
                    )
                    .changed()
                {
                    if media {
                        match media::start(self.tx.clone(), self.state.clone()) {
                            Some(keys) => self.media = Some(keys),
                            None => {
                                self.media_error =
                                    "Не удалось включить мультимедийные клавиши".into();
                            }
                        }
                    } else {
                        self.media = None;
                        self.media_error.clear();
                    }
                }
                if !self.media_error.is_empty() {
                    ui.small(RichText::new(&self.media_error).color(Color32::from_gray(165)));
                }
            });
            card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Интеграции").size(18.0).strong());
                let mut rpc = s.rpc;
                if ui.checkbox(&mut rpc, "Discord Rich Presence").changed() {
                    self.send("discord_rpc", json!({"enabled":rpc}));
                }
                let mut settings = s.rpc_settings.clone();
                let before = serde_json::to_value(&settings).unwrap_or_default();
                if s.rpc && !s.rpc_status.is_empty() {
                    ui.small(&s.rpc_status);
                }
                ui.label("Тип активности");
                egui::ComboBox::from_id_salt("rpc-activity-type")
                    .selected_text(if settings.activity_type == "playing" {
                        "Играет в"
                    } else {
                        "Слушает"
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut settings.activity_type,
                            "listening".into(),
                            "Слушает",
                        );
                        ui.selectable_value(
                            &mut settings.activity_type,
                            "playing".into(),
                            "Играет в",
                        );
                    });
                ui.label("Название статуса");
                egui::ComboBox::from_id_salt("rpc-title")
                    .selected_text(match settings.title.as_str() {
                        "app" => "Яндекс Музыка",
                        "artist" => "Артист",
                        "track" => "Трек",
                        _ => "Артист — Трек",
                    })
                    .show_ui(ui, |ui| {
                        for (value, label) in [
                            ("app", "Яндекс Музыка"),
                            ("artist", "Артист"),
                            ("artist_track", "Артист — Трек"),
                            ("track", "Трек"),
                        ] {
                            ui.selectable_value(&mut settings.title, value.into(), label);
                        }
                    });
                ui.label("Язык статуса");
                egui::ComboBox::from_id_salt("rpc-language")
                    .selected_text(if settings.language == "ru" {
                        "Русский"
                    } else {
                        "English"
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut settings.language, "ru".into(), "Русский");
                        ui.selectable_value(&mut settings.language, "en".into(), "English");
                    });
                ui.checkbox(&mut settings.links, "Ссылки на трек в Discord");
                let after = serde_json::to_value(&settings).unwrap_or_default();
                if before != after {
                    self.send("rpc_settings", after);
                }
                ui.separator();
                let mut enabled = self.bridge.is_some();
                if ui.checkbox(&mut enabled, "MCP для ИИ-агентов").changed() {
                    if enabled {
                        match Bridge::start(self.tx.clone()) {
                            Ok(bridge) => self.bridge = Some(bridge),
                            Err(error) => self.status = error.to_string(),
                        }
                    } else {
                        self.bridge = None;
                    }
                }
                if let Some(bridge) = &self.bridge {
                    if ui.button("Скопировать конфигурацию MCP").clicked() {
                        match bridge.config() {
                            Ok(config) => {
                                ui.ctx().copy_text(
                                    serde_json::to_string_pretty(&config).unwrap_or_default(),
                                );
                                self.status = "Конфигурация скопирована".into();
                            }
                            Err(error) => self.status = error.to_string(),
                        }
                    }
                    ui.small("После перезапуска клиента скопируйте новую конфигурацию.");
                }
            });
            #[cfg(windows)]
            card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.heading("Обновления");
                ui.label(format!("Версия {}", env!("APP_VERSION")));
                let busy = matches!(
                    self.updates,
                    UpdateUi::Checking(..) | UpdateUi::Installing(..)
                );
                if ui
                    .add_enabled(!busy, egui::Button::new("Проверить обновления"))
                    .clicked()
                {
                    self.check_updates(ui.ctx(), true);
                }
                if matches!(self.updates, UpdateUi::Checking(..)) {
                    ui.small("Проверка обновлений…");
                }
                if let UpdateUi::Status(message) = &self.updates {
                    ui.small(message);
                }
            });
            #[cfg(target_os = "macos")]
            card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.heading("Обновления");
                ui.label(format!("Версия {}", env!("APP_VERSION")));
                ui.hyperlink_to(
                    "Открыть выпуски на GitHub",
                    "https://github.com/v8816/yandex-music-rust/releases",
                );
            });
        });
    }

    fn uncensored_settings(&mut self, ui: &mut egui::Ui, s: &Snapshot) {
        use crate::uncensored::Visual;
        if ui.button("К настройкам").clicked() || ui.input(|input| input.key_pressed(Key::Escape))
        {
            self.uncensored_open = false;
            return;
        }
        ui.add_space(8.0);
        ui.heading(RichText::new("Yandex Music UnCensored").size(26.0));
        ui.add_space(8.0);
        let busy = self
            .pending
            .iter()
            .any(|(name, _)| name.starts_with("uncensored_"));
        let mut settings = s.uncensored;
        let mut changed = false;
        let mut refresh = false;
        ScrollArea::vertical()
            .id_salt("uncensored-settings")
            .show(ui, |ui| {
                card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.heading("Карточка трека");
                    ui.add_space(4.0);
                    ui.add_enabled_ui(!busy, |ui| {
                        for (mode, label) in [
                            (Visual::Cover, "Обложка"),
                            (Visual::Pulse, "Пульс"),
                            (Visual::Orbit, "Орбита"),
                        ] {
                            changed |= ui.radio_value(&mut settings.visual, mode, label).changed();
                        }
                    });
                    ui.label(
                        RichText::new(match settings.visual {
                            Visual::Cover => "Цвет фона берётся из обложки",
                            Visual::Pulse => "Ореол обложки реагирует на громкость трека",
                            Visual::Orbit => "Кольцо вокруг обложки показывает ход трека",
                        })
                        .color(MUTED),
                    );
                });
                card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.heading("Записи без цензуры");
                    ui.add_space(4.0);
                    ui.add_enabled_ui(!busy, |ui| {
                        changed |= ui
                            .checkbox(&mut settings.fallback, "Предпочитать версии без цензуры")
                            .changed();
                        changed |= ui
                            .checkbox(&mut settings.archive, "Использовать архив FckCensorData")
                            .on_hover_text("Происхождение записей в архиве не проверено")
                            .changed();
                        refresh |= ui.button("Проверить каталог").clicked();
                    });
                    if busy {
                        ui.label("Проверка…");
                    } else {
                        if !self.uncensored_error.is_empty() {
                            ui.label(format!("Ошибка UnCensored. {}", self.uncensored_error));
                        }
                        for (label, status) in [
                            ("Проверенный каталог", &s.uncensored_verified),
                            ("Архив FckCensorData", &s.uncensored_archive),
                        ] {
                            match status {
                                Some(Ok(count)) => {
                                    ui.label(format!("{label} · {count} записей в индексе"));
                                }
                                Some(Err(error)) => {
                                    ui.label(format!("{label} · нет доступа"))
                                        .on_hover_text(error);
                                }
                                None => {}
                            }
                        }
                    }
                    ui.hyperlink_to("Проект Iakovyt на GitHub", crate::uncensored::PROJECT);
                });
            });
        if changed {
            self.send(
                "uncensored_settings",
                serde_json::to_value(settings).expect("serializable settings"),
            );
            refresh |= (settings.fallback && !s.uncensored.fallback)
                || settings.archive != s.uncensored.archive;
        }
        if refresh {
            self.send("uncensored_refresh", json!({}));
        }
    }

    fn playlist_page(&mut self, ui: &mut egui::Ui, s: &Snapshot, playlist: &Playlist) {
        if ui
            .add(egui::Button::new("← Плейлисты").frame(false))
            .clicked()
        {
            self.close_playlist();
            return;
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            self.covers.draw(ui, playlist.cover_uri.as_deref(), 96.0);
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.label(RichText::new(&playlist.title).size(28.0));
                ui.label(
                    RichText::new(format!(
                        "{} • {} треков",
                        playlist.owner, playlist.track_count
                    ))
                    .color(Color32::from_gray(165)),
                );
                ui.add_space(8.0);
                if ui.add(primary("Играть")).clicked() {
                    self.send("play_playlist", json!({"playlist_id": playlist.id}));
                }
            });
        });
        ui.add_space(10.0);
        let loading = self
            .pending
            .iter()
            .any(|(name, _)| matches!(name.as_str(), "playlist_tracks" | "play_playlist"));
        if !self.playlist_error.is_empty() {
            ui.label(RichText::new(&self.playlist_error).color(Color32::from_rgb(255, 164, 164)));
            if ui.button("Повторить").clicked() {
                self.open_playlist(playlist);
            }
            return;
        }
        if self.playlist_tracks.is_empty() {
            if loading {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Загружаем треки…");
                });
            } else {
                ui.label("Список треков пока не загружен.");
                if ui.button("Загрузить").clicked() {
                    self.open_playlist(playlist);
                }
            }
            return;
        }
        let tracks = self.playlist_tracks.clone();
        let current = s
            .track
            .as_ref()
            .and_then(|track| tracks.iter().position(|item| item.id == track.id));
        self.rows(ui, &tracks, current, false);
    }

    fn artist_page(&mut self, ui: &mut egui::Ui, s: &Snapshot) {
        let Some((id, opened)) = self.opened_artist.clone() else {
            self.navigate(self.previous_page, s.logged_in);
            return;
        };
        if ui.add(egui::Button::new("← Назад").frame(false)).clicked() {
            let page = self.previous_page;
            self.opened_artist = None;
            self.artist_info = None;
            self.artist_error.clear();
            self.navigate(page, s.logged_in);
            return;
        }
        let info = self.artist_info.clone();
        let name = info
            .as_ref()
            .map_or_else(|| opened.clone(), |info| info.name.clone());
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            self.covers.draw(
                ui,
                info.as_ref().and_then(|info| info.cover_uri.as_deref()),
                96.0,
            );
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.label(RichText::new(&name).size(28.0));
                let Some(info) = &info else {
                    return;
                };
                let mut meta = Vec::new();
                if info.listeners > 0 {
                    meta.push(format!("{} слушателей за месяц", info.listeners));
                }
                if info.likes > 0 {
                    meta.push(format!("{} отметок «нравится»", info.likes));
                }
                if !meta.is_empty() {
                    ui.label(RichText::new(meta.join(" • ")).color(Color32::from_gray(165)));
                }
            });
        });
        ui.add_space(8.0);
        let loading = self.pending.iter().any(|(name, _)| name == "artist");
        if !self.artist_error.is_empty() {
            ui.label(RichText::new(&self.artist_error).color(Color32::from_rgb(255, 164, 164)));
            if ui.button("Повторить").clicked() {
                self.open_artist(id, &name);
            }
            return;
        }
        let Some(info) = info else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Загружаем исполнителя…");
            });
            return;
        };
        if !info.description.is_empty() {
            egui::CollapsingHeader::new("Об исполнителе")
                .default_open(true)
                .show(ui, |ui| {
                    ScrollArea::vertical()
                        .id_salt("artist-about")
                        .max_height(150.0)
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(&info.description)
                                    .size(13.0)
                                    .color(Color32::from_gray(175)),
                            );
                        });
                });
            ui.add_space(6.0);
        }
        if info.tracks.is_empty() {
            if loading {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Загружаем треки…");
                });
            } else {
                ui.label("Треки не найдены.");
            }
            return;
        }
        let tracks = info.tracks.clone();
        let current = s
            .track
            .as_ref()
            .and_then(|track| tracks.iter().position(|item| item.id == track.id));
        ui.label(RichText::new("Популярные треки").size(18.0).strong());
        self.rows(ui, &tracks, current, false);
    }

    fn rows(&mut self, ui: &mut egui::Ui, tracks: &[Track], _current: Option<usize>, queue: bool) {
        let snapshot = self.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        ScrollArea::vertical()
            .id_salt(if queue { "queue" } else { "tracks" })
            .auto_shrink([false, false])
            .show_rows(ui, 54.0, tracks.len(), |ui, range| {
                for index in range {
                    let track = &tracks[index];
                    let selected = snapshot.track.as_ref().is_some_and(|t| t.id == track.id);
                    ui.push_id(index, |ui| {
                        let width = ui.available_width();
                        let (rect, response) =
                            ui.allocate_exact_size(egui::vec2(width, 54.0), egui::Sense::click());
                        self.track_menu(&response, track);
                        if selected || ui.rect_contains_pointer(rect) {
                            ui.painter()
                                .rect_filled(rect, 10, Color32::from_rgb(35, 34, 43));
                        }
                        ui.scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(rect.shrink2(egui::vec2(8.0, 4.0)))
                                .layout(Layout::left_to_right(Align::Center)),
                            |ui| {
                                let cover = self.covers.draw(ui, track.cover(), 46.0);
                                if cover.clicked() {
                                    self.open_track_view(ui.ctx(), track);
                                }
                                self.track_menu(&cover, track);
                                if control(
                                    ui,
                                    if selected && snapshot.playing {
                                        ControlIcon::Pause
                                    } else {
                                        ControlIcon::Play
                                    },
                                    if selected && snapshot.playing {
                                        "Пауза"
                                    } else {
                                        "Играть"
                                    },
                                    selected,
                                )
                                .clicked()
                                {
                                    if selected {
                                        self.send(
                                            if snapshot.playing { "pause" } else { "play" },
                                            json!({}),
                                        );
                                    } else if queue {
                                        self.send("queue_play", json!({"index":index}));
                                    } else {
                                        self.send(
                                            "play_results",
                                            json!({"tracks":tracks,"index":index}),
                                        );
                                    }
                                }
                                let trailing_width = if width > 350.0 { 95.0 } else { 40.0 };
                                let title_width = (ui.available_width() - trailing_width).max(60.0);
                                ui.allocate_ui_with_layout(
                                    egui::vec2(title_width, 45.0),
                                    Layout::top_down(Align::Min).with_main_align(Align::Center),
                                    |ui| {
                                        ui.set_width(title_width);
                                        ui.spacing_mut().item_spacing.y = 2.0;
                                        let color = if selected { YELLOW } else { Color32::WHITE };
                                        let title = ui
                                            .add(
                                                egui::Label::new(
                                                    RichText::new(&track.title)
                                                        .strong()
                                                        .color(color),
                                                )
                                                .truncate()
                                                .sense(egui::Sense::click()),
                                            )
                                            .on_hover_text(&track.title);
                                        if title.clicked() {
                                            self.open_track_view(ui.ctx(), track);
                                        }
                                        self.track_menu(&title, track);
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            for (index, artist) in track.artists.iter().enumerate()
                                            {
                                                if index > 0 {
                                                    ui.label(
                                                        RichText::new("·")
                                                            .size(12.0)
                                                            .color(Color32::from_gray(120)),
                                                    );
                                                }
                                                let label = RichText::new(&artist.name)
                                                    .size(12.0)
                                                    .color(Color32::from_gray(163));
                                                if artist.id > 0 {
                                                    if ui
                                                        .add(egui::Button::new(label).frame(false))
                                                        .on_hover_text("Об исполнителе")
                                                        .clicked()
                                                    {
                                                        self.open_artist(artist.id, &artist.name);
                                                    }
                                                } else {
                                                    ui.add(egui::Label::new(label).truncate());
                                                }
                                            }
                                        });
                                    },
                                );
                                if width > 350.0 {
                                    ui.add_sized(
                                        [43.0, 24.0],
                                        egui::Label::new(
                                            RichText::new(time(track.duration_ms as f64 / 1000.0))
                                                .size(12.0)
                                                .color(Color32::from_gray(162)),
                                        ),
                                    );
                                }
                                let (symbol, hint) = if queue {
                                    ("×", "Убрать из очереди")
                                } else {
                                    ("+", "Добавить в очередь")
                                };
                                if ui
                                    .add_enabled(!queue || !selected, icon_button(symbol, false))
                                    .on_hover_text(hint)
                                    .clicked()
                                {
                                    if queue {
                                        self.send("queue_remove", json!({"index":index}));
                                    } else {
                                        self.send("queue_add", json!({"track_id":track.id}));
                                    }
                                }
                            },
                        );
                    });
                }
            });
    }

    fn search_page(&mut self, ui: &mut egui::Ui, state: &Snapshot) {
        ui.label(RichText::new("Поиск").size(32.0).strong());
        ui.add_space(5.0);
        let mut submit = false;
        card().inner_margin(Margin::same(9)).show(ui, |ui| {
            ui.horizontal(|ui| {
                let field = ui.add(
                    TextEdit::singleline(&mut self.query)
                        .desired_width((ui.available_width() - 142.0).max(65.0))
                        .hint_text("Название трека или имя исполнителя")
                        .char_limit(160)
                        .margin(egui::vec2(12.0, 10.0)),
                );
                if self.focus_search {
                    field.request_focus();
                    self.focus_search = false;
                }
                if field.has_focus() {
                    self.text_focus = true;
                }
                if field.changed() {
                    self.search_after = Some(Instant::now() + Duration::from_millis(320));
                    self.results.clear();
                    self.search_error.clear();
                }
                if ui
                    .add_enabled(!self.query.is_empty(), icon_button("×", false))
                    .on_hover_text("Очистить")
                    .clicked()
                {
                    self.query.clear();
                    self.submitted_query.clear();
                    self.search_after = None;
                    self.results.clear();
                    self.search_error.clear();
                    field.request_focus();
                }
                submit = ui.add(primary("Найти")).clicked()
                    || (field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)));
            });
        });
        let pending = self.pending.iter().any(|(name, _)| name == "search");
        let query = self.query.trim();
        if query.is_empty() {
            return;
        }
        if !pending {
            let due = self.search_after.is_some_and(|when| when <= Instant::now());
            if submit || due {
                match player::submit(&self.tx, "search", json!({"query":query})) {
                    Ok(reply) => {
                        self.submitted_query = query.to_owned();
                        self.pending.push(("search".into(), reply));
                        self.search_error.clear();
                    }
                    Err(error) => self.search_error = error.to_string(),
                }
                self.search_after = None;
            } else if let Some(when) = self.search_after {
                ui.ctx()
                    .request_repaint_after(when.saturating_duration_since(Instant::now()));
            }
        } else if submit {
            self.search_after = Some(Instant::now());
        }
        ui.add_space(6.0);
        if self.pending.iter().any(|(name, _)| name == "search") || self.search_after.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Ищем треки…");
            });
        } else if !self.search_error.is_empty() {
            ui.label(RichText::new(&self.search_error).color(Color32::from_rgb(255, 164, 164)));
        } else if self.results.is_empty() {
            ui.label("Треки не найдены. Попробуйте другой запрос.");
        } else {
            ui.label(RichText::new("Треки").size(20.0).strong());
            let results = self.results.clone();
            let current = state
                .track
                .as_ref()
                .and_then(|current| results.iter().position(|track| track.id == current.id));
            self.rows(ui, &results, current, false);
        }
    }

    fn wave_busy(&self) -> bool {
        self.pending.iter().any(|(name, _)| {
            matches!(
                name.as_str(),
                "wave_start" | "wave_mood" | "wave_track" | "wave_shake" | "wave_undo"
            )
        })
    }

    fn choose_mood(&mut self, mood: Option<&str>, signed_in: bool) {
        if !signed_in {
            self.navigate(Page::Settings, false);
        } else if let Some(mood) = mood {
            self.send("wave_mood", json!({"mood":mood}));
        } else {
            self.send("wave_start", json!({}));
        }
    }

    fn wave_mood_list(&mut self, ui: &mut egui::Ui, s: &Snapshot) {
        let selected = s.wave_mood.as_deref();
        let track_wave = s
            .wave_station
            .as_ref()
            .is_some_and(|station| station.seed_track.is_some());
        let label = wave_mood_name(selected).unwrap_or(if track_wave {
            "Волна по треку"
        } else {
            "Обычная волна"
        });
        let reset = |ui: &mut egui::Ui, this: &mut Self| {
            ui.add_enabled_ui(!this.wave_busy(), |ui| {
                if mood_row(
                    ui,
                    "Обычная волна",
                    s.wave && selected.is_none() && !track_wave,
                ) {
                    this.choose_mood(None, s.logged_in);
                    ui.close();
                }
            });
        };
        let rows = |ui: &mut egui::Ui, this: &mut Self| {
            ui.add_enabled_ui(!this.wave_busy(), |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for (group, moods) in WAVE_MOODS {
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.add_space(8.0);
                        ui.label(RichText::new(*group).size(12.0).color(MUTED));
                    });
                    for &(id, name) in *moods {
                        if mood_row(ui, name, selected == Some(id)) {
                            this.choose_mood(Some(id), s.logged_in);
                            ui.close();
                        }
                    }
                }
            });
        };
        egui::ComboBox::from_id_salt("wave-moods-compact")
            .selected_text(label)
            .height(320.0)
            .show_ui(ui, |ui| {
                reset(ui, self);
                rows(ui, self);
            });
    }

    fn wave_home(&mut self, ui: &mut egui::Ui, s: &Snapshot) {
        let width = ui.available_width();
        if width < 580.0 {
            Frame::new()
                .inner_margin(Margin::symmetric(16, 8))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Настроения");
                        let (art, _) =
                            ui.allocate_exact_size(egui::Vec2::splat(24.0), egui::Sense::hover());
                        crate::wave_art::paint(ui.painter(), art, s.wave_mood.as_deref(), 1.0);
                        self.wave_mood_list(ui, s);
                    });
                });
            self.home(ui, s);
            return;
        }
        let height = Self::wave_height(ui, s).max(320.0);
        let menu_width = (width * 0.32).clamp(232.0, 304.0);
        let scene = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(width, height));
        if ui.is_rect_visible(scene) {
            draw_wave(ui, scene, s.wave && s.playing, menu_width * 0.32);
        }
        static ITEMS: std::sync::LazyLock<Vec<(Option<&str>, &str)>> =
            std::sync::LazyLock::new(|| {
                std::iter::once((None, "Обычная волна"))
                    .chain(
                        WAVE_MOODS.iter().flat_map(|(_, moods)| {
                            moods.iter().map(|&(id, title)| (Some(id), title))
                        }),
                    )
                    .collect()
            });
        let selected = if !s.wave {
            None
        } else if let Some(id) = s.wave_mood.as_deref() {
            ITEMS.iter().position(|item| item.0 == Some(id))
        } else if s
            .wave_station
            .as_ref()
            .is_some_and(|station| station.seed_track.is_some())
        {
            None
        } else {
            Some(0)
        };
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.allocate_ui_with_layout(
                egui::vec2(menu_width, height),
                Layout::top_down(Align::Min),
                |ui| {
                    let (area, _) = ui
                        .allocate_exact_size(egui::vec2(menu_width, height), egui::Sense::hover());
                    if ui.is_rect_visible(area)
                        && let Some(index) = crate::wave_arc::show(
                            ui,
                            area.shrink2(egui::vec2(0.0, 8.0)),
                            &ITEMS,
                            selected,
                            !self.wave_busy(),
                        )
                        && let Some(&(id, _)) = ITEMS.get(index)
                    {
                        self.choose_mood(id, s.logged_in);
                    }
                },
            );
            ui.allocate_ui_with_layout(
                egui::vec2(width - menu_width, height),
                Layout::top_down(Align::Min),
                |ui| self.home_with_height(ui, s, height, false),
            );
        });
    }

    fn home(&mut self, ui: &mut egui::Ui, s: &Snapshot) {
        self.home_with_height(ui, s, Self::wave_height(ui, s), true);
    }

    fn wave_height(ui: &egui::Ui, s: &Snapshot) -> f32 {
        let min = if s.wave && s.track.is_some() {
            320.0
        } else {
            240.0
        };
        (ui.available_height() * 0.8).clamp(min, 600.0)
    }

    fn home_with_height(
        &mut self,
        ui: &mut egui::Ui,
        s: &Snapshot,
        height: f32,
        paint_background: bool,
    ) {
        let wave_busy = self.wave_busy();
        let active = s.wave && s.track.is_some();
        let track_wave = s.wave
            && s.wave_station
                .as_ref()
                .is_some_and(|station| station.seed_track.is_some());
        let (area, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), height),
            egui::Sense::hover(),
        );
        if paint_background && ui.is_rect_visible(area) {
            draw_wave(ui, area, s.wave && s.playing, 0.0);
        }
        let heading = if active {
            s.track.as_ref().unwrap().artist()
        } else {
            "Моя волна".into()
        };
        let heading_size = (area.width() * 0.075)
            .min(height * 0.12)
            .clamp(24.0, if active { 56.0 } else { 64.0 });
        let heading_rect = egui::Rect::from_min_max(
            area.min + egui::vec2(24.0, height * if active { 0.13 } else { 0.25 }),
            egui::pos2(area.right() - 24.0, area.top() + height * 0.57),
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(heading_rect)
                .layout(Layout::top_down(Align::Center)),
            |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(heading)
                            .size(heading_size)
                            .strong()
                            .color(Color32::WHITE),
                    )
                    .truncate(),
                );
            },
        );
        if active {
            ui.painter().text(
                egui::pos2(area.center().x, area.top() + 24.0),
                egui::Align2::CENTER_CENTER,
                if track_wave {
                    "Волна по треку"
                } else {
                    wave_mood_name(s.wave_mood.as_deref()).unwrap_or("Моя волна")
                },
                egui::FontId::proportional(13.0),
                YELLOW,
            );
        }
        let controls = egui::Rect::from_center_size(
            egui::pos2(area.center().x, area.bottom() - 64.0),
            egui::vec2(144.0, 52.0),
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(controls)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                ui.add_enabled_ui(active, |ui| {
                    if control(ui, ControlIcon::Previous, "Предыдущий трек", false).clicked()
                    {
                        self.send("previous", json!({}));
                    }
                });
                ui.add_enabled_ui(!wave_busy, |ui| {
                    if control(
                        ui,
                        if s.wave && s.playing {
                            ControlIcon::Pause
                        } else {
                            ControlIcon::Play
                        },
                        if s.wave && s.playing {
                            "Пауза"
                        } else {
                            "Слушать Мою волну"
                        },
                        true,
                    )
                    .clicked()
                    {
                        if !s.logged_in {
                            self.navigate(Page::Settings, false);
                        } else if s.wave && !s.error.is_empty() && s.wave_mood.is_some() {
                            self.choose_mood(s.wave_mood.as_deref(), s.logged_in);
                        } else {
                            self.send(
                                if !s.wave || !s.error.is_empty() {
                                    "wave_start"
                                } else if s.playing {
                                    "pause"
                                } else {
                                    "play"
                                },
                                json!({}),
                            );
                        }
                    }
                });
                ui.add_enabled_ui(active, |ui| {
                    if control(ui, ControlIcon::Next, "Следующий трек", false).clicked()
                    {
                        self.send("next", json!({}));
                    }
                });
            },
        );
        if let Some(track) = s.track.as_ref().filter(|_| active) {
            let cover_space = height - 136.0 - height * 0.13 - heading_size - 16.0;
            let size = cover_space
                .clamp(64.0, 192.0)
                .min((area.width() - 24.0).max(1.0));
            let cover_rect = egui::Rect::from_center_size(
                egui::pos2(area.center().x, area.bottom() - 136.0 - size * 0.5),
                egui::vec2(size, size),
            );
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(cover_rect)
                    .layout(Layout::top_down(Align::Center)),
                |ui| {
                    let cover = self.covers.draw(ui, track.cover(), size);
                    if cover.clicked() {
                        self.open_track_view(ui.ctx(), track);
                    }
                    self.track_menu(&cover, track);
                },
            );
            let rect = egui::Rect::from_center_size(
                egui::pos2(area.center().x, area.bottom() - 115.0),
                egui::vec2((area.width() - 40.0).min(480.0), 24.0),
            );
            if ui
                .put(
                    rect,
                    egui::Label::new(RichText::new(&track.title).size(16.0))
                        .truncate()
                        .sense(egui::Sense::click()),
                )
                .clicked()
            {
                self.open_track_view(ui.ctx(), track);
            }
        }
        ui.advance_cursor_after_rect(area);
        if active || track_wave {
            let (label, command) = if s.wave_undo {
                ("Вернуть прежнюю", "wave_undo")
            } else {
                ("Встряхнуть волну", "wave_shake")
            };
            ui.vertical_centered(|ui| {
                ui.add_enabled_ui(!wave_busy, |ui| {
                    if track_wave
                        && ui
                            .add_sized([200.0, 30.0], egui::Button::new("Вернуться в Мою волну"))
                            .clicked()
                    {
                        self.send("wave_start", json!({}));
                    }
                    if active
                        && ui
                            .add_sized([164.0, 30.0], egui::Button::new(label))
                            .clicked()
                    {
                        self.send(command, json!({}));
                    }
                });
            });
        }
    }

    fn track_menu(&mut self, response: &egui::Response, track: &Track) {
        if response.secondary_clicked() {
            self.send("playlists", json!({}));
        }
        response.context_menu(|ui| self.track_menu_contents(ui, track));
    }

    fn more_menu(&mut self, ui: &mut egui::Ui, track: &Track) {
        let response = control(ui, ControlIcon::More, "Действия с треком", false);
        if response.clicked() {
            self.send("playlists", json!({}));
        }
        egui::Popup::menu(&response).show(|ui| self.track_menu_contents(ui, track));
    }

    fn track_menu_contents(&mut self, ui: &mut egui::Ui, track: &Track) {
        ui.label(&track.title);
        if ui.button("Открыть трек").clicked() {
            self.open_track_view(ui.ctx(), track);
            ui.close();
        }
        if ui.button("Волна по треку").clicked() {
            self.send(
                "wave_track",
                json!({"track_id": track.id, "title": track.title}),
            );
            ui.close();
        }
        ui.menu_button("Добавить в плейлист", |ui| {
            let playlists = self.playlists.clone();
            for playlist in playlists.iter().filter(|p| p.id != "3") {
                if ui.button(&playlist.title).clicked() {
                    self.send(
                        "playlist_add",
                        json!({"playlist_id":playlist.id,"track_id":track.id}),
                    );
                    ui.close();
                }
            }
            if !playlists.iter().any(|playlist| playlist.id != "3") {
                ui.label(
                    if self.pending.iter().any(|(name, _)| name == "playlists") {
                        "Загрузка плейлистов…"
                    } else {
                        "Нет личных плейлистов"
                    },
                );
            }
            ui.separator();
            if ui.button("Новый плейлист…").clicked() {
                self.create_track = Some(track.clone());
                self.playlist_title.clear();
                self.playlist_dialog = true;
                ui.close();
            }
        });
    }

    fn track_like(&mut self, ui: &mut egui::Ui, s: &Snapshot, track: &Track) {
        let liked = s.liked.contains(&track.id);
        if control(
            ui,
            ControlIcon::Like,
            if liked {
                "Убрать из любимого"
            } else {
                "Добавить в любимое"
            },
            liked,
        )
        .clicked()
        {
            self.send(
                if liked { "unlike" } else { "like" },
                json!({"track_id":track.id}),
            );
        }
    }

    fn open_track_view(&mut self, ctx: &Context, track: &Track) {
        self.detail_playback_id = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .track
            .as_ref()
            .map(|t| t.id);
        self.detail_track = Some(track.clone());
        ctx.request_repaint();
    }

    fn close_track_view(&mut self, ctx: &Context) {
        self.detail_track = None;
        self.detail_playback_id = None;
        ctx.request_repaint();
    }

    fn recommendation_cards(&mut self, ui: &mut egui::Ui, s: &Snapshot) {
        ui.add_space(16.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Рекомендации").size(24.0));
            if ui
                .add_enabled(
                    s.logged_in
                        && !self
                            .pending
                            .iter()
                            .any(|(name, _)| name == "recommendations"),
                    egui::Button::new("Обновить"),
                )
                .clicked()
            {
                self.recommendations_error.clear();
                self.send("recommendations", json!({}));
            }
        });
        ui.small("Плейлист дня");
        if !s.logged_in {
            ui.label("Войдите, чтобы увидеть персональные рекомендации.");
            return;
        }
        if !self.recommendations_error.is_empty() {
            ui.small(&self.recommendations_error);
        }
        if self.recommendations.is_empty() {
            if self
                .pending
                .iter()
                .any(|(name, _)| name == "recommendations")
            {
                ui.spinner();
            } else if self.recommendations_error.is_empty() {
                ui.label("Плейлист дня пока пуст.");
            }
            return;
        }
        let tracks: Vec<_> = self
            .recommendations
            .iter()
            .filter(|track| !s.wave || !s.queue.iter().any(|queued| queued.id == track.id))
            .cloned()
            .collect();
        if tracks.is_empty() {
            ui.label("Треки из этой подборки уже есть в текущей волне.");
            return;
        }
        ScrollArea::horizontal()
            .id_salt("recommendations")
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    for (index, track) in tracks.iter().enumerate() {
                        let response = Frame::new()
                            .fill(Color32::from_rgb(29, 28, 35))
                            .corner_radius(16)
                            .inner_margin(12)
                            .show(ui, |ui| {
                                ui.vertical(|ui| {
                                    ui.set_width(156.0);
                                    let cover = self.covers.draw(ui, track.cover(), 156.0);
                                    if cover.clicked() {
                                        self.open_track_view(ui.ctx(), track);
                                    }
                                    self.track_menu(&cover, track);
                                    let title = ui
                                        .add_sized(
                                            [156.0, 22.0],
                                            egui::Label::new(RichText::new(&track.title).strong())
                                                .truncate()
                                                .sense(egui::Sense::click()),
                                        )
                                        .on_hover_text(&track.title);
                                    if title.clicked() {
                                        self.open_track_view(ui.ctx(), track);
                                    }
                                    self.track_menu(&title, track);
                                    ui.add_sized(
                                        [156.0, 20.0],
                                        egui::Label::new(track.artist()).truncate(),
                                    )
                                    .on_hover_text(track.artist());
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 10.0;
                                        ui.add_space(10.0);
                                        let active =
                                            s.track.as_ref().is_some_and(|t| t.id == track.id);
                                        let playing = active && s.playing;
                                        if control(
                                            ui,
                                            if playing {
                                                ControlIcon::Pause
                                            } else {
                                                ControlIcon::Play
                                            },
                                            if playing {
                                                "Пауза"
                                            } else {
                                                "Играть"
                                            },
                                            active,
                                        )
                                        .clicked()
                                        {
                                            if active {
                                                self.send(
                                                    if playing { "pause" } else { "play" },
                                                    json!({}),
                                                );
                                            } else {
                                                self.send(
                                                    "play_results",
                                                    json!({"tracks": tracks, "index": index}),
                                                );
                                            }
                                        }
                                        self.track_like(ui, s, track);
                                        self.more_menu(ui, track);
                                    });
                                });
                            })
                            .response;
                        self.track_menu(&response, track);
                    }
                });
            });
    }

    fn track_detail(&mut self, ui: &mut egui::Ui, s: &Snapshot, track: &Track) {
        let area = ui.max_rect();
        let color = self.covers.palette(track.cover());
        let mut mesh = egui::Mesh::default();
        let shade = |factor: f32| {
            Color32::from_rgb(
                (color.r() as f32 * factor) as u8,
                (color.g() as f32 * factor) as u8,
                (color.b() as f32 * factor) as u8,
            )
        };
        let pulse = if s.playing
            && s.track
                .as_ref()
                .is_some_and(|playing| playing.id == track.id)
            && s.uncensored.visual == crate::uncensored::Visual::Pulse
        {
            s.audio_peak
        } else {
            0.0
        };
        for (pos, factor) in [
            (area.left_top(), 0.42),
            (area.right_top(), 0.68 + 0.26 * pulse),
            (area.right_bottom(), 0.3),
            (area.left_bottom(), 0.5),
        ] {
            mesh.colored_vertex(pos, shade(factor));
        }
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        ui.painter().add(egui::Shape::mesh(mesh));
        ScrollArea::vertical().show(ui, |ui| {
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                if control(
                    ui,
                    ControlIcon::Collapse,
                    "Свернуть плеер (Esc) · На весь экран (F11)",
                    false,
                )
                .clicked()
                {
                    self.close_track_view(ui.ctx());
                }
            });
            let size = ((area.height() - 200.0) * 0.65)
                .clamp(100.0, 460.0)
                .min((ui.available_width() - 30.0).max(1.0));
            ui.add_space(((area.height() - size - 240.0) * 0.5).max(8.0));
            ui.vertical_centered(|ui| {
                let cover = self.covers.draw(ui, track.cover(), size);
                match s.uncensored.visual {
                    crate::uncensored::Visual::Cover => {}
                    crate::uncensored::Visual::Pulse if pulse > 0.0 => {
                        ui.painter().rect_stroke(
                            cover.rect.expand(3.0 + 5.0 * pulse),
                            12,
                            egui::Stroke::new(
                                1.0_f32 + 3.0 * pulse,
                                Color32::from_rgba_unmultiplied(
                                    255,
                                    220,
                                    60,
                                    (160.0 * pulse) as u8,
                                ),
                            ),
                            egui::StrokeKind::Outside,
                        );
                    }
                    crate::uncensored::Visual::Pulse => {}
                    crate::uncensored::Visual::Orbit
                        if s.duration > 0.0
                            && s.track
                                .as_ref()
                                .is_some_and(|playing| playing.id == track.id) =>
                    {
                        let rect = cover.rect.expand(5.0);
                        let fraction = (s.position / s.duration).clamp(0.0, 1.0);
                        ui.painter().rect_stroke(
                            rect,
                            12,
                            egui::Stroke::new(1.0_f32, MUTED),
                            egui::StrokeKind::Outside,
                        );
                        let angle = std::f32::consts::TAU * fraction as f32;
                        let direction = egui::vec2(angle.sin(), -angle.cos());
                        let edge = direction.abs().max_elem();
                        let position = rect.center() + direction * (rect.width() * 0.5 / edge);
                        ui.painter().circle_filled(position, 4.0, YELLOW);
                    }
                    crate::uncensored::Visual::Orbit => {}
                }
                self.track_menu(&cover, track);
                ui.add_space(14.0);
                ui.label(RichText::new(&track.title).size(28.0).strong());
                ui.label(
                    RichText::new(track.artist())
                        .size(18.0)
                        .color(Color32::from_gray(225)),
                );
                ui.add_space(14.0);
                if s.track
                    .as_ref()
                    .is_some_and(|current| current.id == track.id)
                {
                    let width = ui.available_width().min(480.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, 24.0),
                        Layout::top_down(Align::Center),
                        |ui| self.progress(ui, s),
                    );
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    ui.add_space(((ui.available_width() - 236.0) * 0.5).max(0.0));
                    self.track_like(ui, s, track);
                    if control(ui, ControlIcon::Previous, "Предыдущий трек", false).clicked()
                    {
                        self.send("previous", json!({}));
                    }
                    let active = s.track.as_ref().is_some_and(|t| t.id == track.id);
                    if control(
                        ui,
                        if active && s.playing {
                            ControlIcon::Pause
                        } else {
                            ControlIcon::Play
                        },
                        if active && s.playing {
                            "Пауза"
                        } else {
                            "Слушать"
                        },
                        true,
                    )
                    .clicked()
                    {
                        self.send(
                            if active {
                                if s.playing { "pause" } else { "play" }
                            } else {
                                "play_track"
                            },
                            json!({"track_id":track.id}),
                        );
                    }
                    if control(ui, ControlIcon::Next, "Следующий трек", false).clicked()
                    {
                        self.send("next", json!({}));
                    }
                    self.more_menu(ui, track);
                });
                if !self.status.is_empty() {
                    ui.small(&self.status);
                } else if !s.error.is_empty() {
                    ui.small(&s.error);
                } else if self.busy() || s.loading {
                    ui.small("Загрузка…");
                }
            });
        });
    }

    fn playlist_create_dialog(&mut self, ctx: &Context) {
        if !self.playlist_dialog {
            return;
        }
        let busy = self
            .pending
            .iter()
            .any(|(name, _)| name == "playlist_create");
        egui::Modal::new(egui::Id::new("create-playlist-modal")).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 64.0).clamp(240.0, 360.0));
            ui.heading("Новый плейлист");
            ui.add_space(16.0);
            ui.label("Название");
            ui.add_sized(
                [ui.available_width(), 36.0],
                TextEdit::singleline(&mut self.playlist_title)
                    .hint_text("Например, В дороге")
                    .char_limit(100)
                    .margin(egui::vec2(10.0, 8.0)),
            );
            ui.add_space(12.0);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        !busy && !self.playlist_title.trim().is_empty(),
                        primary(if busy {
                            "Создаём…"
                        } else if self.create_track.is_some() {
                            "Создать и добавить трек"
                        } else {
                            "Создать"
                        }),
                    )
                    .clicked()
                {
                    self.send(
                        "playlist_create",
                        json!({"title":self.playlist_title.trim()}),
                    );
                }
                if ui.button("Отмена").clicked() {
                    self.playlist_dialog = false;
                }
            });
        });
    }

    fn progress(&mut self, ui: &mut egui::Ui, s: &Snapshot) {
        if s.loading || self.seek.is_some_and(|(id, _)| id != s.playback_id) {
            self.seek = None;
        }
        if s.loading
            || self.seek_target.is_some_and(|(id, _)| id != s.playback_id)
            || !self.pending.iter().any(|(name, _)| name == "seek")
        {
            self.seek_target = None;
        }
        ui.horizontal(|ui| {
            let width = ui.available_width();
            let gap = ui.spacing().item_spacing.x;
            let position = self
                .seek
                .or(self.seek_target)
                .map_or(s.position, |(_, seconds)| seconds);
            time_label(ui, position);
            ui.spacing_mut().slider_width = (width - 2.0 * (TIME_LABEL_WIDTH + gap)).max(1.0);
            let mut target = position.clamp(0.0, s.duration);
            let slider = ui
                .push_id(("playback-progress", s.playback_id), |ui| {
                    ui.add_enabled(
                        s.duration > 0.0 && !s.loading,
                        Slider::new(&mut target, 0.0..=s.duration).show_value(false),
                    )
                })
                .inner;
            if slider.dragged() {
                self.seek = Some((s.playback_id, target));
            }
            if (slider.drag_stopped() && self.seek.is_some())
                || (slider.changed() && !slider.dragged())
            {
                self.send(
                    "seek",
                    json!({"seconds":target, "playback_id":s.playback_id}),
                );
                self.seek_target = Some((s.playback_id, target));
                self.seek = None;
            }
            time_label(ui, s.duration);
        });
    }

    fn transport(&mut self, ui: &mut egui::Ui, s: &Snapshot) {
        self.progress(ui, s);
        if self.mini || ui.available_width() < 860.0 {
            let width = ui.available_width();
            let row_layout = Layout::left_to_right(Align::Center);
            ui.allocate_ui_with_layout(egui::vec2(width, 42.0), row_layout, |ui| {
                let volume_width = (width * 0.12).clamp(28.0, 64.0);
                let gap = ui.spacing().item_spacing.x;
                let info_width =
                    width - volume_width - VOLUME_LABEL_WIDTH - CONTROL_SIZE - 3.0 * gap;
                self.track_info(ui, s, info_width);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    self.volume(ui, s, volume_width);
                    self.likes(ui, s, true);
                });
            });
            let gap = 4.0;
            let controls_width = PLAY_CONTROL_SIZE + 6.0 * (CONTROL_SIZE + gap);
            ui.allocate_ui_with_layout(egui::vec2(width, PLAY_CONTROL_SIZE), row_layout, |ui| {
                ui.spacing_mut().item_spacing.x = gap;
                ui.add_space(((width - controls_width) / 2.0).max(0.0));
                self.playback_buttons(ui, s);
                self.mode_buttons(ui, s);
            });
            return;
        }

        let width = ui.available_width();
        let (row, _) = ui.allocate_exact_size(egui::vec2(width, 48.0), egui::Sense::hover());
        let mut left = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(egui::Rect::from_min_max(
                    row.min,
                    egui::pos2(row.center().x - 86.0, row.bottom()),
                ))
                .layout(Layout::left_to_right(Align::Center)),
        );
        self.track_info(&mut left, s, (row.width() * 0.23).min(260.0));
        self.likes(&mut left, s, false);

        let center = egui::Rect::from_center_size(row.center(), egui::vec2(130.0, 48.0));
        let mut controls = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(center)
                .layout(Layout::left_to_right(Align::Center)),
        );
        controls.spacing_mut().item_spacing.x = 6.0;
        self.playback_buttons(&mut controls, s);

        let mut right = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(egui::Rect::from_min_max(
                    egui::pos2(row.center().x + 80.0, row.top()),
                    row.max,
                ))
                .layout(Layout::right_to_left(Align::Center)),
        );
        self.volume(&mut right, s, 90.0);
        right.add_space(10.0);
        right.with_layout(Layout::left_to_right(Align::Center), |ui| {
            self.mode_buttons(ui, s)
        });
    }

    fn track_info(&mut self, ui: &mut egui::Ui, s: &Snapshot, width: f32) {
        let cover = self
            .covers
            .draw(ui, s.track.as_ref().and_then(Track::cover), 42.0);
        if let Some(track) = &s.track {
            if cover.clicked() {
                self.open_track_view(ui.ctx(), track);
            }
            self.track_menu(&cover, track);
        }
        let title = s
            .track
            .as_ref()
            .map_or("Выберите трек", |track| track.title.as_str());
        let subtitle = s.track.as_ref().map_or_else(
            || "Поиск или Моя волна".to_owned(),
            |track| {
                if s.wave {
                    format!("{}  ·  Моя волна", track.artist())
                } else {
                    track.artist()
                }
            },
        );
        ui.allocate_ui_with_layout(
            egui::vec2((width - 52.0).max(60.0), 42.0),
            Layout::top_down(Align::Min).with_main_align(Align::Center),
            |ui| {
                ui.set_width((width - 52.0).max(60.0));
                ui.spacing_mut().item_spacing.y = 2.0;
                let title = ui.add(
                    egui::Label::new(RichText::new(title).strong())
                        .truncate()
                        .sense(egui::Sense::click()),
                );
                if let Some(track) = &s.track {
                    if title.clicked() {
                        self.open_track_view(ui.ctx(), track);
                    }
                    self.track_menu(&title, track);
                }
                let artist = s
                    .track
                    .as_ref()
                    .and_then(|track| track.artists.iter().find(|artist| artist.id > 0))
                    .cloned();
                let subtitle = ui.add(
                    egui::Label::new(
                        RichText::new(subtitle)
                            .size(12.0)
                            .color(Color32::from_gray(161)),
                    )
                    .truncate()
                    .sense(egui::Sense::click()),
                );
                if let Some(artist) = artist
                    && subtitle.on_hover_text("Об исполнителе").clicked()
                {
                    self.open_artist(artist.id, &artist.name);
                }
            },
        );
    }

    fn likes(&mut self, ui: &mut egui::Ui, s: &Snapshot, _reversed: bool) {
        if let Some(track) = &s.track {
            self.track_like(ui, s, track);
        }
    }

    fn playback_buttons(&mut self, ui: &mut egui::Ui, s: &Snapshot) {
        if control(ui, ControlIcon::Previous, "Предыдущий трек", false).clicked() {
            self.send("previous", json!({}));
        }
        let (icon, label, action) = if s.playing {
            (ControlIcon::Pause, "Пауза", "pause")
        } else {
            (ControlIcon::Play, "Воспроизвести", "play")
        };
        if control(ui, icon, label, true).clicked() {
            self.send(action, json!({}));
        }
        if control(ui, ControlIcon::Next, "Следующий трек", false).clicked() {
            self.send("next", json!({}));
        }
    }

    fn mode_buttons(&mut self, ui: &mut egui::Ui, s: &Snapshot) {
        if s.wave {
            ui.add_enabled_ui(false, |ui| {
                control(
                    ui,
                    ControlIcon::Shuffle,
                    "Порядок треков задаёт Моя волна",
                    false,
                )
                .on_disabled_hover_text("Порядок треков задаёт Моя волна");
            });
        } else if control(
            ui,
            ControlIcon::Shuffle,
            if s.shuffle {
                "Перемешивание включено"
            } else {
                "Перемешивание выключено"
            },
            s.shuffle,
        )
        .clicked()
        {
            self.send("shuffle", json!({"enabled":!s.shuffle}));
        }
        let (repeat, next) = match s.repeat.as_str() {
            "track" => ("Повтор одного трека", "off"),
            "queue" => ("Повтор очереди", "track"),
            _ => ("Повтор выключен", "queue"),
        };
        if control(
            ui,
            ControlIcon::Repeat(s.repeat == "track"),
            repeat,
            s.repeat != "off",
        )
        .clicked()
        {
            self.send("repeat", json!({"mode":next}));
        }
        let (mini_icon, mini_label) = if self.mini {
            (ControlIcon::Expand, "Развернуть плеер")
        } else {
            (ControlIcon::Mini, "Открыть мини-плеер")
        };
        if control(ui, mini_icon, mini_label, self.mini).clicked() {
            self.mini = !self.mini;
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::MinInnerSize(if self.mini {
                    egui::vec2(560.0, 210.0)
                } else {
                    egui::vec2(560.0, 480.0)
                }));
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::InnerSize(if self.mini {
                    egui::vec2(560.0, 210.0)
                } else {
                    egui::vec2(1060.0, 710.0)
                }));
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::WindowLevel(if self.mini {
                    egui::WindowLevel::AlwaysOnTop
                } else {
                    egui::WindowLevel::Normal
                }));
        }
        if control(
            ui,
            ControlIcon::Equalizer,
            "Эквалайзер",
            self.equalizer_open || s.equalizer.enabled,
        )
        .clicked()
        {
            self.equalizer_open = !self.equalizer_open;
            self.eq_dragging = false;
        }
    }

    fn volume(&mut self, ui: &mut egui::Ui, s: &Snapshot, width: f32) {
        let current = self.volume_target.unwrap_or(s.volume);
        let mut volume_db = volume_to_db(current);
        ui.spacing_mut().slider_width = width;
        if ui
            .add(Slider::new(&mut volume_db, MIN_VOLUME_DB..=0.0).show_value(false))
            .changed()
        {
            self.volume_target = Some(db_to_volume(volume_db));
        }
        let percent = volume_percent(volume_db);
        ui.add_sized(
            [VOLUME_LABEL_WIDTH, 18.0],
            egui::Label::new(
                RichText::new(format!("{percent:3}%"))
                    .monospace()
                    .size(11.0)
                    .color(Color32::from_gray(162)),
            )
            .truncate(),
        )
        .on_hover_text(format!("Громкость: {percent}% ({volume_db:.0} дБ)"));
    }

    fn equalizer_window(&mut self, ctx: &Context, current: EqualizerSettings) {
        if !self.equalizer_open {
            return;
        }
        let pending = self.pending.iter().any(|(name, _)| name == "equalizer");
        if !self.eq_dragging && !pending {
            self.eq_draft = current;
        }
        let mut open = self.equalizer_open;
        let mut commit = false;
        let mut dragging = false;
        let screen = ctx.content_rect();
        let bottom = if self.mini || screen.height() < 360.0 {
            5.0
        } else {
            108.0
        };
        let width = (screen.width() - 24.0).clamp(1.0, 310.0);
        egui::Window::new("Эквалайзер")
            .open(&mut open)
            .auto_sized()
            .default_width(width)
            .collapsible(false)
            .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -bottom))
            .show(ctx, |ui| {
                ScrollArea::both()
                    .max_width(width)
                    .max_height((screen.height() - bottom - 50.0).max(1.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            commit |= ui.checkbox(&mut self.eq_draft.enabled, "Включён").changed();
                            let preset_name = PRESETS
                                .iter()
                                .find(|(_, gains)| *gains == self.eq_draft.gains)
                                .map_or("Вручную", |(name, _)| *name);
                            egui::ComboBox::from_id_salt("equalizer_preset")
                                .selected_text(preset_name)
                                .width(132.0)
                                .show_ui(ui, |ui| {
                                    for (name, gains) in PRESETS {
                                        if ui
                                            .selectable_label(gains == self.eq_draft.gains, name)
                                            .clicked()
                                        {
                                            self.eq_draft.gains = gains;
                                            self.eq_draft.enabled = true;
                                            commit = true;
                                        }
                                    }
                                });
                        });
                        ui.separator();
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = 9.0;
                            for (index, (hz, gain)) in
                                FREQUENCIES.iter().zip(&mut self.eq_draft.gains).enumerate()
                            {
                                ui.push_id(index, |ui| {
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(51.0, 0.0),
                                        Layout::top_down(Align::Center),
                                        |ui| {
                                            ui.set_width(51.0);
                                            ui.spacing_mut().slider_width =
                                                if self.mini { 68.0 } else { 114.0 };
                                            ui.add_sized(
                                                [48.0, 20.0],
                                                egui::Label::new(
                                                    RichText::new(format!("{gain:+} дБ"))
                                                        .monospace()
                                                        .size(12.0),
                                                ),
                                            );
                                            let slider = ui.add(
                                                Slider::new(gain, -12..=12)
                                                    .vertical()
                                                    .show_value(false),
                                            );
                                            dragging |= slider.dragged();
                                            if slider.drag_stopped()
                                                || (slider.changed() && !slider.dragged())
                                            {
                                                self.eq_draft.enabled = true;
                                                commit = true;
                                            }
                                            ui.small(if *hz >= 1000.0 {
                                                format!("{} кГц", *hz as u32 / 1000)
                                            } else {
                                                format!("{} Гц", *hz as u32)
                                            });
                                        },
                                    );
                                });
                            }
                        });
                    });
            });
        self.equalizer_open = open;
        self.eq_dragging = dragging;
        if commit {
            let settings = self.eq_draft;
            self.send(
                "equalizer",
                json!({"enabled":settings.enabled,"gains":settings.gains}),
            );
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        App::update(self, ctx);
    }
}

impl App {
    pub(crate) fn update(&mut self, ctx: &Context) {
        self.update_player(ctx);
        #[cfg(windows)]
        self.update_prompt(ctx);
    }

    #[cfg(windows)]
    fn check_updates(&mut self, ctx: &Context, manual: bool) {
        self.updates = UpdateUi::Checking(update_job(ctx, crate::updater::check), manual);
    }

    #[cfg(windows)]
    fn update_prompt(&mut self, ctx: &Context) {
        use std::sync::mpsc::TryRecvError;
        match &self.updates {
            UpdateUi::Checking(rx, manual) => match rx.try_recv() {
                Ok(Ok(Some(update))) => self.updates = UpdateUi::Offer(update),
                Ok(Ok(None)) if *manual => {
                    self.updates = UpdateUi::Status("Установлена последняя версия".into());
                }
                Ok(Err(error)) if *manual => {
                    self.updates =
                        UpdateUi::Status(format!("Не удалось проверить обновления. {error}"));
                }
                Err(TryRecvError::Empty) => return,
                _ => self.updates = UpdateUi::Idle,
            },
            UpdateUi::Installing(update, rx) => match rx.try_recv() {
                Ok(Ok(())) => {
                    self.updates = UpdateUi::Idle;
                    self.quitting = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                    return;
                }
                Ok(Err(error)) => {
                    self.updates = UpdateUi::Failed(update.clone(), error.to_string());
                }
                Err(TryRecvError::Disconnected) => {
                    self.updates = UpdateUi::Failed(update.clone(), "Загрузка прервалась".into());
                }
                Err(TryRecvError::Empty) => {}
            },
            _ => {}
        }
        let (update, error, installing) = match &self.updates {
            UpdateUi::Offer(update) => (update.clone(), None, false),
            UpdateUi::Failed(update, error) => (update.clone(), Some(error.as_str()), false),
            UpdateUi::Installing(update, _) => (update.clone(), None, true),
            _ => return,
        };
        let mut apply = false;
        let mut later = false;
        let modal = egui::Modal::new(egui::Id::new("update-prompt")).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 32.0).clamp(200.0, 352.0));
            ui.heading(format!("Обновление {}", update.version));
            if installing {
                ui.label("Загрузка и проверка обновления…");
                return;
            }
            ui.label("Установить обновление и перезапустить плеер?");
            if let Some(error) = error {
                ui.label(format!("Не удалось установить обновление. {error}"));
            }
            ui.horizontal_wrapped(|ui| {
                apply = ui.add(primary("Обновить")).clicked();
                later = ui.button("Позже").clicked();
            });
        });
        if apply {
            let requested = update.clone();
            let rx = update_job(ctx, move || crate::updater::install(&requested));
            self.updates = UpdateUi::Installing(update, rx);
        } else if !installing && (later || modal.should_close()) {
            self.updates = UpdateUi::Status(format!("Доступна версия {}", update.version));
        }
    }

    fn update_player(&mut self, ctx: &Context) {
        #[cfg(windows)]
        {
            if self.tray.is_some()
                && !self.quitting
                && ctx.input(|i| i.viewport().close_requested())
            {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            }
        }
        #[cfg(target_os = "macos")]
        if self.tray.is_some() && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
        }
        self.poll();
        self.covers.poll(ctx);
        let snapshot = self.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        self.flush_volume(&snapshot);
        if ctx.input(|input| input.key_pressed(Key::F11)) {
            let fullscreen = ctx.input(|input| input.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!fullscreen));
        }
        let search_shortcut = ctx.input(|input| {
            input.events.iter().any(|event| {
                matches!(event, egui::Event::Key { key: Key::K, pressed: true, modifiers, .. }
                | egui::Event::Key { physical_key: Some(Key::K), pressed: true, modifiers, .. }
                if shortcut_modifier(*modifiers))
            })
        });
        if !self.mini && search_shortcut {
            if self.detail_track.is_some() {
                self.close_track_view(ctx);
            }
            self.navigate(Page::Search, snapshot.logged_in);
            self.focus_search = true;
        }
        self.shortcuts(ctx, &snapshot);
        self.text_focus = false;
        let zoom = ctx.input(|i| {
            if !shortcut_modifier(i.modifiers) {
                return None;
            }
            [Key::Equals, Key::Minus, Key::Num0]
                .into_iter()
                .find(|&key| i.key_pressed(key))
        });
        match zoom {
            Some(Key::Equals) => ctx.set_zoom_factor((ctx.zoom_factor() + 0.1).min(2.0)),
            Some(Key::Minus) => ctx.set_zoom_factor((ctx.zoom_factor() - 0.1).max(0.75)),
            Some(Key::Num0) => ctx.set_zoom_factor(1.0),
            _ => {}
        }
        if !self.pending.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if self.detail_track.is_some() {
            if ctx.input(|input| input.key_pressed(Key::Escape)) && !self.playlist_dialog {
                self.close_track_view(ctx);
            } else {
                let current = snapshot.track.as_ref();
                let current_id = current.map(|track| track.id);
                if self.detail_playback_id != current_id {
                    self.detail_playback_id = current_id;
                    if let Some(track) = current {
                        self.detail_track = Some(track.clone());
                    }
                }
                if let Some(track) = self.detail_track.clone() {
                    egui::CentralPanel::default()
                        .frame(Frame::new().fill(Color32::from_gray(14)))
                        .show(ctx, |ui| self.track_detail(ui, &snapshot, &track));
                    self.playlist_create_dialog(ctx);
                    return;
                }
            }
        }
        if self.mini {
            egui::CentralPanel::default()
                .frame(
                    Frame::new()
                        .fill(Color32::from_rgb(24, 24, 28))
                        .inner_margin(Margin::same(16)),
                )
                .show(ctx, |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    let controls_height = 18.0 + 42.0 + PLAY_CONTROL_SIZE + 16.0 + 3.0 * 8.0;
                    ui.add_space(((ui.available_height() - controls_height) / 2.0).max(0.0));
                    ScrollArea::both()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_min_width(288.0);
                            self.transport(ui, &snapshot);
                            self.transport_status(ui, &snapshot);
                        });
                });
            self.playlist_create_dialog(ctx);
            self.equalizer_window(ctx, snapshot.equalizer);
            return;
        }
        egui::TopBottomPanel::bottom("player")
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(24, 24, 28))
                    .inner_margin(Margin::symmetric(16, 9)),
            )
            .show(ctx, |ui| {
                self.transport(ui, &snapshot);
                self.transport_status(ui, &snapshot);
            });
        self.playlist_create_dialog(ctx);
        if self.detail_track.is_none() {
            self.nav(ctx, &snapshot);
        }
        let content_frame = if self.page == Page::Home {
            Frame::new().fill(ctx.style().visuals.panel_fill)
        } else {
            Frame::new().inner_margin(Margin::same(24))
        };
        egui::CentralPanel::default()
            .frame(content_frame)
            .show(ctx, |ui| match self.page {
                Page::Home => {
                    ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            self.wave_home(ui, &snapshot);
                            Frame::new()
                                .inner_margin(Margin::symmetric(24, 12))
                                .show(ui, |ui| self.recommendation_cards(ui, &snapshot));
                        });
                }
                Page::Search => self.search_page(ui, &snapshot),
                Page::Library => {
                    ui.heading("Любимое");

                    if snapshot.logged_in {
                        if ui.button("Обновить").clicked() {
                            self.send("library", json!({}));
                        }
                        if self.pending.iter().any(|(name, _)| name == "library")
                            && self.library.is_empty()
                        {
                            ui.small("Загрузка любимых треков…");
                        } else if self.library.is_empty() && self.status.is_empty() {
                            ui.small("Пока нет любимых треков");
                        } else {
                            ui.small(format!("Треков: {}", self.library.len()));
                        }
                        let library = std::mem::take(&mut self.library);
                        self.rows(ui, &library, None, false);
                        self.library = library;
                    } else {
                        ui.label("Войдите, чтобы увидеть любимые треки.");
                        if ui.add(primary("Войти в аккаунт")).clicked() {
                            self.navigate(Page::Settings, false);
                        }
                    }
                }
                Page::Playlists => {
                    if let Some(playlist) = self.opened_playlist.clone() {
                        self.playlist_page(ui, &snapshot, &playlist);
                    } else if snapshot.logged_in {
                        ui.heading("Плейлисты");
                        if ui.button("Обновить").clicked() {
                            self.send("playlists", json!({}));
                        }
                        let loading = self.pending.iter().any(|(name, _)| name == "playlists");
                        if loading {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.small("Загружаем плейлисты…");
                            });
                        }
                        if self.playlists.is_empty() {
                            if !loading {
                                ui.label("Плейлисты не найдены. Нажмите «Обновить».");
                            }
                        } else {
                            let playlists = self.playlists.clone();
                            for playlist in &playlists {
                                ui.horizontal(|ui| {
                                    self.covers.draw(ui, playlist.cover_uri.as_deref(), 40.0);
                                    ui.vertical(|ui| {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(&playlist.title)
                                                        .strong()
                                                        .color(Color32::WHITE),
                                                )
                                                .frame(false),
                                            )
                                            .on_hover_text("Открыть плейлист")
                                            .clicked()
                                        {
                                            self.open_playlist(playlist);
                                        }
                                        ui.label(
                                            RichText::new(format!(
                                                "{} • {} треков",
                                                playlist.owner, playlist.track_count
                                            ))
                                            .size(12.0)
                                            .color(Color32::from_gray(163)),
                                        );
                                    });
                                    if ui
                                        .button("Треки")
                                        .on_hover_text("Посмотреть треки плейлиста")
                                        .clicked()
                                    {
                                        self.open_playlist(playlist);
                                    }
                                    if ui
                                        .button("Воспроизвести")
                                        .on_hover_text("Воспроизвести плейлист")
                                        .clicked()
                                    {
                                        self.send(
                                            "play_playlist",
                                            json!({"playlist_id":playlist.id}),
                                        );
                                    }
                                });
                            }
                        }
                    } else {
                        ui.label("Войдите, чтобы увидеть плейлисты.");
                        if ui.add(primary("Войти в аккаунт")).clicked() {
                            self.navigate(Page::Settings, false);
                        }
                    }
                }
                Page::Artist => self.artist_page(ui, &snapshot),
                Page::Queue => {
                    ui.heading("Очередь");
                    if snapshot.queue.is_empty() {
                        ui.label("Очередь пуста. Добавьте трек из поиска");
                    }
                    self.rows(ui, &snapshot.queue, snapshot.index, true);
                }
                Page::Settings => {
                    self.settings(ui, &snapshot);
                }
            });
        self.equalizer_window(ctx, snapshot.equalizer);
    }

    fn transport_status(&self, ui: &mut egui::Ui, snapshot: &Snapshot) {
        let hint = if !self.status.is_empty() {
            &self.status
        } else if !snapshot.error.is_empty() {
            &snapshot.error
        } else if snapshot.loading {
            "Загрузка трека…"
        } else if self.busy() {
            "Загрузка…"
        } else {
            ""
        };
        if hint.is_empty() {
            return;
        }
        ui.add_sized(
            [ui.available_width(), 16.0],
            egui::Label::new(RichText::new(hint).size(11.0).color(MUTED)).truncate(),
        );
    }
}

#[cfg(windows)]
fn update_job<T: Send + 'static>(
    ctx: &Context,
    job: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> Receiver<anyhow::Result<T>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = tx.send(job());
        ctx.request_repaint();
    });
    rx
}

fn shortcut_command(
    ctrl: bool,
    shift: bool,
    key: Option<Key>,
    s: &Snapshot,
) -> Option<(&'static str, Value)> {
    match key? {
        Key::ArrowRight if ctrl && shift => seek_command(s, 10.0),
        Key::ArrowLeft if ctrl && shift => seek_command(s, -10.0),
        Key::ArrowRight if ctrl => Some(("next", json!({}))),
        Key::ArrowLeft if ctrl => Some(("previous", json!({}))),
        Key::ArrowUp if ctrl => Some(("volume", json!({"value":(s.volume + 0.05).min(1.0)}))),
        Key::ArrowDown if ctrl => Some(("volume", json!({"value":(s.volume - 0.05).max(0.0)}))),
        Key::Space if !ctrl => Some((if s.playing { "pause" } else { "play" }, json!({}))),
        _ => None,
    }
}

fn seek_command(s: &Snapshot, delta: f64) -> Option<(&'static str, Value)> {
    if s.duration <= 0.0 || s.loading {
        return None;
    }
    let seconds = (s.position + delta).clamp(0.0, s.duration);
    Some((
        "seek",
        json!({"seconds":seconds, "playback_id":s.playback_id}),
    ))
}

fn volume_to_db(linear: f32) -> f32 {
    (20.0_f32 * linear.max(0.0001).log10()).clamp(MIN_VOLUME_DB, 0.0)
}

fn db_to_volume(db: f32) -> f32 {
    if db <= MIN_VOLUME_DB {
        0.0
    } else {
        10.0_f32.powf(db / 20.0).clamp(0.0, 1.0)
    }
}

fn volume_percent(db: f32) -> i32 {
    (((db - MIN_VOLUME_DB) / -MIN_VOLUME_DB) * 100.0).round() as i32
}

fn tracks_from(value: Value) -> Result<Vec<Track>, String> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    serde_json::from_value(value).map_err(|error| format!("Не удалось прочитать треки: {error}"))
}

fn playlists_from(value: Value) -> Result<Vec<Playlist>, String> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    serde_json::from_value(value)
        .map_err(|error| format!("Не удалось прочитать плейлисты: {error}"))
}

fn nav_item(ui: &mut egui::Ui, label: &str, icon: Option<Page>, active: bool) -> bool {
    let color = if active {
        Color32::WHITE
    } else if icon.is_some() {
        Color32::from_gray(213)
    } else {
        Color32::from_gray(170)
    };
    let response = ui
        .scope(|ui| {
            ui.spacing_mut().button_padding.x = if icon.is_some() { 32.0 } else { 12.0 };
            let visuals = ui.visuals_mut();
            visuals.selection.bg_fill = Color32::from_rgb(43, 42, 41);
            visuals.selection.stroke = egui::Stroke::NONE;
            visuals.widgets.hovered.weak_bg_fill = Color32::from_gray(42);
            ui.add_sized(
                [ui.available_width(), 36.0],
                egui::Button::new(
                    RichText::new(label)
                        .size(if icon.is_some() { 15.0 } else { 13.0 })
                        .color(color),
                )
                .selected(active)
                .frame_when_inactive(active)
                .corner_radius(8)
                .right_text("")
                .truncate(),
            )
        })
        .inner;
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect.shrink(1.0),
            8,
            egui::Stroke::new(1.5_f32, Color32::from_gray(194)),
            egui::StrokeKind::Inside,
        );
    }
    if let Some(icon) = icon {
        let origin = egui::pos2(response.rect.left() + 16.0, response.rect.center().y);
        let point = |x, y| origin + egui::vec2(x, y);
        let painter = ui.painter();
        let stroke = egui::Stroke::new(1.5_f32, if active { YELLOW } else { color });
        let line = |points: &[(f32, f32)]| {
            painter.add(egui::Shape::line(
                points.iter().map(|&(x, y)| point(x, y)).collect(),
                stroke,
            ));
        };
        match icon {
            Page::Home => line(&[
                (-6.0, -1.0),
                (0.0, -6.0),
                (6.0, -1.0),
                (5.0, -1.0),
                (5.0, 5.0),
                (-5.0, 5.0),
                (-5.0, -1.0),
            ]),
            Page::Search => {
                painter.circle_stroke(point(-1.0, -1.0), 4.0, stroke);
                line(&[(2.0, 2.0), (6.0, 6.0)]);
            }
            Page::Library => line(&[
                (0.0, 5.0),
                (-6.0, -1.0),
                (-5.0, -4.0),
                (-2.0, -5.0),
                (0.0, -3.0),
                (2.0, -5.0),
                (5.0, -4.0),
                (6.0, -1.0),
                (0.0, 5.0),
            ]),
            Page::Queue => {
                for y in [-4.0, 0.0, 4.0] {
                    line(&[(-6.0, y), (6.0, y)]);
                }
            }
            Page::Playlists => {
                line(&[(-6.0, -4.0), (1.0, -4.0)]);
                line(&[(-6.0, 0.0), (-1.0, 0.0)]);
                line(&[(3.0, 3.0), (3.0, -3.0), (6.0, -4.0)]);
                painter.circle_filled(point(1.5, 4.0), 2.0, stroke.color);
            }
            Page::Artist => {
                painter.circle_stroke(point(0.0, -3.0), 3.0, stroke);
                line(&[(-5.5, 6.0), (-3.0, 2.0), (3.0, 2.0), (5.5, 6.0)]);
            }
            Page::Settings => {
                for (y, x) in [(-4.0, 2.0), (3.0, -2.0)] {
                    line(&[(-6.0, y), (x - 2.0, y)]);
                    line(&[(x + 2.0, y), (6.0, y)]);
                    painter.circle_stroke(point(x, y), 2.0, stroke);
                }
            }
        }
    }
    response.clicked()
}

fn wave_mood_name(id: Option<&str>) -> Option<&'static str> {
    let id = id?;
    WAVE_MOODS
        .iter()
        .flat_map(|(_, moods)| *moods)
        .find_map(|&(key, label)| (key == id).then_some(label))
}

fn mood_row(ui: &mut egui::Ui, label: &str, selected: bool) -> bool {
    let response = ui
        .scope(|ui| {
            ui.spacing_mut().button_padding.x = 8.0;
            ui.visuals_mut().selection.bg_fill = Color32::from_rgb(43, 42, 41);
            ui.visuals_mut().selection.stroke = egui::Stroke::NONE;
            ui.add_sized(
                [ui.available_width(), 32.0],
                egui::Button::new(RichText::new(label).size(14.0).color(if selected {
                    YELLOW
                } else {
                    Color32::from_gray(219)
                }))
                .selected(selected)
                .frame_when_inactive(false)
                .right_text("")
                .truncate(),
            )
        })
        .inner;
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect.shrink(1.0),
            8,
            egui::Stroke::new(1.0_f32, MUTED),
            egui::StrokeKind::Inside,
        );
    }
    response.clicked()
}

fn primary(label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).color(Color32::from_gray(22)).strong())
        .fill(YELLOW)
        .corner_radius(8)
}

fn icon_button(symbol: &str, active: bool) -> egui::Button<'_> {
    let color = if active {
        Color32::from_rgb(31, 27, 16)
    } else {
        Color32::from_gray(231)
    };
    let mut button = egui::Button::new(RichText::new(symbol).size(15.0).color(color))
        .min_size(egui::vec2(32.0, 32.0))
        .corner_radius(8);
    if active {
        button = button.fill(YELLOW);
    }
    button
}

#[derive(Clone, Copy)]
enum ControlIcon {
    Play,
    Pause,
    Previous,
    Next,
    Shuffle,
    Repeat(bool),
    Mini,
    Expand,
    Equalizer,
    Like,
    More,
    Collapse,
}

const TIME_LABEL_WIDTH: f32 = 40.0;
const VOLUME_LABEL_WIDTH: f32 = 40.0;
const CONTROL_SIZE: f32 = 36.0;
const PLAY_CONTROL_SIZE: f32 = 44.0;

fn time_label(ui: &mut egui::Ui, seconds: f64) {
    ui.add_sized(
        [TIME_LABEL_WIDTH, 18.0],
        egui::Label::new(
            RichText::new(time(seconds))
                .monospace()
                .size(11.0)
                .color(Color32::from_gray(162)),
        )
        .truncate(),
    );
}

fn control(ui: &mut egui::Ui, icon: ControlIcon, label: &str, active: bool) -> egui::Response {
    let primary = matches!(icon, ControlIcon::Play | ControlIcon::Pause);
    let side = if primary {
        PLAY_CONTROL_SIZE
    } else {
        CONTROL_SIZE
    };
    let response = ui.add_sized(egui::Vec2::splat(side), egui::Button::new("").frame(false));
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
    });
    let center = response.rect.center();
    let painter = ui.painter();
    let muted = !ui.is_enabled();
    let ink = if muted {
        Color32::from_gray(102)
    } else if primary {
        Color32::from_rgb(34, 28, 11)
    } else if active {
        YELLOW
    } else {
        Color32::from_gray(224)
    };
    let fill = if primary {
        if response.hovered() {
            Color32::from_rgb(255, 232, 117)
        } else {
            YELLOW
        }
    } else if response.hovered() || response.is_pointer_button_down_on() {
        Color32::from_rgb(56, 54, 65)
    } else if active {
        Color32::from_rgb(62, 54, 35)
    } else {
        Color32::TRANSPARENT
    };
    if fill != Color32::TRANSPARENT {
        painter.circle_filled(center, side * 0.5, fill);
    }
    if response.has_focus() {
        painter.circle_stroke(center, side * 0.5 - 1.0, egui::Stroke::new(1.0_f32, ink));
    }
    paint_control(painter, center, ink, icon);
    response.on_hover_text(label)
}

fn paint_control(painter: &egui::Painter, center: egui::Pos2, color: Color32, icon: ControlIcon) {
    let p = |x, y| center + egui::vec2(x, y);
    let stroke = egui::Stroke::new(1.65_f32, color);
    let line = |points: &[(f32, f32)]| {
        painter.add(egui::Shape::line(
            points.iter().map(|&(x, y)| p(x, y)).collect(),
            stroke,
        ));
    };
    let rect = |x1, y1, x2, y2, radius| {
        painter.rect_filled(
            egui::Rect::from_min_max(p(x1, y1), p(x2, y2)),
            radius,
            color,
        );
    };
    let triangle = |points: [(f32, f32); 3]| {
        painter.add(egui::Shape::convex_polygon(
            points.into_iter().map(|(x, y)| p(x, y)).collect(),
            color,
            egui::Stroke::NONE,
        ));
    };
    match icon {
        ControlIcon::Collapse => line(&[(-7.0, -3.0), (0.0, 4.0), (7.0, -3.0)]),
        ControlIcon::More => {
            for x in [-5.5, 0.0, 5.5] {
                painter.circle_filled(p(x, 0.0), 1.6, color);
            }
        }
        ControlIcon::Play => triangle([(-5.0, -8.0), (8.0, 0.0), (-5.0, 8.0)]),
        ControlIcon::Pause => {
            rect(-6.0, -8.0, -2.0, 8.0, 1);
            rect(2.0, -8.0, 6.0, 8.0, 1);
        }
        ControlIcon::Previous => {
            triangle([(6.0, -6.5), (-4.0, 0.0), (6.0, 6.5)]);
            rect(-7.0, -6.5, -5.0, 6.5, 1);
        }
        ControlIcon::Next => {
            triangle([(-6.0, -6.5), (4.0, 0.0), (-6.0, 6.5)]);
            rect(5.0, -6.5, 7.0, 6.5, 1);
        }
        ControlIcon::Shuffle => {
            line(&[(-8.0, -5.0), (-4.5, -5.0), (4.0, 5.0), (8.0, 5.0)]);
            line(&[(5.0, 2.0), (8.0, 5.0), (5.0, 8.0)]);
            line(&[(-8.0, 5.0), (-4.5, 5.0), (-2.5, 2.5)]);
            line(&[(1.0, -1.5), (4.0, -5.0), (8.0, -5.0)]);
            line(&[(5.0, -8.0), (8.0, -5.0), (5.0, -2.0)]);
        }
        ControlIcon::Repeat(one) => {
            line(&[(-8.0, -0.5), (-8.0, -4.0), (-6.0, -6.0), (8.0, -6.0)]);
            line(&[(5.0, -9.0), (8.0, -6.0), (5.0, -3.0)]);
            line(&[(8.0, 0.5), (8.0, 4.0), (6.0, 6.0), (-8.0, 6.0)]);
            line(&[(-5.0, 3.0), (-8.0, 6.0), (-5.0, 9.0)]);
            if one {
                line(&[(-1.4, -0.9), (0.6, -2.0), (0.6, 2.7)]);
            }
        }
        ControlIcon::Mini => {
            line(&[(-8.0, 2.0), (-8.0, -6.0), (8.0, -6.0), (8.0, -2.0)]);
            line(&[(-8.0, 3.0), (-2.0, 3.0)]);
            rect(-0.5, 0.0, 9.0, 6.0, 1);
        }
        ControlIcon::Expand => {
            line(&[(-8.0, -2.5), (-8.0, -7.0), (-3.5, -7.0)]);
            line(&[(3.5, -7.0), (8.0, -7.0), (8.0, -2.5)]);
            line(&[(8.0, 2.5), (8.0, 7.0), (3.5, 7.0)]);
            line(&[(-3.5, 7.0), (-8.0, 7.0), (-8.0, 2.5)]);
        }
        ControlIcon::Equalizer => {
            for (x, y) in [(-6.0, 1.0), (0.0, -3.0), (6.0, 3.0)] {
                line(&[(x, -7.5), (x, y - 1.9)]);
                line(&[(x, y + 1.9), (x, 7.5)]);
                painter.circle_stroke(p(x, y), 1.8, stroke);
            }
        }
        ControlIcon::Like => {
            line(&[
                (0.0, 7.0),
                (-6.9, 0.5),
                (-8.0, -2.1),
                (-7.0, -5.0),
                (-4.8, -6.4),
                (-2.6, -6.0),
                (0.0, -3.9),
                (2.6, -6.0),
                (4.8, -6.4),
                (7.0, -5.0),
                (8.0, -2.1),
                (6.9, 0.5),
                (0.0, 7.0),
            ]);
        }
    }
}

fn draw_wave(ui: &egui::Ui, rect: egui::Rect, playing: bool, player_offset: f32) {
    let painter = ui.painter().with_clip_rect(rect);
    let t = if playing {
        ui.input(|i| i.time) as f32 * 0.22
    } else {
        0.0
    };
    let fade = (rect.height() * 0.16).max(1.0);
    for (offset, color, scale) in [
        (
            egui::vec2(-0.12, 0.02),
            Color32::from_rgb(205, 155, 0),
            0.48,
        ),
        (
            egui::vec2(0.17, -0.08),
            Color32::from_rgb(155, 15, 118),
            0.40,
        ),
        (egui::vec2(0.04, 0.08), Color32::from_rgb(232, 190, 0), 0.30),
    ] {
        let center = rect.center()
            + egui::vec2(
                (offset.x + 0.035 * t.sin()) * rect.width() + player_offset,
                (offset.y + 0.035 * t.cos()) * rect.height(),
            );
        let radius = egui::vec2(rect.width() * scale, rect.height() * scale * 1.3);
        let mut mesh = egui::Mesh::default();
        for ring in 0..=12 {
            let r = ring as f32 / 12.0;
            let strength = (1.0 - r * r).max(0.0).powi(2) * 145.0;
            for step in 0..48 {
                let angle = step as f32 * std::f32::consts::TAU / 48.0;
                let wobble = 1.0 + 0.1 * (angle * 3.0 + t).sin();
                let pos = center
                    + egui::vec2(
                        angle.cos() * radius.x * r * wobble,
                        angle.sin() * radius.y * r * wobble,
                    );
                let y = ((pos.y - rect.top()).min(rect.bottom() - pos.y) / fade).clamp(0.0, 1.0);
                let edge = y * y * (3.0 - 2.0 * y);
                mesh.colored_vertex(
                    pos,
                    Color32::from_rgba_unmultiplied(
                        color.r(),
                        color.g(),
                        color.b(),
                        (strength * edge) as u8,
                    ),
                );
            }
        }
        for ring in 0..12u32 {
            for step in 0..48u32 {
                let a = ring * 48 + step;
                let b = ring * 48 + (step + 1) % 48;
                mesh.add_triangle(a, b, a + 48);
                mesh.add_triangle(b, b + 48, a + 48);
            }
        }
        painter.add(egui::Shape::mesh(mesh));
    }
    if playing {
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }
}

fn card() -> Frame {
    Frame::new()
        .fill(SURFACE)
        .stroke(egui::Stroke::new(1.0_f32, Color32::from_gray(42)))
        .corner_radius(12)
        .inner_margin(Margin::same(16))
}

fn time(seconds: f64) -> String {
    let seconds = seconds as u64;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_label_matches_the_handle() {
        assert_eq!(volume_percent(MIN_VOLUME_DB), 0, "левый край — 0 %");
        assert_eq!(volume_percent(-45.0), 25, "четверть хода — 25 %");
        assert_eq!(volume_percent(0.0), 100, "правый край — 100 %");
    }

    #[test]
    fn left_edge_is_silence() {
        assert_eq!(db_to_volume(MIN_VOLUME_DB), 0.0);
        assert_eq!(db_to_volume(0.0), 1.0);
        assert!(db_to_volume(-59.0) > 0.0, "чуть правее края звук уже есть");
    }

    #[test]
    fn volume_round_trip_keeps_the_handle_in_place() {
        for db in [-60.0, -45.0, -30.0, -12.0, -2.5, 0.0] {
            let applied = db_to_volume(db);
            assert!((volume_to_db(applied) - db).abs() < 0.01, "{db}");
        }
        assert!((volume_percent(volume_to_db(0.75)) - 96).abs() <= 1);
    }

    fn snapshot(position: f64, duration: f64) -> Snapshot {
        Snapshot {
            position,
            duration,
            volume: 0.5,
            ..Snapshot::default()
        }
    }

    #[test]
    fn shortcuts_map_to_player_commands() {
        let state = snapshot(50.0, 100.0);

        assert_eq!(
            shortcut_command(true, false, Some(Key::ArrowRight), &state)
                .unwrap()
                .0,
            "next"
        );
        assert_eq!(
            shortcut_command(true, false, Some(Key::ArrowLeft), &state)
                .unwrap()
                .0,
            "previous"
        );
        assert!(
            shortcut_command(false, false, Some(Key::ArrowRight), &state).is_none(),
            "стрелки без Ctrl оставлены интерфейсу"
        );
        assert!(shortcut_command(true, false, None, &state).is_none());

        let (name, args) = shortcut_command(true, true, Some(Key::ArrowRight), &state).unwrap();
        assert_eq!(name, "seek");
        assert_eq!(args["seconds"].as_f64().unwrap(), 60.0);

        let (name, args) = shortcut_command(true, false, Some(Key::ArrowUp), &state).unwrap();
        assert_eq!(name, "volume");
        assert!((args["value"].as_f64().unwrap() - 0.55).abs() < 0.001);

        assert_eq!(
            shortcut_command(false, false, Some(Key::Space), &state)
                .unwrap()
                .0,
            "play"
        );
        let playing = Snapshot {
            playing: true,
            ..state
        };
        assert_eq!(
            shortcut_command(false, false, Some(Key::Space), &playing)
                .unwrap()
                .0,
            "pause"
        );
        assert!(
            shortcut_command(true, false, Some(Key::Space), &playing).is_none(),
            "Ctrl+пробел не переключает воспроизведение"
        );
    }

    #[test]
    fn seek_stays_inside_the_track_and_waits_for_loading() {
        let state = snapshot(3.0, 100.0);
        let (_, args) = shortcut_command(true, true, Some(Key::ArrowLeft), &state).unwrap();
        assert_eq!(args["seconds"].as_f64().unwrap(), 0.0);
        let (_, args) = shortcut_command(true, true, Some(Key::ArrowRight), &state).unwrap();
        assert_eq!(args["seconds"].as_f64().unwrap(), 13.0);

        let loading = Snapshot {
            loading: true,
            ..state
        };
        assert!(
            shortcut_command(true, true, Some(Key::ArrowRight), &loading).is_none(),
            "пока грузится трек, перемотка недоступна"
        );
    }
}

#[cfg(test)]
mod card_layout_tests {
    #[test]
    fn equalizer_height_follows_its_content() {
        for (height, mini) in [(640.0, false), (240.0, true)] {
            let ctx = Context::default();
            let mut app = App::new_internal(&ctx, false, None);
            app.equalizer_open = true;
            app.mini = mini;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(560.0, height));
            let frame = || egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            for _ in 0..3 {
                let _ = ctx.run(frame(), |ctx| app.equalizer_window(ctx, Default::default()));
            }
            let output = ctx.run(frame(), |ctx| app.equalizer_window(ctx, Default::default()));
            let bounds = ctx
                .memory(|memory| memory.area_rect(egui::Id::new("Эквалайзер")))
                .unwrap();
            let mut labels = Vec::new();
            for shape in output.shapes {
                text_shapes(&shape.shape, &mut labels);
            }
            let (_, _, last) = labels.iter().find(|(text, _, _)| text == "12 кГц").unwrap();
            assert!(screen.contains_rect(bounds), "{bounds:?}");
            assert!(
                (0.0..=24.0).contains(&(bounds.bottom() - last.bottom())),
                "{bounds:?}, {last:?}"
            );
        }
    }

    #[test]
    fn progress_uses_requested_position_until_the_player_answers() {
        let ctx = Context::default();
        let mut app = App::new_internal(&ctx, false, None);
        let (_reply, rx) = std::sync::mpsc::channel();
        app.pending.push(("seek".into(), rx));
        app.seek_target = Some((1, 75.0));
        let mut state = Snapshot {
            position: 12.0,
            duration: 120.0,
            playback_id: 1,
            ..Snapshot::default()
        };
        let mut shown = || {
            let frame = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| app.progress(ui, &state));
            });
            let mut labels = Vec::new();
            for shape in frame.shapes {
                text_shapes(&shape.shape, &mut labels);
            }
            labels
        };
        assert!(shown().iter().any(|(text, _, _)| text == "1:15"));
        app.pending.clear();
        state.position = 75.0;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| app.progress(ui, &state));
        });
        assert!(app.seek_target.is_none());
    }

    #[test]
    fn settings_can_be_clicked_after_scrolling_short_navigation() {
        let ctx = Context::default();
        let mut app = App::new_internal(&ctx, false, None);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(560.0, 240.0));
        let mut frame = |events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| app.nav(ctx, &Snapshot::default()),
            )
        };
        frame(vec![]);
        let cursor = egui::pos2(86.0, 180.0);
        let mut output = frame(vec![
            egui::Event::PointerMoved(cursor),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -450.0),
                modifiers: Default::default(),
            },
        ]);
        for _ in 0..25 {
            output = frame(vec![]);
        }
        let mut labels = Vec::new();
        for shape in output.shapes {
            text_shapes(&shape.shape, &mut labels);
        }
        let target = labels
            .iter()
            .find(|l| l.0 == "Настройки")
            .expect("settings visible")
            .2
            .center();
        assert!(screen.contains(target));
        for pressed in [true, false] {
            frame(vec![
                egui::Event::PointerMoved(target),
                egui::Event::PointerButton {
                    pos: target,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ]);
        }
        assert!(app.page == Page::Settings);
    }
    #[test]
    fn navigation_reopens_search_and_playlist_overview() {
        let mut app = App::new_internal(&Context::default(), false, None);
        app.navigate(Page::Search, false);
        app.focus_search = false;
        app.navigate(Page::Search, false);
        assert!(app.focus_search);
        app.navigate(Page::Playlists, false);
        app.opened_playlist =
            Some(serde_json::from_value(json!({"id":"1","title":"Mix"})).unwrap());
        app.navigate(Page::Playlists, false);
        assert!(app.opened_playlist.is_none());
    }

    #[test]
    fn focused_navigation_activates_without_playback_shortcut() {
        let ctx = Context::default();
        let mut app = App::new_internal(&ctx, false, None);
        let (tx, rx) = std::sync::mpsc::sync_channel(4);
        app.tx = tx;

        let mut hits = 0;
        for key in [None, Some(Key::Tab), Some(Key::Space), Some(Key::Enter)] {
            let mut input = egui::RawInput::default();
            if let Some(key) = key {
                input.events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Default::default(),
                });
            }
            let _ = ctx.run(input, |ctx| {
                app.shortcuts(ctx, &Snapshot::default());
                egui::CentralPanel::default().show(ctx, |ui| {
                    if nav_item(ui, "Очередь", Some(Page::Queue), false) {
                        hits += 1;
                    }
                });
            });
        }
        assert_eq!(hits, 2);
        assert!(rx.try_recv().is_err());
    }
    #[test]
    fn short_navigation_scrolls_without_overlapping_settings_and_queue() {
        let ctx = Context::default();
        let mut app = App::new_internal(&ctx, false, None);
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(560.0, 300.0),
                )),
                ..Default::default()
            },
            |ctx| app.nav(ctx, &Snapshot::default()),
        );
        let mut texts = vec![];
        for shape in output.shapes {
            text_shapes(&shape.shape, &mut texts);
        }
        let labels = [
            "Главная",
            "Поиск",
            "Любимое",
            "Плейлисты",
            "Очередь",
            "Настройки",
        ];
        let visible: Vec<_> = texts
            .iter()
            .filter(|t| labels.contains(&t.0.as_str()))
            .collect();
        assert!(visible.len() >= 3);
        for (i, a) in visible.iter().enumerate() {
            for b in &visible[i + 1..] {
                assert!(!a.2.intersects(b.2), "{} overlaps {}", a.0, b.0);
            }
        }
    }
    #[test]
    fn detail_play_button_stays_in_the_center_of_the_page() {
        let ctx = Context::default();
        let mut app = App::new_internal(&ctx, false, None);
        let track: Track = serde_json::from_value(
            json!({"id":42,"title":"Test song","artists":[{"id":1,"name":"Test artist"}]}),
        )
        .unwrap();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| app.track_detail(ui, &Snapshot::default(), &track));
            },
        );
        let play = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Circle(c) if c.fill == YELLOW && c.radius == 22.0 => Some(c.center),
                _ => None,
            })
            .expect("vector play button");
        assert!(
            (play.x - 400.0).abs() < 3.0,
            "play is centered, got {}",
            play.x
        );
    }

    use super::*;
    fn text_shapes(shape: &egui::Shape, output: &mut Vec<(String, bool, egui::Rect)>) {
        match shape {
            egui::Shape::Text(text) => output.push((
                text.galley.job.text.clone(),
                text.galley.elided,
                text.galley.rect.translate(text.pos.to_vec2()),
            )),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    text_shapes(shape, output);
                }
            }
            _ => {}
        }
    }
    #[test]
    fn mood_catalog_matches_the_player_allowlist() {
        let mut visible: Vec<_> = WAVE_MOODS
            .iter()
            .flat_map(|(_, moods)| moods.iter().map(|(id, _)| *id))
            .collect();
        let mut accepted = crate::preferences::WAVE_MOOD_IDS.to_vec();
        visible.sort_unstable();
        accepted.sort_unstable();
        assert_eq!(visible, accepted);
    }

    #[test]
    fn mood_picker_sits_left_of_wave_and_collapses_at_narrow_widths() {
        for width in [840.0, 360.0] {
            let ctx = Context::default();
            let mut app = App::new_internal(&ctx, false, None);
            let frame = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 520.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        app.wave_home(ui, &Snapshot::default());
                    });
                },
            );
            let mut labels = Vec::new();
            for shape in frame.shapes {
                text_shapes(&shape.shape, &mut labels);
            }
            let rect = |label: &str| labels.iter().find(|(text, _, _)| text == label).unwrap().2;
            let hero = rect("Моя волна");
            if width > 580.0 {
                let picker = rect("Обычная волна");
                assert!(picker.right() < hero.left());
            } else {
                let picker = rect("Настроения");
                assert!(picker.bottom() < hero.top());
                assert!(!labels.iter().any(|(text, _, _)| text == "Незнакомое"));
            }
        }
    }

    #[test]
    fn track_wave_can_return_to_personal_wave_independently_of_shake_undo() {
        let ctx = Context::default();
        let mut app = App::new_internal(&ctx, false, None);
        let (tx, jobs) = std::sync::mpsc::sync_channel(1);
        app.tx = tx;
        let mut snapshot = Snapshot {
            wave: true,
            wave_undo: true,
            logged_in: true,
            track: Some(serde_json::from_value(json!({"id": 42, "title": "Test"})).unwrap()),
            wave_station: Some(crate::preferences::WaveStation {
                seed_track: Some(42),
                title: "Test".into(),
            }),
            ..Default::default()
        };
        let mut render = |snapshot: &Snapshot, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(560.0, 620.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| app.home(ui, snapshot))
                        .inner
                },
            )
        };
        let mut texts = vec![];
        for shape in render(&snapshot, vec![]).shapes {
            text_shapes(&shape.shape, &mut texts);
        }
        assert!(texts.iter().any(|(text, _, _)| text == "Вернуть прежнюю"));
        let pos = texts
            .iter()
            .find(|(text, _, _)| text == "Вернуться в Мою волну")
            .expect("return button is visible on the track station")
            .2
            .center();
        for pressed in [true, false] {
            render(
                &snapshot,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert_eq!(jobs.try_recv().unwrap().name, "wave_start");

        snapshot.wave_station = Some(crate::preferences::WaveStation::default());
        texts.clear();
        for shape in render(&snapshot, vec![]).shapes {
            text_shapes(&shape.shape, &mut texts);
        }
        assert!(
            !texts
                .iter()
                .any(|(text, _, _)| text == "Вернуться в Мою волну")
        );
    }

    #[test]
    fn recommendation_keeps_title_and_artist_below_cover_at_minimum_width() {
        let ctx = Context::default();
        let mut app = App::new_internal(&ctx, false, None);
        let track: Track = serde_json::from_value(json!({"id":42,"title":"Test song","artists":[{"id":1,"name":"Test artist"}],"durationMs":120000})).unwrap();
        app.recommendations = vec![track];
        let snapshot = Snapshot {
            logged_in: true,
            ..Default::default()
        };
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(320.0, 480.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| app.recommendation_cards(ui, &snapshot));
            },
        );
        let mut texts = vec![];
        for shape in output.shapes {
            text_shapes(&shape.shape, &mut texts);
        }
        let title = texts
            .iter()
            .find(|t| t.0 == "Test song")
            .expect("title is rendered");
        let artist = texts
            .iter()
            .find(|t| t.0 == "Test artist")
            .expect("artist is rendered");
        assert!(
            !title.1 && !artist.1,
            "short metadata must not collapse into ellipsis"
        );
        assert!(
            artist.2.top() >= title.2.bottom(),
            "artist belongs on its own line"
        );
        assert!(title.2.width() > 30.0);
    }
}
