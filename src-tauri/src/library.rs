//! Библиотека: звук лежит обычными файлами, описания и ноты — в скрытой папке рядом.

use crate::score::Song;
use crate::system;
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

pub const AUDIO_EXTENSIONS: &[&str] = &["flac", "mp3", "wav", "ogg", "m4a"];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Track {
    pub id: String,
    pub title: String,
    /// Жанр словами, как он показан в списке.
    pub style: String,
    /// Готовый стиль из styles.json, пусто для своего описания.
    pub style_id: String,
    /// `ace`, `yue2` или пусто для добавленного файла.
    pub engine: String,
    pub idea: String,
    pub caption: String,
    pub lyrics: String,
    /// Язык слов, например `ru`.
    pub language: String,
    pub bpm: u32,
    pub key: String,
    pub seed: u32,
    /// Длительность, которую просили у модели.
    pub asked_duration: f64,
    pub abc: String,
    pub duration: f64,
    pub peaks: Vec<u8>,
    /// Путь внутри папки библиотеки.
    pub file: String,
    /// Для кавера: название исходной песни и её номер в библиотеке.
    pub source: String,
    pub source_id: String,
    /// Миллисекунды с 1970 года.
    pub created: i64,
    pub fav: bool,
}

pub type SharedRoot = Arc<RwLock<PathBuf>>;

pub struct Library {
    /// Папку можно сменить на ходу, сервер звука смотрит в ту же.
    root: SharedRoot,
}

impl Library {
    pub fn open(root: PathBuf) -> Result<Self, String> {
        system::take_over(&root.join(".vsuno"), &root.join(".vsunu"));
        for folder in ["tracks", "songs", "tmp"] {
            std::fs::create_dir_all(root.join(".vsunu").join(folder))
                .map_err(|error| format!("Не удалось создать папку {}: {error}", root.display()))?;
        }
        system::hide(&root.join(".vsunu"));
        Ok(Self { root: Arc::new(RwLock::new(root)) })
    }

    /// Переходит в другую папку. С `take` копирует туда свои треки; старая папка
    /// в любом случае остаётся как была.
    pub fn move_to(&self, root: PathBuf, take: bool) -> Result<(), String> {
        let new = Self::open(root)?;
        let probe = new.tmp("probe");
        std::fs::write(&probe, "").and_then(|()| std::fs::remove_file(&probe)).map_err(|error| format!("В эту папку нельзя записывать: {error}"))?;
        for track in if take { self.list() } else { Vec::new() } {
            let pairs = [(self.path(&track), new.path(&track)), (self.record(&track.id)?, new.record(&track.id)?), (self.json("songs", &track.id)?, new.json("songs", &track.id)?)];
            for (from, to) in pairs.into_iter().filter(|(from, to)| from.is_file() && !to.exists()) {
                std::fs::copy(&from, &to).map_err(|error| format!("Не удалось скопировать «{}»: {error}", track.title))?;
            }
        }
        *self.root.write().unwrap() = new.root();
        Ok(())
    }

    pub fn shared_root(&self) -> SharedRoot {
        self.root.clone()
    }

    pub fn root(&self) -> PathBuf {
        self.root.read().unwrap().clone()
    }

    pub fn tmp(&self, name: &str) -> PathBuf {
        self.root().join(".vsunu/tmp").join(name)
    }

    fn record(&self, id: &str) -> Result<PathBuf, String> {
        self.json("tracks", id)
    }

    fn json(&self, folder: &str, id: &str) -> Result<PathBuf, String> {
        // id приходит из окна и становится именем файла
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err("Неверный номер трека".into());
        }
        Ok(self.root().join(".vsunu").join(folder).join(format!("{id}.json")))
    }

    /// Все треки, новые сверху. Записи без файла звука пропускаются.
    pub fn list(&self) -> Vec<Track> {
        let Ok(entries) = std::fs::read_dir(self.root().join(".vsunu/tracks")) else { return Vec::new() };
        let mut tracks: Vec<Track> = entries
            .flatten()
            .filter(|entry| entry.path().extension() == Some(OsStr::new("json")))
            .filter_map(|entry| serde_json::from_slice(&std::fs::read(entry.path()).ok()?).ok())
            .filter(|track: &Track| !track.file.is_empty() && self.root().join(&track.file).is_file())
            .collect();
        tracks.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| b.id.cmp(&a.id)));
        tracks
    }

    pub fn get(&self, id: &str) -> Result<Track, String> {
        let bytes = std::fs::read(self.record(id)?).map_err(|_| "Трек не найден".to_string())?;
        serde_json::from_slice(&bytes).map_err(|error| format!("Запись трека повреждена: {error}"))
    }

    pub fn save(&self, track: &Track) -> Result<(), String> {
        write(&self.record(&track.id)?, serde_json::to_vec_pretty(track)).map_err(|error| format!("Не удалось сохранить трек: {error}"))
    }

    /// Ноты и слова песни для каверов, вместе с правками человека.
    pub fn song(&self, id: &str) -> Option<Song> {
        serde_json::from_slice(&std::fs::read(self.json("songs", id).ok()?).ok()?).ok()
    }

    pub fn forget_song(&self, id: &str) -> Result<(), String> {
        match std::fs::remove_file(self.json("songs", id)?) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(format!("Не удалось убрать старые ноты: {error}")),
            _ => Ok(()),
        }
    }

    pub fn save_song(&self, id: &str, song: &Song) -> Result<(), String> {
        write(&self.json("songs", id)?, serde_json::to_vec(song)).map_err(|error| format!("Не удалось сохранить ноты: {error}"))
    }

    pub fn path(&self, track: &Track) -> PathBuf {
        self.root().join(&track.file)
    }

    pub fn rename(&self, id: &str, title: &str) -> Result<Track, String> {
        let title = title.trim();
        if title.is_empty() {
            return Err("Название не может быть пустым".into());
        }
        let mut track = self.get(id)?;
        let extension = Path::new(&track.file).extension().and_then(OsStr::to_str).unwrap_or("flac").to_string();
        let file = file_name(title, id, &extension);
        system::rename(&self.path(&track), &self.root().join(&file)).map_err(|error| format!("Не удалось переименовать файл: {error}"))?;
        track.title = title.to_string();
        track.file = file;
        self.save(&track)?;
        Ok(track)
    }

    /// Переносит трек в корзину системы.
    pub async fn trash(&self, id: &str) -> Result<(), String> {
        let track = self.get(id)?;
        let paths = [self.path(&track), self.json("songs", id)?, self.record(id)?];
        system::trash(paths.into_iter().filter(|path| path.exists()).collect()).await
    }
}

