//! Встроенный движок audio.cpp: отдельный процесс рядом с программой, который
//! запускается сам при первом задании и закрывается вместе с окном.

use crate::comfy::RunError;
use crate::models::MODELS;
use crate::recipe::Recipe;
use crate::system;
use base64::Engine as _;
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

/// Столько секунд работы уходит на секунду музыки, пока своих замеров нет.
const FIRST_PACE: f64 = 0.35;
/// С такой видеопамятью все модели живут в ней сразу.
const ROOMY: u64 = 19 << 30;
/// С меньшей включается экономный режим. Карта «на 12 ГБ» сообщает чуть меньше.
const TIGHT: u64 = 23 << 29;
const NO_MEMORY: &str = "Не хватило видеопамяти. Закрой другие программы, которые её занимают, и повтори";
/// Вместо языка: без подсказки Whisper пишет на том языке, на котором поют,
/// а с неверной подсказкой молча переводит песню.
const ANY_LANGUAGE: [&str; 2] = ["transcribe", "nospeech"];

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Gpu {
    pub name: String,
    pub total: u64,
    #[serde(skip)]
    index: u64,
    #[serde(skip)]
    backend: String,
}

struct Running {
    child: Child,
    base: String,
    models: PathBuf,
    saving: bool,
}

pub struct Local {
    program: PathBuf,
    config: PathBuf,
    log: PathBuf,
    /// Скорость этого компьютера, для полосы готовности.
    pace: PathBuf,
    http: reqwest::Client,
    gpu: Mutex<Option<Gpu>>,
    running: Mutex<Option<Running>>,
    /// Памяти однажды не хватило, дальше работаем экономно.
    saving: AtomicBool,
}

