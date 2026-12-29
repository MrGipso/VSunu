// в Windows у готовой программы нет чёрного окна консоли
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audio;
mod comfy;
mod hear;
mod library;
mod local;
mod media_server;
mod models;
mod recipe;
mod score;
mod settings;
mod setup;
mod system;

use app::App;
use library::{Library, Track};
use recipe::{CoverRequest, Request};
use score::Song;
use serde_json::{json, Value};
use settings::Settings;
use setup::Setup;
use std::path::PathBuf;
use std::process::Child;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{Emitter, Manager, RunEvent, State};

/// То, что нужно только окну, но не очереди.
struct Shell {
    media_base: String,
    settings_file: PathBuf,
    comfy_log: PathBuf,
    licenses: PathBuf,
    /// Выбранная папка с треками, если при запуске её не нашлось.
    lost_music: String,
    /// ComfyUI, который запустили мы сами.
    comfy: Mutex<Option<Child>>,
    /// Каких моделей не хватает; пусто, пока ComfyUI не проверен.
    missing: Mutex<Option<Value>>,
}

type AppState<'a> = State<'a, Arc<App>>;

#[tauri::command]
fn load(app: AppState, shell: State<Shell>) -> Value {
    json!({
        "tracks": app.library.list(),
        "queue": app.queue_view(),
        "styles": recipe::styles_json(),
        "settings": *app.settings.read().unwrap(),
        "media": shell.media_base,
        "folder": app.library.root(),
        "lost_folder": shell.lost_music,
    })
}

#[tauri::command]
async fn status(app: AppState<'_>, shell: State<'_, Shell>) -> Result<Value, String> {
    if app.builtin() {
        let gpu = app.local.gpu().await.ok();
        let missing = json!({"yue2": ["YuE2"], "brief": ["Gemma"]});
        return Ok(json!({"builtin": true, "online": models::ready(&app.models()), "gpu": gpu, "missing": missing}));
    }
    let base = app.base();
    let Ok(stats) = app.comfy.get(&base, "/system_stats").await else {
        *shell.missing.lock().unwrap() = None;
        let mut child = shell.comfy.lock().unwrap();
        let exited = child.as_mut().is_some_and(|child| !matches!(child.try_wait(), Ok(None)));
        if exited {
            *child = None;
        }
        return Ok(json!({"online": false, "starting": child.is_some(), "failed": exited, "log": shell.comfy_log}));
    };
    let known = shell.missing.lock().unwrap().clone();
    let missing = match known {
        Some(missing) => missing,
        None => {
            let missing = missing_models(&app, &base).await?;
            *shell.missing.lock().unwrap() = Some(missing.clone());
            missing
        }
    };
    let device = &stats["devices"][0];
    let name = device["name"].as_str().unwrap_or_default();
    let name = name.split(" : ").next().unwrap_or(name).replace("cuda:0 ", "").replace("NVIDIA GeForce ", "");
    Ok(json!({"online": true, "gpu": name, "total": device["vram_total"], "free": device["vram_free"], "missing": missing}))
}

async fn missing_models(app: &App, base: &str) -> Result<Value, String> {
    let mut missing = json!({});
    for part in ["ace", "yue2", "brief", "listen"] {
        let mut absent = Vec::new();
        for (folder, file) in recipe::required_models(part) {
            let files = app.comfy.get(base, &format!("/models/{folder}")).await?;
            if !files.as_array().is_some_and(|files| files.iter().any(|known| known.as_str() == Some(&file))) {
                absent.push(format!("{folder}/{file}"));
            }
        }
        missing[part] = json!(absent);
    }
    Ok(missing)
}

#[tauri::command]
async fn start_comfy(app: AppState<'_>, shell: State<'_, Shell>) -> Result<(), String> {
    let (command, folder) = {
        let settings = app.settings.read().unwrap();
        (settings.comfy_command.clone(), settings.comfy_program().and_then(|program| program.parent().map(PathBuf::from)))
    };
    if command.is_empty() {
        return Err("В настройках не указана команда запуска ComfyUI".into());
    }
    if app.comfy.get(&app.base(), "/system_stats").await.is_ok() {
        return Ok(());
    }
    let mut child = shell.comfy.lock().unwrap();
    if child.as_mut().is_some_and(|child| matches!(child.try_wait(), Ok(None))) {
        return Ok(());
    }
    let log = std::fs::File::create(&shell.comfy_log).map_err(|error| format!("Не удалось создать журнал: {error}"))?;
    let errors = log.try_clone().map_err(|error| error.to_string())?;
    let started = system::start_shell(&command, folder.as_deref(), log, errors);
    *child = Some(started.map_err(|error| format!("Не удалось запустить ComfyUI: {error}"))?);
    Ok(())
}

