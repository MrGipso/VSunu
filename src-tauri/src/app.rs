//! Очередь генерации и всё, что с ней связано. Движок (встроенный или ComfyUI)
//! получает по одному заданию за раз, поэтому отмена касается только нужного трека.

use crate::audio;
use crate::comfy::{Comfy, Progress, RunError};
use crate::hear;
use crate::library::{file_name, new_id, Library, Track, AUDIO_EXTENSIONS};
use crate::local::{cancelled, Local};
use crate::models;
use crate::recipe::{self, Brief, CoverRequest, Engine, Recipe, Request, Voice};
use crate::score::{self, Song};
use crate::settings::Settings;
use crate::system;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio::sync::Notify;

pub type Emit = Box<dyn Fn(&str, Value) + Send + Sync>;

const WAITING: &str = "В очереди";
const WHISPER: &str = "openai_whisper-large-v3-turbo";
const HEAR: &str = include_str!("hear.py");
/// Столько видеопамяти нужно Whisper с запасом.
const WHISPER_MEMORY: f64 = 6e9;

#[derive(Clone, Serialize)]
struct Job {
    id: String,
    title: String,
    style: String,
    engine: Engine,
    stage: &'static str,
    progress: f64,
    running: bool,
    error: Option<String>,
    /// Для кавера: номер исходной песни, чтобы показать строку на её экране.
    source_id: String,
    /// ComfyUI уже терял это задание, второй раз само оно не начнётся.
    #[serde(skip)]
    lost: bool,
    #[serde(skip)]
    batch: String,
    #[serde(skip)]
    seed: u32,
    #[serde(skip)]
    request: Arc<Request>,
    #[serde(skip)]
    cover: Option<Arc<Cover>>,
    #[serde(skip)]
    recipe: Option<Arc<Recipe>>,
    #[serde(skip)]
    cancel: Arc<AtomicBool>,
}

/// Что взять от исходной песни.
struct Cover {
    source: String,
    source_id: String,
    song: Song,
    voice: Voice,
    own_tempo: bool,
}

/// Песня, с которой снимаются ноты и слова.
#[derive(Clone, Serialize)]
struct Listening {
    id: String,
    stage: &'static str,
    #[serde(skip)]
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct Queue {
    jobs: Vec<Job>,
    songs: VecDeque<Listening>,
    /// Наше задание, которое сейчас выполняет ComfyUI.
    prompt: Option<String>,
}

pub struct App {
    pub comfy: Comfy,
    pub local: Local,
    /// Обычное место для моделей встроенного движка.
    models: PathBuf,
    pub library: Library,
    pub settings: RwLock<Settings>,
    queue: Mutex<Queue>,
    wake: Notify,
    emit: Emit,
}

impl App {
    pub fn new(library: Library, settings: Settings, local: Local, models: PathBuf, emit: Emit) -> Self {
        Self {
            local,
            models,
            comfy: Comfy::new(format!("vsunu-{}", new_id())),
            library,
            settings: RwLock::new(settings),
            queue: Mutex::default(),
            wake: Notify::new(),
            emit,
        }
    }

    pub fn base(&self) -> String {
        self.settings.read().unwrap().comfy_url.clone()
    }

    /// Встроенный движок включён.
    pub fn builtin(&self) -> bool {
        self.settings.read().unwrap().builtin
    }

    /// Папка с моделями встроенного движка.
    pub fn models(&self) -> PathBuf {
        match self.settings.read().unwrap().models.as_str() {
            "" => self.models.clone(),
            folder => folder.into(),
        }
    }

    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap()
    }

    pub fn queue_view(&self) -> Value {
        let queue = self.queue();
        json!({"jobs": queue.jobs, "songs": queue.songs})
    }

    /// В очереди есть незаконченное.
    pub fn busy(&self) -> bool {
        let queue = self.queue();
        queue.jobs.iter().any(|job| job.error.is_none()) || !queue.songs.is_empty()
    }

    fn changed(&self) {
        (self.emit)("queue", self.queue_view());
    }

    fn track_changed(&self, track: &Track) {
        (self.emit)("track", json!(track));
    }

    fn edit_job(&self, id: &str, edit: impl FnOnce(&mut Job)) {
        if let Some(job) = self.queue().jobs.iter_mut().find(|job| job.id == id) {
            edit(job);
        }
        self.changed();
    }

