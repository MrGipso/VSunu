//! Настройки: каким движком делать музыку и где лежат модели.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Встроенный движок; иначе ComfyUI, который человек поставил сам.
    pub builtin: bool,
    /// Папка с моделями встроенного движка, пусто — обычное место.
    pub models: String,
    /// Папка с треками, пусто — «Музыка/VSunu».
    pub music: String,
    pub comfy_url: String,
    /// Команда запуска ComfyUI, пусто — запускать нечем.
    pub comfy_command: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self { builtin: true, models: String::new(), music: String::new(), comfy_url: "http://127.0.0.1:8188".into(), comfy_command: find_comfy().unwrap_or_default() }
    }
}

/// Где искать Python рядом с ComfyUI. Первый вариант для Windows — из готового архива ComfyUI.
const PYTHONS: &[&str] = if cfg!(windows) { &["python_embeded/python.exe", "venv/Scripts/python.exe", ".venv/Scripts/python.exe"] } else { &["venv/bin/python", ".venv/bin/python"] };

fn python_near(folder: &Path) -> Option<PathBuf> {
    PYTHONS.iter().map(|python| folder.join(python)).find(|python| python.is_file())
}

/// ComfyUI из домашней папки: собранный самим человеком или распакованный из архива.
fn find_comfy() -> Option<String> {
    let home = std::env::home_dir()?;
    ["ComfyUI", "ComfyUI_windows_portable"].iter().find_map(|name| comfy_command(&home.join(name)))
}

fn comfy_command(folder: &Path) -> Option<String> {
    let quote = |path: &Path| if cfg!(windows) { format!("\"{}\"", path.display()) } else { format!("'{}'", path.display().to_string().replace('\'', "'\\''")) };
    let script = folder.join("launch.sh");
    if cfg!(unix) && script.is_file() {
        return Some(format!("{} --disable-auto-launch", quote(&script)));
    }
    let python = python_near(folder)?;
    let main = [folder.join("main.py"), folder.join("ComfyUI").join("main.py")].into_iter().find(|main| main.is_file())?;
    Some(format!("{} {} --disable-auto-launch", quote(&python), quote(&main)))
}

impl Settings {
    /// Программа, с которой начинается команда запуска ComfyUI. Путь с пробелами стоит в кавычках.
    pub fn comfy_program(&self) -> Option<PathBuf> {
        let command = self.comfy_command.trim();
        let program = match command.chars().next()? {
            quote @ ('\'' | '"') => command[1..].split(quote).next()?,
            _ => command.split_whitespace().next()?,
        };
        Some(program.into())
    }

    /// Python того ComfyUI, который указан в команде запуска: в нём есть всё для Whisper.
    pub fn python(&self) -> Option<PathBuf> {
        let program = self.comfy_program()?;
        if program.file_name()?.to_str()?.starts_with("python") {
            return Some(program);
        }
        python_near(program.parent()?)
    }

    pub fn load(path: &Path) -> Self {
        std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    pub fn checked(self) -> Result<Self, String> {
        let url = self.comfy_url.trim().trim_end_matches('/').to_string();
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return Err("Адрес ComfyUI должен начинаться с http://".into());
        }
        Ok(Self { comfy_url: url, comfy_command: self.comfy_command.trim().to_string(), ..self })
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(self).map_err(|error| error.to_string())?;
        let folder = path.parent().ok_or("Нет папки настроек")?;
        std::fs::create_dir_all(folder).and_then(|()| std::fs::write(path, bytes)).map_err(|error| format!("Не удалось сохранить настройки: {error}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comfy_is_found_and_its_python_is_known() {
        let folder = std::env::temp_dir().join(format!("vsunu мой ComfyUI {}", std::process::id()));
        let python = folder.join(PYTHONS[0]);
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(&python, b"").unwrap();
        assert_eq!(comfy_command(&folder), None);
        std::fs::write(folder.join("main.py"), b"").unwrap();
        let command = comfy_command(&folder).unwrap();
        assert!(command.ends_with(" --disable-auto-launch"), "{command}");
        let settings = |command: String| Settings { comfy_command: command, ..Settings::default() };
        assert_eq!(settings(command).python().unwrap(), python);
        assert_eq!(settings(format!("\"{}\" --fast", folder.join("run.bat").display())).python().unwrap(), python);
        assert_eq!(settings("python main.py".into()).python().unwrap(), Path::new("python"));
        assert_eq!(settings(String::new()).python(), None);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
