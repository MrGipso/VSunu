//! Модели для встроенного движка: что скачать, докачка и проверка файлов.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Другой адрес для скачивания, если Hugging Face недоступен.
const MIRROR: &str = "VSUNU_MIRROR";
/// Список проверенных файлов, лежит рядом с моделями.
const CHECKED: &str = "vsunu-models.json";
/// Столько места на диске должно остаться после скачивания.
const RESERVE: u64 = 1 << 30;
/// Столько попыток подряд без единого нового байта, потом остановка.
const ATTEMPTS: u32 = 8;

pub struct Model {
    pub id: &'static str,
    pub label: &'static str,
    pub file: &'static str,
    /// Путь на Hugging Face вместе с точной версией.
    pub path: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

pub const MODELS: [Model; 3] = [
    Model {
        id: "ace",
        label: "ACE Music, делает музыку",
        file: "ace-music-v1-flash-q8_0.gguf",
        path: "audio-cpp/ACE-Music-V1-Flash-GGUF/resolve/61ee69f3f79198fad2618a53cb94059f6c5697f7/ace-music-v1-flash-q8_0.gguf",
        size: 6_772_988_896,
        sha256: "3b4269826d5229b4a7dfa0dabc31fed0a88217a99372372e7e0062f343fba2c6",
    },
    Model {
        id: "sheet",
        label: "SheetSage2, снимает мелодию и аккорды",
        file: "sheetsage2-orig.gguf",
        path: "audio-cpp/SheetSage2-GGUF/resolve/4e88814450385334524e50df43724af583f74206/sheetsage2-orig.gguf",
        size: 2_708_224_256,
        sha256: "d858bfdf5ac7be16261ac6ee38754d6fca502149131b44a5262b4039fb72876e",
    },
    Model {
        id: "words",
        label: "Whisper, слушает слова",
        file: "whisper-large-v3-turbo-q8_0.gguf",
        path: "amx-community/whisper-large-v3-turbo-GGUF/resolve/f9fa6fb36f38952b8d7fcce6e2272ae7429c78ea/whisper-large-v3-turbo-q8_0.gguf",
        size: 934_337_536,
        sha256: "434011140e91986a1964ca43bbab8568db40f7d53ffe7928daca94fb651c82b3",
    },
];

pub fn total() -> u64 {
    MODELS.iter().map(|model| model.size).sum()
}

#[derive(Debug, PartialEq)]
pub enum Stop {
    /// Человек нажал «Пауза».
    Paused,
    Failed(String),
}

/// Ход скачивания для окна.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Step {
    pub label: String,
    /// `check` — сверка файла, `load` — скачивание, `retry` — связь пропала.
    pub kind: &'static str,
    /// Готовые байты всех моделей вместе.
    pub done: u64,
}

fn size_of(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |file| file.len())
}

fn part(folder: &Path, model: &Model) -> PathBuf {
    folder.join(format!("{}.part", model.file))
}

#[derive(Default, Serialize, Deserialize)]
struct Checked(BTreeMap<String, String>);