    pub fn create(&self, request: Request) -> Result<(), String> {
        if request.engines.is_empty() {
            return Err("Выбери модель".into());
        }
        let request = Arc::new(Request { duration: request.duration.clamp(10.0, 360.0), ..request });
        let batch = new_id();
        let first_seed = request.seed.unwrap_or_else(random_seed);
        let style = recipe::style(&request.style).map_or("Свой стиль".into(), |style| style.label);
        let title = if request.title.is_empty() { "Новый трек".into() } else { request.title.clone() };
        // Сначала все треки одной модели, потом другой: так модели реже перезагружаются.
        let jobs = request.engines.iter().flat_map(|engine| (0..request.count.clamp(1, 8)).map(move |index| (*engine, index)));
        self.push(jobs.map(|(engine, index)| new_job(&title, &style, engine, first_seed.wrapping_add(index as u32), &batch, &request)).collect());
        Ok(())
    }

    /// Каверы на одну песню: каждый стиль на каждой модели.
    pub fn make_covers(&self, wanted: CoverRequest) -> Result<(), String> {
        let track = self.library.get(&wanted.id)?;
        if wanted.engines.is_empty() {
            return Err("Выбери модель".into());
        }
        if !wanted.song.parts.iter().any(|part| part.on) {
            return Err("Включи хотя бы одну часть песни".into());
        }
        self.library.save_song(&track.id, &wanted.song)?;
        let source = if track.source.is_empty() { track.title.clone() } else { track.source.clone() };
        let instrumental = wanted.voice == Voice::None || wanted.song.lyrics().is_empty();
        let cover = Arc::new(Cover { source: source.clone(), source_id: track.id, song: wanted.song, voice: wanted.voice, own_tempo: wanted.own_tempo });
        let custom = wanted.custom.trim();
        let styles = wanted.styles.iter().map(|style| (style.as_str(), "")).chain((!custom.is_empty()).then_some(("", custom)));
        let plans: Vec<(String, Arc<Request>)> = styles
            .map(|(style, caption)| {
                let request = Request { style: style.into(), caption: caption.into(), idea: format!("Кавер на «{source}»"), instrumental, ..Request::default() };
                (new_id(), Arc::new(request))
            })
            .collect();
        if plans.is_empty() {
            return Err("Выбери хотя бы один стиль".into());
        }
        let mut jobs = Vec::new();
        for engine in wanted.engines {
            for (batch, request) in &plans {
                let style = recipe::style(&request.style).map_or("Свой стиль".into(), |style| style.label);
                for _ in 0..wanted.count.clamp(1, 8) {
                    let job = new_job(&cover_title(&source, &style), &style, engine, random_seed(), batch, request);
                    jobs.push(Job { source_id: cover.source_id.clone(), cover: Some(cover.clone()), ..job });
                }
            }
        }
        self.push(jobs);
        Ok(())
    }

    /// Тот же трек с другим seed.
    pub fn more_like(&self, id: &str) -> Result<(), String> {
        let track = self.library.get(id)?;
        let engine = Engine::from_id(&track.engine).ok_or("Этот трек добавлен из файла, повторить его нельзя")?;
        let recipe = Recipe {
            title: track.title.clone(),
            style: track.style.clone(),
            language: if track.language.is_empty() { "ru".into() } else { track.language },
            caption: track.caption,
            lyrics: track.lyrics,
            bpm: track.bpm,
            key: track.key,
            duration: track.asked_duration,
            // у кавера ноты от песни, у обычного трека пусть будут новые
            abc: if track.source.is_empty() { String::new() } else { track.abc },
        };
        let request = Arc::new(Request { idea: track.idea, style: track.style_id, ..Request::default() });
        let cover = (!track.source.is_empty()).then(|| Cover { source: track.source, source_id: track.source_id.clone(), song: Song::default(), voice: Voice::Style, own_tempo: false });
        let job = new_job(&track.title, &track.style, engine, random_seed(), &new_id(), &request);
        self.push(vec![Job { source_id: track.source_id, cover: cover.map(Arc::new), recipe: Some(Arc::new(recipe)), ..job }]);
        Ok(())
    }

    fn push(&self, jobs: Vec<Job>) {
        self.queue().jobs.extend(jobs);
        self.changed();
        self.wake.notify_one();
    }

    /// Отменяет идущее задание или убирает строку из очереди.
    pub fn cancel(&self, id: &str) {
        let mut queue = self.queue();
        match queue.jobs.iter().find(|job| job.id == id) {
            Some(job) if job.running => job.cancel.store(true, Ordering::Relaxed),
            _ => queue.jobs.retain(|job| job.id != id),
        }
        drop(queue);
        self.changed();
    }

    pub fn retry(&self, id: &str) {
        self.edit_job(id, |job| {
            job.error = None;
            job.stage = WAITING;
            job.progress = 0.0;
        });
        self.wake.notify_one();
    }