#[tauri::command]
fn save_settings(app: AppState, shell: State<Shell>, settings: Settings) -> Result<Settings, String> {
    let settings = settings.checked()?;
    settings.save(&shell.settings_file)?;
    *app.settings.write().unwrap() = settings.clone();
    *shell.missing.lock().unwrap() = None;
    Ok(settings)
}

#[tauri::command]
async fn setup_view(app: AppState<'_>, setup: State<'_, Arc<Setup>>) -> Result<Value, String> {
    Ok(setup.view(&app).await)
}

#[tauri::command]
fn choose_models(app: AppState, setup: State<Arc<Setup>>, shell: State<Shell>, path: PathBuf) -> Result<Settings, String> {
    if setup.busy() {
        return Err("Сначала поставь скачивание на паузу".into());
    }
    let settings = Settings { models: setup::models_folder(path).display().to_string(), ..app.settings.read().unwrap().clone() };
    settings.save(&shell.settings_file)?;
    *app.settings.write().unwrap() = settings.clone();
    Ok(settings)
}

/// Новая папка для треков. С `take` текущие треки копируются туда же.
#[tauri::command]
async fn choose_music(app: AppState<'_>, shell: State<'_, Shell>, path: PathBuf, take: bool) -> Result<Settings, String> {
    if app.busy() {
        return Err("Сначала дождись, пока закончится очередь".into());
    }
    let (worker, folder) = (app.inner().clone(), path.clone());
    tokio::task::spawn_blocking(move || worker.library.move_to(folder, take)).await.map_err(|error| error.to_string())??;
    let settings = Settings { music: path.display().to_string(), ..app.settings.read().unwrap().clone() };
    settings.save(&shell.settings_file)?;
    *app.settings.write().unwrap() = settings.clone();
    Ok(settings)
}

#[tauri::command]
fn download_models(window: tauri::AppHandle, app: AppState, setup: State<Arc<Setup>>) {
    let (app, setup) = (app.inner().clone(), setup.inner().clone());
    tauri::async_runtime::spawn(async move {
        setup.download(&app, |event, data| drop(window.emit(event, data))).await;
    });
}

#[tauri::command]
fn pause_download(setup: State<Arc<Setup>>) {
    setup.pause();
}

#[tauri::command]
async fn try_engine(app: AppState<'_>) -> Result<f64, String> {
    setup::try_engine(&app).await
}

/// Открывает только известные адреса, окно не может подставить свой.
#[tauri::command]
fn open_link(shell: State<Shell>, name: String) -> Result<(), String> {
    match name.as_str() {
        "ace" => system::open("https://acemusic.ai".as_ref()),
        "sheet" => system::open("https://huggingface.co/m-a-p/SheetSage2".as_ref()),
        "whisper" => system::open("https://huggingface.co/openai/whisper-large-v3-turbo".as_ref()),
        "engine" => system::open("https://github.com/0xShug0/audio.cpp".as_ref()),
        "licenses" => system::open(shell.licenses.as_os_str()),
        _ => Err("Неизвестная ссылка".into()),
    }
}

#[tauri::command]
fn create(app: AppState, request: Request) -> Result<(), String> {
    app.create(request)
}

#[tauri::command]
async fn write_brief(app: AppState<'_>, request: Request) -> Result<Value, String> {
    app.write_brief(request).await
}

#[tauri::command]
fn more_like(app: AppState, id: String) -> Result<(), String> {
    app.more_like(&id)
}

#[tauri::command]
fn cancel(app: AppState, id: String) {
    app.cancel(&id);
}

#[tauri::command]
fn retry(app: AppState, id: String) {
    app.retry(&id);
}

#[tauri::command]
fn open_song(app: AppState, id: String) -> Result<Option<Song>, String> {
    app.open_song(&id)
}

#[tauri::command]
fn save_song(app: AppState, id: String, song: Song) -> Result<(), String> {
    app.library.save_song(&id, &song)
}

#[tauri::command]
fn stop_listening(app: AppState, id: String) {
    app.stop_listening(&id);
}

/// Снимает ноты и слова заново, правки пропадают.
#[tauri::command]
fn forget_song(app: AppState, id: String) -> Result<Option<Song>, String> {
    app.library.forget_song(&id)?;
    app.open_song(&id)
}