impl Checked {
    fn load(folder: &Path) -> Self {
        crate::system::take_over(&folder.join("vsuno-models.json"), &folder.join(CHECKED));
        std::fs::read(folder.join(CHECKED)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    fn has(&self, folder: &Path, model: &Model) -> bool {
        size_of(&folder.join(model.file)) == model.size && self.0.get(model.file).is_some_and(|sum| sum == model.sha256)
    }

    fn add(&mut self, folder: &Path, model: &Model) -> Result<(), String> {
        self.0.insert(model.file.into(), model.sha256.into());
        let bytes = serde_json::to_vec_pretty(self).map_err(|error| error.to_string())?;
        std::fs::write(folder.join(CHECKED), bytes).map_err(|error| no_write(&error))
    }
}

/// Все модели на месте и проверены.
pub fn ready(folder: &Path) -> bool {
    let checked = Checked::load(folder);
    MODELS.iter().all(|model| checked.has(folder, model))
}

/// Сколько байт уже лежит в папке, считая недокачанное.
pub fn present(folder: &Path) -> u64 {
    let of = |model: &Model| match size_of(&folder.join(model.file)) {
        size if size == model.size => size,
        _ => size_of(&part(folder, model)).min(model.size),
    };
    MODELS.iter().map(of).sum()
}

/// Свободное место на диске, где лежит или появится папка.
pub fn free_space(folder: &Path) -> Option<u64> {
    let existing = folder.ancestors().find(|path| path.exists())?;
    crate::system::free_bytes(existing)
}

fn no_write(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::StorageFull => "На диске кончилось место. Освободи его или выбери другую папку".into(),
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem => "В эту папку нельзя записывать. Выбери другую".into(),
        _ => format!("Не удалось записать файл: {error}"),
    }
}

/// Скачивает недостающее. Прерванное скачивание продолжается с того же места.
pub async fn download(folder: &Path, pause: &Arc<AtomicBool>, show: impl FnMut(Step)) -> Result<(), Stop> {
    let mirror = std::env::var(MIRROR).unwrap_or_else(|_| "https://huggingface.co".into());
    fetch_all(&MODELS, mirror.trim_end_matches('/'), folder, pause, show).await
}

async fn fetch_all(models: &[Model], base: &str, folder: &Path, pause: &Arc<AtomicBool>, mut show: impl FnMut(Step)) -> Result<(), Stop> {
    std::fs::create_dir_all(folder).map_err(|error| Stop::Failed(no_write(&error)))?;
    let missing: u64 = models.iter().filter(|model| size_of(&folder.join(model.file)) != model.size).map(|model| model.size - size_of(&part(folder, model)).min(model.size)).sum();
    if missing > 0 && free_space(folder).is_some_and(|free| free < missing + RESERVE) {
        return Err(Stop::Failed(format!("На диске мало места: нужно ещё {:.1} ГБ. Освободи его или выбери другую папку", (missing + RESERVE) as f64 / 1e9)));
    }
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .build()
        .map_err(|error| Stop::Failed(error.to_string()))?;
    let mut checked = Checked::load(folder);
    let mut before = 0;
    for model in models {
        if !checked.has(folder, model) {
            let mut tell = |kind: &'static str, done: u64| show(Step { label: model.label.into(), kind, done: before + done });
            fetch(&http, model, base, folder, pause, &mut tell).await?;
            checked.add(folder, model).map_err(Stop::Failed)?;
        }
        before += model.size;
    }
    Ok(())
}

async fn fetch(http: &reqwest::Client, model: &Model, base: &str, folder: &Path, pause: &Arc<AtomicBool>, tell: &mut impl FnMut(&'static str, u64)) -> Result<(), Stop> {
    let (target, part) = (folder.join(model.file), part(folder, model));
    let write = |error: std::io::Error| Stop::Failed(no_write(&error));
    // готовый файл от другой программы: достаточно сверить
    if size_of(&target) == model.size && sum(&read(&target, pause, |done| tell("check", done)).await?) == model.sha256 {
        return Ok(());
    }
    if size_of(&part) > model.size {
        std::fs::remove_file(&part).map_err(write)?;
    }
    let mut done = size_of(&part);
    let mut hash = if done > 0 { read(&part, pause, |done| tell("check", done)).await? } else { Sha256::new() };
    let (mut failures, mut broken) = (0, 0);
    loop {
        let start = done;
        let problem = if done < model.size { append(http, &format!("{base}/{}", model.path), &part, model.size, &mut done, &mut hash, pause, tell).await? } else { None };
        if done == model.size {
            if sum(&hash) == model.sha256 {
                return crate::system::rename(&part, &target).map_err(write);
            }
            // испорченный файл качается заново, но не бесконечно
            std::fs::remove_file(&part).map_err(write)?;
            (done, hash, broken) = (0, Sha256::new(), broken + 1);
            if broken > 1 {
                return Err(Stop::Failed(format!("Файл «{}» приходит повреждённым. Попробуй позже", model.file)));
            }
            continue;
        }
        failures = if done > start { 1 } else { failures + 1 };
        if failures >= ATTEMPTS {
            let reason = problem.unwrap_or_else(|| "связь обрывается".into());
            return Err(Stop::Failed(format!("Не удаётся скачать: {reason}. Скачанное сохранено, можно продолжить позже")));
        }
        tell("retry", done);
        let until = std::time::Instant::now() + Duration::from_secs(1 << failures.min(5));
        while std::time::Instant::now() < until {
            if pause.load(Ordering::Relaxed) {
                return Err(Stop::Paused);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

/// Дописывает файл с места остановки. Возвращает причину, если связь пропала.
#[allow(clippy::too_many_arguments)]
async fn append(http: &reqwest::Client, url: &str, part: &Path, size: u64, done: &mut u64, hash: &mut Sha256, pause: &Arc<AtomicBool>, tell: &mut impl FnMut(&'static str, u64)) -> Result<Option<String>, Stop> {
    let request = http.get(url).header("Range", format!("bytes={done}-"));
    let mut reply = match request.send().await {
        Ok(reply) if reply.status().is_success() => reply,
        Ok(reply) => return Ok(Some(format!("сервер ответил {}", reply.status().as_u16()))),
        Err(error) if error.is_connect() || error.is_timeout() => return Ok(Some("нет связи с сервером".into())),
        Err(_) => return Ok(Some("связь обрывается".into())),
    };
    let failed = |error: std::io::Error| Stop::Failed(no_write(&error));
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(part).map_err(failed)?;
    if reply.status().as_u16() != 206 && *done > 0 {
        // сервер не умеет продолжать, начинаем файл сначала
        file.set_len(0).map_err(failed)?;
        *done = 0;
        *hash = Sha256::new();
    }
    loop {
        if pause.load(Ordering::Relaxed) {
            return Err(Stop::Paused);
        }
        let bytes = match tokio::time::timeout(Duration::from_secs(30), reply.chunk()).await {
            Ok(Ok(Some(bytes))) => bytes,
            Ok(Ok(None)) => return Ok(None),
            _ => return Ok(Some("связь обрывается".into())),
        };
        if *done + bytes.len() as u64 > size {
            return Ok(Some("сервер отдал другой файл".into()));
        }
        file.write_all(&bytes).map_err(failed)?;
        hash.update(&bytes);
        *done += bytes.len() as u64;
        tell("load", *done);
    }
}

fn sum(hash: &Sha256) -> String {
    format!("{:x}", hash.clone().finalize())
}

/// Читает файл целиком в сумму, не занимая рабочие потоки.
async fn read(path: &Path, pause: &Arc<AtomicBool>, mut tell: impl FnMut(u64)) -> Result<Sha256, Stop> {
    let done = Arc::new(AtomicU64::new(0));
    let (path, pause, progress) = (path.to_path_buf(), pause.clone(), done.clone());
    let mut task = tokio::task::spawn_blocking(move || {
        let failed = |error: std::io::Error| Stop::Failed(format!("Не удалось прочитать файл: {error}"));
        let mut file = std::fs::File::open(path).map_err(failed)?;
        let (mut hash, mut buffer) = (Sha256::new(), vec![0; 4 << 20]);
        loop {
            if pause.load(Ordering::Relaxed) {
                return Err(Stop::Paused);
            }
            let read = file.read(&mut buffer).map_err(failed)?;
            if read == 0 {
                return Ok(hash);
            }
            hash.update(&buffer[..read]);
            progress.fetch_add(read as u64, Ordering::Relaxed);
        }
    });
    loop {
        tokio::select! {
            result = &mut task => return result.map_err(|error| Stop::Failed(error.to_string()))?,
            () = tokio::time::sleep(Duration::from_millis(200)) => tell(done.load(Ordering::Relaxed)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const BODY: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";

    fn model() -> [Model; 1] {
        [Model { id: "x", label: "Проба", file: "x.gguf", path: "a/x.gguf", size: BODY.len() as u64, sha256: "74e7e5bb9d22d6db26bf76946d40fff3ea9f0346b884fd0694920fccfad15e33" }]
    }

    /// Сервер, который обрывает первые ответы на середине, как плохая связь.
    async fn server(cuts: usize, ranges: bool) -> (String, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let number = seen.fetch_add(1, Ordering::Relaxed);
                let mut head = vec![0; 4096];
                let read = stream.read(&mut head).await.unwrap();
                let head = String::from_utf8_lossy(&head[..read]).to_lowercase();
                let from: usize = if ranges { head.split("bytes=").nth(1).unwrap().split('-').next().unwrap().parse().unwrap() } else { 0 };
                let body = &BODY[from..];
                let status = if ranges { "206 Partial Content" } else { "200 OK" };
                stream.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await.unwrap();
                let end = if number < cuts { body.len().min(10) } else { body.len() };
                stream.write_all(&body[..end]).await.unwrap();
                stream.flush().await.unwrap();
            }
        });
        (base, count)
    }

    fn flag(on: bool) -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(on))
    }

    fn folder(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("vsunu-{name}-{}", crate::library::new_id()));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[tokio::test]
    async fn broken_download_continues_from_the_same_place() {
        let (base, count) = server(2, true).await;
        let folder = folder("resume");
        let mut steps = Vec::new();
        fetch_all(&model(), &base, &folder, &flag(false), |step| steps.push(step)).await.unwrap();
        assert_eq!(std::fs::read(folder.join("x.gguf")).unwrap(), BODY);
        assert_eq!(count.load(Ordering::Relaxed), 3);
        assert!(steps.iter().any(|step| step.kind == "retry") && steps.last().unwrap().done == BODY.len() as u64);
        // второй раз ничего не качается
        fetch_all(&model(), &base, &folder, &flag(false), |_| ()).await.unwrap();
        assert_eq!(count.load(Ordering::Relaxed), 3);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn wrong_part_and_server_without_ranges_are_survived() {
        let (base, _) = server(0, false).await;
        let folder = folder("restart");
        std::fs::write(folder.join("x.gguf.part"), b"zzzz").unwrap();
        fetch_all(&model(), &base, &folder, &flag(false), |_| ()).await.unwrap();
        assert_eq!(std::fs::read(folder.join("x.gguf")).unwrap(), BODY);
        std::fs::remove_dir_all(folder).unwrap();

        // испорченное начало находит проверка суммы, файл качается заново
        let (base, count) = server(0, true).await;
        let folder = self::folder("broken");
        std::fs::write(folder.join("x.gguf.part"), b"zzzz").unwrap();
        fetch_all(&model(), &base, &folder, &flag(false), |_| ()).await.unwrap();
        assert_eq!((std::fs::read(folder.join("x.gguf")).unwrap().as_slice(), count.load(Ordering::Relaxed)), (BODY, 2));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn ready_file_is_only_checked_and_pause_stops() {
        let folder = folder("ready");
        std::fs::write(folder.join("x.gguf"), BODY).unwrap();
        let nowhere = "http://127.0.0.1:9";
        assert_eq!(fetch_all(&model(), nowhere, &folder, &flag(true), |_| ()).await, Err(Stop::Paused));
        fetch_all(&model(), nowhere, &folder, &flag(false), |_| ()).await.unwrap();
        assert!(Checked::load(&folder).has(&folder, &model()[0]));
        std::fs::remove_dir_all(folder).unwrap();
        assert!(free_space(Path::new("/нет/такой/папки")).unwrap() > 0);
    }
}