impl Local {
    /// `program` — папка движка, `data` — для своих файлов, `log` — журнал.
    pub fn new(program: PathBuf, data: &Path, log: PathBuf) -> Self {
        Self {
            program,
            config: data.join("engine.json"),
            pace: data.join("pace"),
            log,
            http: reqwest::Client::builder().no_proxy().connect_timeout(Duration::from_secs(5)).build().expect("HTTP-клиент"),
            gpu: Mutex::default(),
            running: Mutex::default(),
            saving: AtomicBool::new(false),
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(self.program.join(format!("audiocpp_server{}", std::env::consts::EXE_SUFFIX)));
        command.current_dir(&self.program).stdin(Stdio::null()).kill_on_drop(true);
        system::quiet(&mut command);
        command
    }

    /// Видеокарта, на которой будет считать движок. Ответ запоминается.
    pub async fn gpu(&self) -> Result<Gpu, String> {
        let mut known = self.gpu.lock().await;
        if let Some(gpu) = known.as_ref() {
            return Ok(gpu.clone());
        }
        let output = self.command().args(["--list-devices", "--json"]).stderr(Stdio::null()).output();
        let output = tokio::time::timeout(Duration::from_secs(20), output).await.map_err(|_| "Движок не отвечает".to_string())?;
        let output = output.map_err(|error| format!("Движок не запускается: {error}"))?;
        let gpu = best_gpu(&String::from_utf8_lossy(&output.stdout)).ok_or("Не нашлась видеокарта с поддержкой Vulkan. Обнови драйвер видеокарты")?;
        *known = Some(gpu.clone());
        Ok(gpu)
    }

    /// Запускает движок, если он ещё не работает.
    async fn ensure(&self, running: &mut Option<Running>, models: &Path, cancel: &AtomicBool) -> Result<String, RunError> {
        let saving = self.saving.load(Ordering::Relaxed);
        if let Some(now) = running.as_mut() {
            if matches!(now.child.try_wait(), Ok(None)) && now.models == models && now.saving == saving {
                return Ok(now.base.clone());
            }
        }
        stop(running).await;
        let gpu = self.gpu().await?;
        let port = std::net::TcpListener::bind("127.0.0.1:0").and_then(|socket| socket.local_addr()).map_err(|error| error.to_string())?.port();
        let failed = |error: std::io::Error| format!("Движок не запускается: {error}");
        let threads = std::thread::available_parallelism().map_or(4, |count| (count.get() / 2).clamp(2, 8));
        std::fs::write(&self.config, config(&gpu, models, port, threads, saving).to_string()).map_err(failed)?;
        let log = std::fs::File::create(&self.log).map_err(failed)?;
        let errors = log.try_clone().map_err(failed)?;
        let mut child = system::spawn_tied(self.command().arg("--config").arg(&self.config).stdout(log).stderr(errors)).map_err(failed)?;
        let base = format!("http://127.0.0.1:{port}");
        let started = Instant::now();
        loop {
            if self.http.get(format!("{base}/health")).send().await.is_ok_and(|reply| reply.status().is_success()) {
                break;
            }
            if cancel.load(Ordering::Relaxed) {
                return Err(RunError::Cancelled);
            }
            if !matches!(child.try_wait(), Ok(None)) || started.elapsed() > Duration::from_secs(60) {
                return Err(RunError::Failed(format!("Движок не запустился. Причина в журнале: {}", self.log.display())));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        *running = Some(Running { child, base: base.clone(), models: models.into(), saving });
        Ok(base)
    }

    /// Один запрос к движку. Отмена закрывает процесс: прервать счёт иначе
    /// нельзя, а новый запуск занимает около трёх секунд.
    async fn call(&self, models: &Path, path: &str, body: &Value, cancel: &AtomicBool) -> Result<Vec<u8>, RunError> {
        let mut running = self.running.lock().await;
        let base = self.ensure(&mut running, models, cancel).await?;
        let request = async {
            let reply = self.http.post(format!("{base}{path}")).json(body).send().await?;
            Ok::<_, reqwest::Error>((reply.status().is_success(), reply.bytes().await?))
        };
        let reply = tokio::select! {
            reply = request => reply,
            () = cancelled(cancel) => {
                stop(&mut running).await;
                return Err(RunError::Cancelled);
            }
        };
        match reply {
            Ok((true, bytes)) => Ok(bytes.to_vec()),
            Ok((false, bytes)) => {
                let reply: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                let message = reply["error"]["message"].as_str().unwrap_or("неизвестная ошибка");
                if !is_memory(message) {
                    return Err(RunError::Failed(format!("Ошибка движка: {message}")));
                }
                stop(&mut running).await;
                Err(self.save_memory(NO_MEMORY.into()))
            }
            // процесс упал: на небольшой карте чаще всего от нехватки памяти
            Err(_) => {
                stop(&mut running).await;
                if is_memory(&std::fs::read_to_string(&self.log).unwrap_or_default()) {
                    return Err(self.save_memory(NO_MEMORY.into()));
                }
                let message = format!("Движок неожиданно закрылся. Причина в журнале: {}", self.log.display());
                let roomy = self.gpu().await.is_ok_and(|gpu| gpu.total >= ROOMY);
                Err(if roomy { RunError::Lost(message) } else { self.save_memory(message) })
            }
        }
    }

    /// Первая неудача включает экономный режим, и задание начинается заново.
    fn save_memory(&self, message: String) -> RunError {
        if self.saving.swap(true, Ordering::Relaxed) {
            RunError::Failed(message)
        } else {
            RunError::Lost(message)
        }
    }

    async fn ask(&self, models: &Path, path: &str, body: &Value, cancel: &AtomicBool) -> Result<Value, RunError> {
        let bytes = self.call(models, path, body, cancel).await?;
        serde_json::from_slice(&bytes).map_err(|error| RunError::Failed(format!("Непонятный ответ движка: {error}")))
    }

    /// Ноты песни в записи ABC. Звук должен быть в WAV.
    pub async fn notes(&self, models: &Path, sound: &Path, cancel: &AtomicBool) -> Result<String, RunError> {
        let reply = self.ask(models, "/v1/tasks/run", &json!({"model": "sheet", "request": {"audio": sound}}), cancel).await?;
        Ok(reply["text"].as_str().unwrap_or_default().to_string())
    }

    /// Слова песни со временем. Второй проход нужен, если первый пропустил куплет:
    /// обычно он точнее, но иногда теряет до четверти слов.
    pub async fn words(&self, models: &Path, sound: &Path, cancel: &AtomicBool) -> Result<Vec<crate::hear::Word>, RunError> {
        let mut best = Vec::new();
        for language in ANY_LANGUAGE {
            let body = json!({"model": "words", "file": sound, "language": language, "options": {"return_timestamps": true}});
            let words = crate::hear::words(&self.ask(models, "/v1/audio/transcriptions/details", &body, cancel).await?);
            if words.len() * 7 > best.len() * 8 {
                best = words;
            }
        }
        Ok(best)
    }

    /// Сочиняет ноты для трека с нуля.
    pub async fn score(&self, models: &Path, recipe: &Recipe, seed: u32, cancel: &AtomicBool) -> Result<String, RunError> {
        let mut options = song_options(recipe);
        options["stop_after"] = json!("abc");
        let reply = self.ask(models, "/v1/tasks/run", &json!({"model": "ace", "request": {"text": recipe.caption, "seed": seed, "options": options}}), cancel).await?;
        let score = reply["artifacts"].as_array().into_iter().flatten().find_map(|file| file["payload"].as_str());
        let bytes = score.and_then(|text| base64::engine::general_purpose::STANDARD.decode(text).ok()).unwrap_or_default();
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Исполняет песню и возвращает WAV.
    pub async fn play(&self, models: &Path, recipe: &Recipe, abc: &str, seed: u32, cancel: &AtomicBool) -> Result<Vec<u8>, RunError> {
        let mut options = song_options(recipe);
        if !abc.is_empty() {
            options["abc"] = json!(abc);
        }
        // именно этот адрес ограничивает пики, остальные срезают их с хрипом
        let body = json!({"model": "ace", "input": recipe.caption, "seed": seed, "options": options, "response_format": "wav"});
        let started = Instant::now();
        let sound = self.call(models, "/v1/audio/speech", &body, cancel).await?;
        if !sound.starts_with(b"RIFF") {
            return Err(RunError::Failed("Движок не вернул звук".into()));
        }
        let _ = std::fs::write(&self.pace, format!("{:.3}", started.elapsed().as_secs_f64() / recipe.duration.max(1.0)));
        Ok(sound)
    }

    /// Сколько секунд примерно займёт исполнение.
    pub fn guess(&self, duration: f64) -> f64 {
        let pace = std::fs::read_to_string(&self.pace).ok().and_then(|text| text.trim().parse::<f64>().ok());
        3.0 + duration * pace.filter(|pace| pace.is_finite()).unwrap_or(FIRST_PACE).clamp(0.02, 30.0)
    }

    pub async fn stop(&self) {
        stop(&mut *self.running.lock().await).await;
    }
}

async fn stop(running: &mut Option<Running>) {
    if let Some(mut running) = running.take() {
        let _ = running.child.kill().await;
    }
}

pub async fn cancelled(cancel: &AtomicBool) {
    while !cancel.load(Ordering::Relaxed) {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn is_memory(text: &str) -> bool {
    let text = text.to_lowercase();
    ["out of memory", "outofdevicememory", "insufficient_memory", "failed to allocate", "allocation failed", "bad_alloc", "not enough memory"].iter().any(|sign| text.contains(sign))
}

fn song_options(recipe: &Recipe) -> Value {
    let mut options = json!({"duration_sec": recipe.duration});
    if !recipe.lyrics.is_empty() {
        options["lyrics"] = json!(recipe.lyrics);
        // «en» у нас значит «не кириллица», точный язык движок определит по словам
        options["language"] = json!(if recipe.language == "en" { "auto" } else { &recipe.language });
    }
    options
}

/// Отдельная видеокарта лучше встроенной, большая память лучше маленькой.
fn best_gpu(text: &str) -> Option<Gpu> {
    let list: Value = serde_json::from_str(text.get(text.find('{')?..)?).ok()?;
    let devices = list["devices"].as_array()?.iter().filter(|device| device["backend"] != "cpu" && device["type"] != "cpu");
    let best = devices.max_by_key(|device| (device["type"] == "gpu", device["memory"]["total_bytes"].as_u64()))?;
    Some(Gpu {
        name: best["description"].as_str().unwrap_or("видеокарта").replace("NVIDIA ", "").replace("GeForce ", ""),
        total: best["memory"]["total_bytes"].as_u64().unwrap_or(0),
        index: best["index"].as_u64().unwrap_or(0),
        backend: best["backend"].as_str().unwrap_or("vulkan").into(),
    })
}

fn config(gpu: &Gpu, folder: &Path, port: u16, threads: usize, saving: bool) -> Value {
    let saving = saving || gpu.total < TIGHT;
    let path = |id: &str| MODELS.iter().find(|model| model.id == id).map(|model| folder.join(model.file));
    // мелкие куски звука из экономного режима с этим ускорением на Vulkan местами
    // считаются в двадцать раз дольше
    let ace = if saving { json!({"ace_music.mem_saver_level": "2", "ace_music.vae_implicit_gemm": "false"}) } else { json!({"ace_music.perf_mode": "cuda_perf"}) };
    json!({
        "host": "127.0.0.1", "port": port, "backend": gpu.backend, "device": gpu.index, "threads": threads,
        "lazy_load": true, "max_loaded_models": if saving || gpu.total < ROOMY { 1 } else { MODELS.len() },
        "peak_policy": "lookahead", "ceiling_dbfs": -1,
        "models": [
            {"id": "ace", "family": "ace_music", "path": path("ace"), "task": "gen", "mode": "offline", "session_options": ace},
            {"id": "sheet", "family": "sheetsage2", "path": path("sheet"), "task": "midi", "mode": "offline", "session_options": {"sheetsage2.attention_tile_rows": "1024"}},
            {"id": "words", "family": "crisperwhisper", "path": path("words"), "task": "asr", "mode": "offline"},
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICES: &str = r#"note
{"devices":[{"backend":"vulkan","index":0,"description":"Intel(R) UHD 750","type":"igpu","memory":{"total_bytes":50000000000}},
{"backend":"vulkan","index":1,"description":"NVIDIA GeForce RTX 4060","type":"gpu","memory":{"total_bytes":8589934592}},
{"backend":"cpu","index":0,"description":"CPU","type":"cpu","memory":{"total_bytes":98000000000}}]}"#;

    #[test]
    fn separate_card_is_chosen() {
        let gpu = best_gpu(DEVICES).unwrap();
        assert_eq!((gpu.name.as_str(), gpu.index, gpu.total), ("RTX 4060", 1, 8 << 30));
        assert!(best_gpu(r#"{"devices":[{"backend":"cpu","type":"cpu"}]}"#).is_none());
        assert!(best_gpu("ошибка").is_none());
    }

    #[test]
    fn small_card_gets_the_saving_mode() {
        let mut gpu = best_gpu(DEVICES).unwrap();
        let small = config(&gpu, Path::new("/m"), 9000, 4, false);
        assert_eq!((&small["max_loaded_models"], &small["device"], &small["peak_policy"]), (&json!(1), &json!(1), &json!("lookahead")));
        assert_eq!(small["models"][0]["session_options"], json!({"ace_music.mem_saver_level": "2", "ace_music.vae_implicit_gemm": "false"}));
        assert_eq!(small["models"][1]["path"], json!(Path::new("/m").join("sheetsage2-orig.gguf")));
        gpu.total = 32 << 30;
        let big = config(&gpu, Path::new("/m"), 9000, 4, false);
        assert_eq!((&big["max_loaded_models"], &big["models"][0]["session_options"]["ace_music.perf_mode"]), (&json!(3), &json!("cuda_perf")));
        assert_eq!(config(&gpu, Path::new("/m"), 9000, 4, true)["max_loaded_models"], json!(1));
    }

    #[test]
    fn language_is_given_only_for_words() {
        let mut recipe = Recipe { duration: 60.0, language: "en".into(), ..Recipe::default() };
        assert_eq!(song_options(&recipe), json!({"duration_sec": 60.0}));
        recipe.lyrics = "[Verse]\nLa mañana".into();
        assert_eq!(song_options(&recipe)["language"], json!("auto"));
        recipe.language = "ru".into();
        assert_eq!(song_options(&recipe)["language"], json!("ru"));
        assert!(is_memory("vk::Device::allocateMemory: ErrorOutOfDeviceMemory") && !is_memory("bad request"));
    }
}