#[tauri::command]
fn make_covers(app: AppState, request: CoverRequest) -> Result<(), String> {
    app.make_covers(request)
}

#[tauri::command]
async fn new_words(app: AppState<'_>, song: Song, theme: String) -> Result<Song, String> {
    app.new_words(song, &theme).await
}

#[tauri::command]
fn set_fav(app: AppState, id: String, fav: bool) -> Result<Track, String> {
    let mut track = app.library.get(&id)?;
    track.fav = fav;
    app.library.save(&track)?;
    Ok(track)
}

#[tauri::command]
fn rename(app: AppState, id: String, title: String) -> Result<Track, String> {
    app.library.rename(&id, &title)
}

#[tauri::command]
async fn trash(app: AppState<'_>, id: String) -> Result<(), String> {
    app.library.trash(&id).await
}

#[tauri::command]
async fn import(app: AppState<'_>, paths: Vec<PathBuf>) -> Result<Vec<String>, String> {
    app.import(paths).await
}

#[tauri::command]
async fn export(app: AppState<'_>, id: String, path: PathBuf) -> Result<(), String> {
    app.export(&id, &path).await
}

#[tauri::command]
fn open_folder(app: AppState) -> Result<(), String> {
    system::open(app.library.root().as_os_str())
}

fn setup(tauri: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let paths = tauri.path();
    let settings_file = paths.app_config_dir()?.join("settings.json");
    let settings = Settings::load(&settings_file);
    let usual = paths.audio_dir()?.join("VSunu");
    system::take_over(&paths.audio_dir()?.join("VSuno"), &usual);
    // выбранная папка могла остаться на отключённом диске
    let chosen = Some(PathBuf::from(&settings.music)).filter(|folder| folder.is_dir()).and_then(|folder| Library::open(folder).ok());
    let lost_music = if chosen.is_none() { settings.music.clone() } else { String::new() };
    let library = match chosen {
        Some(library) => library,
        None => Library::open(usual)?,
    };
    let logs = paths.app_log_dir()?;
    std::fs::create_dir_all(&logs)?;
    let data = paths.app_local_data_dir()?;
    let (engine, licenses) = if cfg!(debug_assertions) {
        let project = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
        (project.join("engine").join(std::env::consts::OS), project.join("licenses"))
    } else {
        let resources = paths.resource_dir()?;
        (resources.join("engine"), resources.join("licenses"))
    };
    system::find_ffmpeg(&engine);
    let local = local::Local::new(engine, &data, logs.join("engine.log"));
    let server = media_server::MediaServer::bind(library.shared_root())?;
    tauri.manage(Shell {
        media_base: server.base_url()?,
        settings_file: settings_file.clone(),
        comfy_log: logs.join("comfyui.log"),
        licenses,
        lost_music,
        comfy: Mutex::default(),
        missing: Mutex::default(),
    });
    tauri::async_runtime::spawn(server.serve());

    let window = tauri.handle().clone();
    let emit = Box::new(move |event: &str, data: Value| {
        let _ = window.emit(event, data);
    });
    let app = Arc::new(App::new(library, settings, local, data.join("models"), emit));
    tauri.manage(app.clone());
    tauri.manage(Arc::new(Setup::default()));
    tauri::async_runtime::spawn(async move { app.work().await });
    Ok(())
}

/// Останавливает своё задание, а ComfyUI — только если запускали его сами и он свободен.
fn shutdown(handle: &tauri::AppHandle) {
    let (app, shell) = (handle.state::<Arc<App>>(), handle.state::<Shell>());
    let child = shell.comfy.lock().unwrap().take();
    tauri::async_runtime::block_on(async {
        let _ = tokio::time::timeout(Duration::from_secs(4), app.stop_running()).await;
        let Some(child) = child else { return };
        for _ in 0..10 {
            if app.comfy.is_idle(&app.base()).await {
                system::stop_shell(&child);
                return;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    });
}

fn main() {
    system::adopt_old_name();
    system::prepare();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(setup)
        .invoke_handler(tauri::generate_handler![
            load, status, start_comfy, save_settings, setup_view, choose_models, choose_music, download_models, pause_download, try_engine, open_link, create, write_brief, more_like, cancel, retry, open_song, save_song, stop_listening, forget_song, make_covers, new_words, set_fav, rename, trash, import, export, open_folder
        ])
        .build(tauri::generate_context!())
        .expect("не удалось открыть окно")
        .run(|handle, event| {
            if let RunEvent::Exit = event {
                shutdown(handle);
            }
        });
}