/// Пишет рядом и переименовывает, чтобы сбой не оставил половину файла.
fn write(path: &Path, bytes: serde_json::Result<Vec<u8>>) -> std::io::Result<()> {
    let partial = path.with_extension("part");
    std::fs::write(&partial, bytes?)?;
    system::rename(&partial, path)
}

pub fn new_id() -> String {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = chrono::Utc::now().timestamp_millis() as u64;
    let id = LAST.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |last| Some(now.max(last + 1))).map_or(now, |last| now.max(last + 1));
    format!("{id:x}")
}

pub fn file_name(title: &str, id: &str, extension: &str) -> String {
    let clean: String = title.chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { ' ' } else { c }).take(80).collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean = clean.trim_matches(['.', ' ']);
    let short = &id[id.len().saturating_sub(5)..];
    format!("{} [{short}].{extension}", if clean.is_empty() { "Трек" } else { clean })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_names_are_safe() {
        let ids: std::collections::HashSet<_> = (0..500).map(|_| new_id()).collect();
        assert_eq!(ids.len(), 500);
        assert_eq!(file_name("../Дед: и/Волга?", "abc12345", "flac"), "Дед и Волга [12345].flac");
        assert_eq!(file_name("...", "abc12345", "mp3"), "Трек [12345].mp3");
    }

    #[test]
    fn tracks_are_saved_renamed_and_sorted() {
        let root = std::env::temp_dir().join(format!("vsunu_library_{}", std::process::id()));
        let library = Library::open(root.clone()).unwrap();
        for (id, created) in [("aaaaa1", 1), ("aaaaa2", 2)] {
            let file = file_name("Песня", id, "flac");
            std::fs::write(root.join(&file), b"x").unwrap();
            library.save(&Track { id: id.into(), title: "Песня".into(), file, created, ..Track::default() }).unwrap();
        }
        assert_eq!(library.list().iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["aaaaa2", "aaaaa1"]);
        let renamed = library.rename("aaaaa1", "Новая").unwrap();
        assert!(library.path(&renamed).is_file() && renamed.file.starts_with("Новая ["));
        assert!(library.get("../aaaaa1").is_err());
        library.save_song("aaaaa1", &Song { bpm: 95, ..Song::default() }).unwrap();
        assert_eq!((library.song("aaaaa1").unwrap().bpm, library.song("aaaaa2")), (95, None));

        // новая папка: сначала пустая, потом с копией треков; старая не меняется
        let other = root.with_extension("other");
        library.move_to(other.clone(), false).unwrap();
        assert!(library.list().is_empty() && library.root() == other);
        library.move_to(root.clone(), false).unwrap();
        library.move_to(other.clone(), true).unwrap();
        assert_eq!((library.list().len(), library.song("aaaaa1").unwrap().bpm), (2, 95));
        library.move_to(root.clone(), false).unwrap();
        assert_eq!(library.list().len(), 2);
        assert!(library.move_to(root.join(&renamed.file), true).is_err() && library.root() == root);
        std::fs::remove_dir_all(other).unwrap();

        // записи прежней версии, где папка называлась по-другому
        std::fs::rename(root.join(".vsunu"), root.join(".vsuno")).unwrap();
        let library = Library::open(root.clone()).unwrap();
        assert!(library.list().len() == 2 && !root.join(".vsuno").exists());

        std::fs::remove_file(library.path(&renamed)).unwrap();
        assert_eq!(library.list().len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }
}