    /// Ноты и слова песни. Если их ещё нет, ставит песню в очередь на прослушивание.
    pub fn open_song(&self, id: &str) -> Result<Option<Song>, String> {
        if let Some(song) = self.library.song(id) {
            return Ok(Some(song));
        }
        let track = self.library.get(id)?;
        if !track.abc.is_empty() {
            // у треков, сделанных здесь, ноты и слова уже известны
            let mut song = score::parse(&track.abc)?;
            song.lay_words(&track.lyrics);
            song.split_long();
            song.language = track.language;
            self.library.save_song(id, &song)?;
            return Ok(Some(song));
        }
        let mut queue = self.queue();
        if !queue.songs.iter().any(|song| song.id == id) {
            queue.songs.push_back(Listening { id: id.into(), stage: WAITING, cancel: Arc::default() });
        }
        drop(queue);
        self.changed();
        self.wake.notify_one();
        Ok(None)
    }

    pub fn stop_listening(&self, id: &str) {
        self.queue().songs.iter().filter(|song| song.id == id).for_each(|song| song.cancel.store(true, Ordering::Relaxed));
    }

    /// Главный цикл: видеокартой в каждый момент занято одно наше дело.
    pub async fn work(&self) {
        loop {
            let song = self.queue().songs.front().cloned();
            if let Some(song) = song {
                let mut result = self.listen(&song).await;
                if matches!(result, Err(RunError::Lost(_))) && self.builtin() {
                    result = self.listen(&song).await;
                }
                self.queue().songs.retain(|other| other.id != song.id);
                self.changed();
                (self.emit)("song", match result {
                    Ok(notes) => json!({"id": song.id, "song": notes}),
                    Err(RunError::Cancelled) => json!({"id": song.id, "cancelled": true}),
                    Err(RunError::Lost(message) | RunError::Failed(message)) => json!({"id": song.id, "error": message}),
                });
                continue;
            }
            let job = {
                let mut queue = self.queue();
                let job = queue.jobs.iter_mut().find(|job| job.error.is_none());
                job.map(|job| {
                    job.running = true;
                    job.clone()
                })
            };
            match job {
                Some(job) => self.make_track(job).await,
                None => self.wake.notified().await,
            }
        }
    }

    async fn listen(&self, listening: &Listening) -> Result<Song, RunError> {
        let show = |stage: &'static str| {
            if let Some(song) = self.queue().songs.iter_mut().find(|song| song.id == listening.id) {
                song.stage = stage;
            }
            self.changed();
        };
        let cancel = &listening.cancel;
        let track = self.library.get(&listening.id)?;
        self.wait_for_engine(cancel, show).await?;
        show("Снимает мелодию и аккорды");
        let path = self.library.path(&track);
        let mut wav = None;
        let abc = if self.builtin() {
            let sound = Scratch(self.library.tmp(&format!("{}-song.wav", track.id)));
            audio::convert(&path, &sound.0).await?;
            let abc = self.local.notes(&self.models(), &sound.0, cancel).await?;
            wav = Some(sound);
            abc
        } else {
            let extension = path.extension().and_then(OsStr::to_str).unwrap_or("flac");
            let audio = self.comfy.upload(&self.base(), &path, &format!("vsunu-{}.{extension}", track.id)).await?;
            let outputs = self.run(&recipe::listen_graph(&audio), false, cancel, |_| {}).await?;
            outputs["4"]["text"][0].as_str().unwrap_or_default().to_string()
        };
        let mut song = score::parse(&abc)?;
        if !track.lyrics.trim().is_empty() {
            song.lay_words(&track.lyrics);
            song.split_long();
        } else if !track.engine.is_empty() {
            // сделан здесь без слов, слушать нечего
            song.split_long();
        } else {
            song.split_long();
            show("Слушает слова");
            if let Some(sound) = &wav {
                let words = self.local.words(&self.models(), &sound.0, cancel).await?;
                hear::lay(&mut song, &hear::lines(&words));
                song.forget_invented_words();
            } else if let Err(message) = self.hear_words(&path, &mut song, cancel).await? {
                (self.emit)("notice", json!(format!("Слова не распознаны, их можно вписать самому. {message}")));
            }
        }
        self.library.save_song(&track.id, &song)?;
        Ok(song)
    }

    /// Подписывает слова под частями. Внутренняя ошибка не мешает делать кавер.
    async fn hear_words(&self, path: &Path, song: &mut Song, cancel: &AtomicBool) -> Result<Result<(), String>, RunError> {
        let spans = song.sung_spans();
        if spans.is_empty() {
            return Ok(Ok(()));
        }
        let base = self.base();
        let Some(python) = self.settings.read().unwrap().python() else { return Ok(Err("Не нашёлся Python от ComfyUI".into())) };
        let folders = self.comfy.get(&base, "/experiment/models").await.unwrap_or(Value::Null);
        let folders = folders.as_array().into_iter().flatten().filter(|kind| kind["name"] == "audio_encoders");
        let mut models = folders.flat_map(|kind| kind["folders"].as_array().into_iter().flatten()).filter_map(Value::as_str).map(|folder| Path::new(folder).join(WHISPER));
        let Some(model) = models.find(|model| model.join("config.json").is_file()) else {
            return Ok(Err(format!("Нет папки audio_encoders/{WHISPER}")));
        };
        let stats = self.comfy.get(&base, "/system_stats").await.unwrap_or(Value::Null);
        if stats["devices"][0]["vram_free"].as_f64().is_some_and(|free| free < WHISPER_MEMORY) {
            self.comfy.unload(&base).await;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let times: Vec<(f64, f64)> = spans.iter().map(|(_, start, end)| (*start, *end)).collect();
        let mut command = Command::new(python);
        command.args(["-X", "utf8", "-c", HEAR]).arg(model).arg(path).arg(json!(times).to_string()).arg(system::ffmpeg()).stdin(Stdio::null()).kill_on_drop(true);
        system::quiet(&mut command);
        let output = tokio::select! {
            output = command.output() => output.map_err(|error| error.to_string())?,
            () = cancelled(cancel) => return Err(RunError::Cancelled),
        };
        let heard: Value = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
        let Some(texts) = heard["texts"].as_array() else {
            let errors = String::from_utf8_lossy(&output.stderr);
            return Ok(Err(errors.lines().last().unwrap_or("Whisper не ответил").to_string()));
        };
        song.language = heard["language"].as_str().unwrap_or_default().into();
        for ((index, ..), text) in spans.iter().zip(texts) {
            song.parts[*index].words = text.as_str().unwrap_or_default().into();
        }
        song.forget_invented_words();
        Ok(Ok(()))
    }

    /// Новые слова на ту же мелодию от Gemma 4.
    pub async fn new_words(&self, mut song: Song, theme: &str) -> Result<Song, String> {
        if self.builtin() {
            return Err("Новые слова пока пишет только Gemma в ComfyUI".into());
        }
        let graph = recipe::words_graph(&song, theme, random_seed());
        let outputs = self.run(&graph, true, &AtomicBool::new(false), |_| {}).await.map_err(|error| match error {
            RunError::Cancelled => "Отменено".to_string(),
            RunError::Lost(message) | RunError::Failed(message) => message,
        })?;
        if !recipe::put_words(&mut song, outputs["3"]["text"][0].as_str().unwrap_or_default()) {
            return Err("Gemma ответила не по форме, попробуй ещё раз".into());
        }
        song.language = String::new();
        Ok(song)
    }

    async fn make_track(&self, job: Job) {
        match self.generate(&job).await {
            Ok(track) => {
                self.queue().jobs.retain(|other| other.id != job.id);
                self.changed();
                self.track_changed(&track);
            }
            Err(RunError::Cancelled) => {
                self.queue().jobs.retain(|other| other.id != job.id);
                self.changed();
            }
            Err(RunError::Lost(_)) if !job.lost => self.edit_job(&job.id, |job| {
                job.lost = true;
                job.running = false;
                job.stage = WAITING;
                job.progress = 0.0;
            }),
            Err(RunError::Lost(message) | RunError::Failed(message)) => self.edit_job(&job.id, |job| {
                job.running = false;
                job.error = Some(message);
            }),
        }
    }

    async fn run(&self, graph: &Value, front: bool, cancel: &AtomicBool, on_progress: impl FnMut(Progress)) -> Result<Value, RunError> {
        let started = |prompt: &str| self.queue().prompt = Some(prompt.to_string());
        let result = self.comfy.run(&self.base(), graph, front, cancel, started, on_progress).await;
        self.queue().prompt = None;
        result
    }

    async fn is_online(&self) -> bool {
        self.comfy.get(&self.base(), "/system_stats").await.is_ok()
    }

    /// Очередь не падает, если моделей ещё нет или ComfyUI закрыт, а ждёт.
    async fn wait_for_engine(&self, cancel: &AtomicBool, waiting: impl Fn(&'static str)) -> Result<(), RunError> {
        let mut told = false;
        loop {
            let builtin = self.builtin();
            if if builtin { models::ready(&self.models()) } else { self.is_online().await } {
                return Ok(());
            }
            if cancel.load(Ordering::Relaxed) {
                return Err(RunError::Cancelled);
            }
            if !std::mem::replace(&mut told, true) {
                waiting(if builtin { "Ждёт, пока скачаются модели" } else { "Ждёт ComfyUI" });
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    async fn generate(&self, job: &Job) -> Result<Track, RunError> {
        let show = |stage: &'static str, progress: f64| {
            self.edit_job(&job.id, |job| {
                job.stage = stage;
                job.progress = job.progress.max(progress);
            });
        };
        self.wait_for_engine(&job.cancel, |stage| show(stage, 0.0)).await?;

        // Замысел общий на всю пачку: его мог уже получить предыдущий трек.
        let known = self.queue().jobs.iter().find(|other| other.id == job.id).and_then(|job| job.recipe.clone());
        let recipe = match known {
            Some(recipe) => recipe,
            None => {
                let brief = if self.builtin() || job.cover.is_some() && !job.request.style.is_empty() {
                    Brief::default()
                } else {
                    show("Придумывает трек", 0.01);
                    self.brief(&job.request, job.seed, false, &job.cancel, |part| show("Придумывает трек", 0.01 + 0.07 * part)).await?
                };
                let mut recipe = match &job.cover {
                    Some(cover) => recipe::resolve_cover(&job.request, &brief, &cover.song, cover.voice, cover.own_tempo),
                    None => recipe::resolve(&job.request, &brief),
                };
                if let Some(cover) = &job.cover {
                    recipe.title = cover_title(&cover.source, &recipe.style);
                }
                let recipe = Arc::new(recipe);
                for other in self.queue().jobs.iter_mut().filter(|other| other.batch == job.batch) {
                    other.recipe = Some(recipe.clone());
                    other.title = recipe.title.clone();
                    other.style = recipe.style.clone();
                }
                recipe
            }
        };

        show("Загружает модель", 0.08);
        let scored = !recipe.abc.is_empty();
        let (bytes, extension, written) = if self.builtin() {
            let (bytes, abc) = self.play(&recipe, job, &show).await?;
            (bytes, "wav", abc)
        } else {
            let graph = if scored {
                recipe::cover_graph(job.engine, &recipe, job.seed)
            } else {
                recipe::music_graph(job.engine, &recipe.caption, &recipe.lyrics, recipe.duration, job.seed)
            };
            let outputs = self
                .run(&graph, false, &job.cancel, |step| {
                    let (stage, progress) = stage_of(&step, recipe.duration, scored);
                    show(stage, progress);
                })
                .await?;
            let bytes = self.comfy.fetch(&self.base(), &outputs["8"]["audio"][0]).await?;
            (bytes, "flac", outputs["9"]["text"][0].as_str().unwrap_or_default().to_string())
        };

        show("Сохраняет", 0.98);
        // у трека с нуля темп и тональность те, что модель написала на самом деле
        let real = if scored { None } else { score::parse(&written).ok() };
        let (bpm, key) = real.map_or((recipe.bpm, recipe.key.clone()), |song| (song.bpm, score::key_name(&song.key)));
        let raw = self.library.tmp(&format!("{}.{extension}", job.id));
        let title = self.free_title(&recipe.title);
        let file = file_name(&title, &job.id, "flac");
        let target = self.library.root().join(&file);
        tokio::fs::write(&raw, bytes).await.map_err(|error| format!("Не удалось сохранить трек: {error}"))?;
        let stored = store_audio(&raw, &target).await;
        let _ = tokio::fs::remove_file(&raw).await;
        let analysis = stored?;

        let track = Track {
            id: job.id.clone(),
            title,
            style: recipe.style.clone(),
            style_id: job.request.style.clone(),
            source: job.cover.as_ref().map(|cover| cover.source.clone()).unwrap_or_default(),
            source_id: job.source_id.clone(),
            language: recipe.language.clone(),
            engine: job.engine.id().into(),
            idea: job.request.idea.clone(),
            caption: recipe.caption.clone(),
            lyrics: recipe.lyrics.clone(),
            bpm,
            key,
            seed: job.seed,
            asked_duration: recipe.duration,
            abc: if scored { recipe.abc.clone() } else { written },
            duration: analysis.duration,
            peaks: analysis.peaks,
            file,
            created: chrono::Utc::now().timestamp_millis(),
            ..Track::default()
        };
        self.library.save(&track)?;
        Ok(track)
    }

    /// Трек на встроенном движке: WAV и ноты. Ход работы он не сообщает,
    /// поэтому полоса идёт по времени прошлых треков.
    async fn play(&self, recipe: &Recipe, job: &Job, show: &impl Fn(&'static str, f64)) -> Result<(Vec<u8>, String), RunError> {
        if job.engine != Engine::Ace {
            return Err(RunError::Failed("Встроенный движок умеет только ACE Music. YuE2 работает через ComfyUI".into()));
        }
        let models = self.models();
        let mut abc = recipe.abc.clone();
        let mut from = 0.08;
        if abc.is_empty() {
            show("Пишет ноты", 0.08);
            abc = self.local.score(&models, recipe, job.seed, &job.cancel).await?;
            from = 0.25;
        }
        let mut recipe = recipe.clone();
        // темп в нотах модель выбирает сама, поэтому заданный человеком вписывается в них
        let asked = job.request.bpm.is_some() && recipe.abc.is_empty();
        if let Some(written) = score::written_tempo(&abc).filter(|_| asked) {
            recipe.duration *= f64::from(written) / f64::from(recipe.bpm);
            abc = score::with_tempo(&abc, recipe.bpm);
        }
        show("Исполняет", from);
        let (started, guess) = (Instant::now(), self.local.guess(recipe.duration));
        let sound = {
            let work = self.local.play(&models, &recipe, &abc, job.seed, &job.cancel);
            tokio::pin!(work);
            loop {
                tokio::select! {
                    sound = &mut work => break sound?,
                    () = tokio::time::sleep(Duration::from_millis(500)) => show("Исполняет", from + (0.97 - from) * passed(started.elapsed().as_secs_f64() / guess)),
                }
            }
        };
        Ok((sound, abc))
    }

    /// Просит Gemma 4 заполнить пустые поля. Без неё трек всё равно получится.
    async fn brief(&self, request: &Request, seed: u32, front: bool, cancel: &AtomicBool, mut on_part: impl FnMut(f64)) -> Result<Brief, RunError> {
        let graph = recipe::brief_graph(request, seed);
        let result = self.run(&graph, front, cancel, |step| on_part((step.value / 450.0).min(1.0))).await;
        let problem = match result {
            Ok(outputs) => match recipe::parse_brief(outputs["3"]["text"][0].as_str().unwrap_or_default()) {
                Some(brief) => return Ok(brief),
                None => "Gemma ответила не по форме".to_string(),
            },
            Err(RunError::Failed(message)) => message,
            Err(other) => return Err(other),
        };
        (self.emit)("notice", json!(format!("Поля заполнены из стиля. {problem}")));
        Ok(Brief::default())
    }

    /// Заполнить форму по идее, не запуская генерацию.
    pub async fn write_brief(&self, request: Request) -> Result<Value, String> {
        if self.builtin() {
            return Err("Поля по идее пока заполняет только Gemma в ComfyUI".into());
        }
        let brief = match self.brief(&request, random_seed(), true, &AtomicBool::new(false), |_| {}).await {
            Ok(brief) if !brief.title.is_empty() => brief,
            _ => return Err("Не удалось заполнить поля".into()),
        };
        let recipe = recipe::resolve(&request, &brief);
        let caption = if request.style.is_empty() { &brief.caption } else { &brief.mood };
        Ok(json!({"title": recipe.title, "caption": caption, "lyrics": recipe.lyrics, "bpm": recipe.bpm, "key": recipe.key}))
    }

    /// «Старая Волга», «Старая Волга 2», «Старая Волга 3»…
    fn free_title(&self, title: &str) -> String {
        let taken: Vec<String> = self.library.list().into_iter().map(|track| track.title).collect();
        let base = match title.rsplit_once(' ') {
            Some((base, number)) if number.len() < 3 && number.parse::<u32>().is_ok() && taken.iter().any(|t| t == base) => base,
            _ => title,
        };
        let names = std::iter::once(title.to_string()).chain((2..).map(|number| format!("{base} {number}")));
        names.into_iter().find(|name| !taken.contains(name)).unwrap_or_default()
    }

    /// Копирует файлы в библиотеку и возвращает номера новых треков.
    pub async fn import(&self, paths: Vec<PathBuf>) -> Result<Vec<String>, String> {
        let extension = |path: &Path| path.extension().and_then(OsStr::to_str).unwrap_or_default().to_lowercase();
        if let Some(wrong) = paths.iter().find(|path| !AUDIO_EXTENSIONS.contains(&extension(path).as_str())) {
            return Err(format!("Такой файл не подходит: {}", wrong.display()));
        }
        let mut added = Vec::new();
        for path in paths {
            let extension = extension(&path);
            let analysis = audio::analyse(&path).await?;
            let id = new_id();
            let title = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            // та же песня второй раз не копируется
            let size = |path: &Path| std::fs::metadata(path).map(|file| file.len()).ok();
            let same = self.library.list().into_iter().find(|track| track.engine.is_empty() && track.title == title && size(&self.library.path(track)) == size(&path));
            if let Some(track) = same {
                added.push(track.id);
                continue;
            }
            let file = file_name(&title, &id, &extension);
            tokio::fs::copy(&path, self.library.root().join(&file)).await.map_err(|error| format!("Не удалось скопировать файл: {error}"))?;
            let track = Track {
                id,
                title,
                style: "Добавлен из файла".into(),
                duration: analysis.duration,
                peaks: analysis.peaks,
                file,
                created: chrono::Utc::now().timestamp_millis(),
                ..Track::default()
            };
            self.library.save(&track)?;
            self.track_changed(&track);
            added.push(track.id);
        }
        Ok(added)
    }

    pub async fn export(&self, id: &str, target: &Path) -> Result<(), String> {
        let track = self.library.get(id)?;
        let source = self.library.path(&track);
        if target.canonicalize().is_ok_and(|target| source.canonicalize().is_ok_and(|source| source == target)) {
            return Err("Это файл самого трека. Выбери другое место или имя".into());
        }
        let extension = target.extension().and_then(OsStr::to_str).unwrap_or_default().to_lowercase();
        let title = format!("title={}", track.title);
        let mut args: Vec<&OsStr> = vec!["-i".as_ref(), source.as_ref()];
        let codec: &[&str] = match extension.as_str() {
            "mp3" => &["-c:a", "libmp3lame", "-b:a", "320k", "-id3v2_version", "3"],
            "wav" => &["-c:a", "pcm_s16le"],
            "flac" => &["-c:a", "flac"],
            _ => return Err("Сохранить можно в mp3, wav или flac".into()),
        };
        // описание для ComfyUI из исходного файла наружу не уходит
        args.extend(["-map", "0:a", "-map_metadata", "-1", "-metadata", &title].map(OsStr::new));
        args.extend(codec.iter().map(OsStr::new));
        args.push(target.as_ref());
        audio::ffmpeg(args).await.map(drop)
    }

    /// При выходе снимает своё задание, чтобы видеокарта не работала впустую.
    pub async fn stop_running(&self) {
        {
            let queue = self.queue();
            queue.jobs.iter().for_each(|job| job.cancel.store(true, Ordering::Relaxed));
            queue.songs.iter().for_each(|song| song.cancel.store(true, Ordering::Relaxed));
        }
        self.local.stop().await;
        let prompt = self.queue().prompt.clone();
        if let Some(prompt) = prompt {
            self.comfy.stop(&self.base(), &prompt).await;
        }
    }
}

fn new_job(title: &str, style: &str, engine: Engine, seed: u32, batch: &str, request: &Arc<Request>) -> Job {
    Job {
        id: new_id(),
        title: title.into(),
        style: style.into(),
        engine,
        stage: WAITING,
        progress: 0.0,
        running: false,
        error: None,
        source_id: String::new(),
        lost: false,
        batch: batch.into(),
        seed,
        request: request.clone(),
        cover: None,
        recipe: None,
        cancel: Arc::default(),
    }
}

/// «Тихий свет, рок»
fn cover_title(source: &str, style: &str) -> String {
    format!("{source}, {}", style.to_lowercase())
}

/// Временный файл, который исчезает сам.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Доля готового по прошедшему времени: до ожидаемого срока ровно, потом всё медленнее.
fn passed(part: f64) -> f64 {
    if part < 1.0 { 0.9 * part } else { 1.0 - 0.1 * (1.0 - part).exp() }
}

/// Доля этапа в общем времени, по замерам на двухминутных треках.
fn stage_of(step: &Progress, duration: f64, scored: bool) -> (&'static str, f64) {
    // у кавера ноты готовы, исполнение начинается сразу
    let play = if scored { 0.10 } else { 0.40 };
    let (stage, from, to, total) = match step.node {
        "1" => ("Загружает модель", 0.08, 0.10, 1.0),
        "2" => ("Пишет ноты", 0.10, 0.40, 2000.0),
        "9" | "3" => ("Исполняет", play, 0.78, duration * 25.0),
        "4" | "5" | "6" => ("Делает звук", 0.78, 0.93, step.max),
        _ => ("Собирает трек", 0.93, 0.97, 1.0),
    };
    (stage, from + (to - from) * (step.value / total.max(1.0)).min(1.0))
}

/// Кладёт звук в библиотеку, приглушая оборванную концовку.
async fn store_audio(raw: &Path, target: &Path) -> Result<audio::Analysis, String> {
    let analysis = audio::analyse(raw).await?;
    if analysis.cut_off {
        audio::fade_out(raw, target, analysis.duration).await?;
        return audio::analyse(target).await;
    }
    if raw.extension() == target.extension() {
        tokio::fs::copy(raw, target).await.map_err(|error| format!("Не удалось сохранить трек: {error}"))?;
    } else {
        audio::convert(raw, target).await?;
    }
    Ok(analysis)
}

pub fn random_seed() -> u32 {
    u32::from_le_bytes(system::random())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_never_reaches_the_end_before_the_track() {
        assert_eq!(passed(0.5), 0.45);
        assert!((passed(1.0) - 0.9).abs() < 1e-9 && passed(1.2) > 0.9 && passed(50.0) <= 1.0);
    }

    /// Весь путь на настоящем движке:
    /// `VSUNU_TRY_MODELS=папка VSUNU_TRY_SONG=песня.mp3 cargo test -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "нужны видеокарта и скачанные модели"]
    async fn song_becomes_a_cover() {
        let given = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
        let (models, song) = (given("VSUNU_TRY_MODELS"), given("VSUNU_TRY_SONG"));
        let folder = std::env::temp_dir().join(format!("vsunu проба {}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let engine = Path::new(env!("CARGO_MANIFEST_DIR")).join("../engine").join(std::env::consts::OS);
        system::find_ffmpeg(&engine);
        let local = Local::new(engine, &folder, folder.join("engine.log"));
        let library = Library::open(folder.join("Музыка")).unwrap();
        let app = Arc::new(App::new(library, Settings { builtin: true, ..Settings::default() }, local, models, Box::new(|event, data| {
            // ошибку прослушивания программа отдаёт только окну
            if event == "song" && data["song"].is_null() {
                println!("{data}");
            }
        })));
        let worker = app.clone();
        tokio::spawn(async move { worker.work().await });
        let started = Instant::now();
        let say = |text: String| println!("{:6.1} с  {text}", started.elapsed().as_secs_f64());
        say(format!("{:?}", app.local.gpu().await.unwrap()));

        let id = app.import(vec![song]).await.unwrap().remove(0);
        app.open_song(&id).unwrap();
        let song = loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if let Some(song) = app.library.song(&id) {
                break song;
            }
            assert!(!app.queue().songs.is_empty(), "ноты не снялись, журнал: {}", std::fs::read_to_string(folder.join("engine.log")).unwrap_or_default());
        };
        let words: Vec<&str> = song.parts.iter().map(|part| part.words.as_str()).collect();
        say(format!("ноты сняты: {} BPM, слова: {:?}", song.bpm, words.join(" ").chars().take(80).collect::<String>()));
        assert!(song.bpm > 0 && words.iter().any(|words| !words.is_empty()));

        let request = CoverRequest { id: id.clone(), song, styles: vec!["rock".into()], engines: vec![Engine::Ace], count: 1, ..CoverRequest::default() };
        app.make_covers(request.clone()).unwrap();
        tokio::time::sleep(Duration::from_secs(4)).await;
        let job = app.queue().jobs[0].id.clone();
        app.cancel(&job);
        let asked = Instant::now();
        while !app.queue().jobs.is_empty() {
            assert!(asked.elapsed() < Duration::from_secs(5), "отмена не сработала");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        say(format!("отмена за {:.1} с", asked.elapsed().as_secs_f64()));

        app.make_covers(request).unwrap();
        while !app.queue().jobs.is_empty() {
            assert_eq!(app.queue().jobs[0].error, None);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let cover = app.library.list().into_iter().find(|track| track.source_id == id).unwrap();
        say(format!("кавер «{}», {:.1} с звука, файл {}", cover.title, cover.duration, cover.file));
        let saved = folder.join("Мой кавер.mp3");
        app.export(&cover.id, &saved).await.unwrap();
        assert!(saved.metadata().unwrap().len() > 100_000);
        app.library.trash(&cover.id).await.unwrap();
        assert!(!app.library.path(&cover).exists() && app.library.list().len() == 1);
        say("сохранён в mp3, исходный отправлен в корзину".into());
        app.stop_running().await;
        // Windows отпускает журнал чуть позже, чем закрывается процесс
        tokio::time::sleep(Duration::from_millis(500)).await;
        std::fs::remove_dir_all(folder).unwrap();
    }
}
