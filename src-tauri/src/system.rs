//! Всё, что в Linux и в Windows делается по-разному.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use tokio::process::{Child as AsyncChild, Command as AsyncCommand};

static FFMPEG: OnceLock<PathBuf> = OnceLock::new();

/// Берёт ffmpeg из папки программы, если он там есть. Иначе остаётся системный.
pub fn find_ffmpeg(folder: &Path) {
    let own = folder.join(format!("ffmpeg{}", std::env::consts::EXE_SUFFIX));
    if own.is_file() {
        let _ = FFMPEG.set(own);
    }
}

pub fn ffmpeg() -> &'static Path {
    FFMPEG.get().map_or(Path::new("ffmpeg"), PathBuf::as_path)
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("случайные числа системы");
    bytes
}

/// До версии 0.5.0 программа называлась VSuno. Её модели и настройки переезжают
/// под новое имя до открытия окна, иначе окно создаст пустые папки.
pub fn adopt_old_name() {
    let names = if cfg!(windows) { [("LOCALAPPDATA", "AppData/Local"), ("APPDATA", "AppData/Roaming")] } else { [("XDG_DATA_HOME", ".local/share"), ("XDG_CONFIG_HOME", ".config")] };
    for (name, usual) in names {
        let own = std::env::var_os(name).map(PathBuf::from).filter(|folder| folder.is_absolute());
        let Some(folder) = own.or_else(|| Some(std::env::home_dir()?.join(usual))) else { continue };
        take_over(&folder.join("local.vsuno.app"), &folder.join("local.vsunu.app"));
    }
}

/// Даёт папке или файлу новое имя, если оно ещё не занято.
pub fn take_over(old: &Path, new: &Path) {
    if old.exists() && !new.exists() {
        let _ = rename(old, new);
    }
}

/// Переименовывает файл. Антивирус в Windows на мгновение занимает только что
/// записанное, поэтому отказ повторяется около секунды.
pub fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    for _ in 0..20 {
        match std::fs::rename(from, to) {
            Err(error) if cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32)) => std::thread::sleep(std::time::Duration::from_millis(50)),
            result => return result,
        }
    }
    std::fs::rename(from, to)
}

pub use here::*;

#[cfg(unix)]
mod here {
    use super::*;
    use std::os::unix::process::CommandExt;

    /// Настройки WebKitGTK, без которых на NVIDIA и Wayland окно бывает пустым,
    /// а звук замирает (найдено в SCAIL-2 Studio). Заданные вручную не меняются.
    pub fn prepare() {
        for (name, value) in [("WEBKIT_DISABLE_DMABUF_RENDERER", "1"), ("WEBKIT_GST_USE_PLAYBIN3", "1")] {
            if std::env::var_os(name).is_none() {
                std::env::set_var(name, value);
            }
        }
    }

    /// Окон консоли здесь не бывает.
    pub fn quiet(_: &mut AsyncCommand) {}

    /// Папка с точкой в начале и так скрыта.
    pub fn hide(_: &Path) {}

    /// Запускает процесс, который закроется вместе с программой, даже если она упадёт.
    pub fn spawn_tied(command: &mut AsyncCommand) -> std::io::Result<AsyncChild> {
        #[cfg(target_os = "linux")]
        // SAFETY: между fork и exec вызывается только prctl.
        unsafe {
            command.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                Ok(())
            });
        }
        command.spawn()
    }

    /// Открывает адрес или папку в программе, которую выбрал человек.
    pub fn open(target: &OsStr) -> Result<(), String> {
        Command::new("xdg-open").arg(target).spawn().map(drop).map_err(|error| format!("Не удалось открыть: {error}"))
    }

    pub async fn trash(paths: Vec<PathBuf>) -> Result<(), String> {
        let output = AsyncCommand::new("gio").arg("trash").args(paths).output().await;
        let output = output.map_err(|_| "Не найдена программа gio, она нужна для корзины".to_string())?;
        if output.status.success() {
            return Ok(());
        }
        let reason = String::from_utf8_lossy(&output.stderr);
        Err(format!("Не удалось перенести трек в корзину. {}", reason.trim().rsplit(": ").next().unwrap_or_default()))
    }

    pub fn free_bytes(path: &Path) -> Option<u64> {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: путь заканчивается нулём, структура заполняется при ответе 0.
        let stats = unsafe {
            if libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) != 0 {
                return None;
            }
            stats.assume_init()
        };
        Some(stats.f_bavail as u64 * stats.f_frsize as u64)
    }

    /// Выполняет команду человека в своей группе процессов, чтобы потом остановить её целиком.
    pub fn start_shell(command: &str, _: Option<&Path>, log: std::fs::File, errors: std::fs::File) -> std::io::Result<Child> {
        Command::new("sh").arg("-c").arg(format!("exec {command}")).stdin(Stdio::null()).stdout(log).stderr(errors).process_group(0).spawn()
    }

    pub fn stop_shell(child: &Child) {
        // SAFETY: группа создана в start_shell, отрицательный pid адресует её целиком.
        unsafe { libc::kill(-(child.id() as i32), libc::SIGTERM) };
    }
}

#[cfg(windows)]
mod here {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN};
    use windows_sys::Win32::System::Diagnostics::Debug::{SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX};
    use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE};
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    use windows_sys::Win32::UI::Shell::{SHFileOperationW, ShellExecuteW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FO_DELETE, SHFILEOPSTRUCTW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    /// Строка для функций Windows, с нулём в конце.
    fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain([0]).collect()
    }

    /// Если движок упадёт, Windows не покажет своё окно об ошибке: о сбое скажет программа.
    pub fn prepare() {
        // SAFETY: функция только меняет режим своего процесса, дочерние его наследуют.
        unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
    }

    /// Без чёрного окна консоли.
    pub fn quiet(command: &mut AsyncCommand) {
        command.creation_flags(CREATE_NO_WINDOW);
    }

    pub fn hide(folder: &Path) {
        // SAFETY: строка заканчивается нулём и живёт до конца вызова.
        unsafe { SetFileAttributesW(wide(folder.as_os_str()).as_ptr(), FILE_ATTRIBUTE_HIDDEN) };
    }

    /// Запускает процесс, который закроется вместе с программой, даже если она упадёт:
    /// система закрывает «задание», когда исчезает его последний владелец.
    pub fn spawn_tied(command: &mut AsyncCommand) -> std::io::Result<AsyncChild> {
        static JOB: OnceLock<usize> = OnceLock::new();
        let job = *JOB.get_or_init(|| {
            // SAFETY: структура заполнена нулями, как требует Windows, размер передан её собственный.
            unsafe {
                let job = CreateJobObjectW(null(), null());
                let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of_val(&limits) as u32);
                job as usize
            }
        });
        let child = command.spawn()?;
        if let Some(process) = child.raw_handle() {
            // SAFETY: оба описателя открыты: задание живёт до конца программы, процесс — пока жив child.
            unsafe { AssignProcessToJobObject(job as _, process as _) };
        }
        Ok(child)
    }

    /// Открывает адрес или папку в программе, которую выбрал человек.
    pub fn open(target: &OsStr) -> Result<(), String> {
        let (action, target) = (wide("open".as_ref()), wide(target));
        // SAFETY: обе строки заканчиваются нулём и живут до конца вызова.
        let answer = unsafe { ShellExecuteW(null_mut(), action.as_ptr(), target.as_ptr(), null(), null(), SW_SHOWNORMAL) } as usize;
        if answer > 32 { Ok(()) } else { Err(format!("Не удалось открыть, ошибка Windows {answer}")) }
    }

    pub async fn trash(paths: Vec<PathBuf>) -> Result<(), String> {
        tokio::task::spawn_blocking(move || {
            // список путей через ноль, в конце ещё один ноль
            let from: Vec<u16> = paths.iter().flat_map(|path| wide(path.as_os_str())).chain([0]).collect();
            // SAFETY: незаполненные поля должны быть нулями, список живёт до конца вызова.
            let (answer, stopped) = unsafe {
                let mut task: SHFILEOPSTRUCTW = std::mem::zeroed();
                task.wFunc = FO_DELETE;
                task.pFrom = from.as_ptr();
                // если корзины на диске нет, система спросит перед удалением насовсем
                task.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING) as u16;
                (SHFileOperationW(&raw mut task), task.fAnyOperationsAborted != 0)
            };
            match answer {
                0 if !stopped => Ok(()),
                0 => Err("Удаление отменено".to_string()),
                _ => Err(format!("Не удалось перенести трек в корзину, ошибка Windows {answer}")),
            }
        })
        .await
        .map_err(|error| error.to_string())?
    }

    pub fn free_bytes(path: &Path) -> Option<u64> {
        let mut free = 0;
        // SAFETY: строка заканчивается нулём, ненужные ответы разрешено не запрашивать.
        let done = unsafe { GetDiskFreeSpaceExW(wide(path.as_os_str()).as_ptr(), &raw mut free, null_mut(), null_mut()) };
        (done != 0).then_some(free)
    }

    /// Выполняет команду человека. Файлы .bat рядом с ComfyUI рассчитывают на свою папку.
    pub fn start_shell(command: &str, folder: Option<&Path>, log: std::fs::File, errors: std::fs::File) -> std::io::Result<Child> {
        let mut shell = Command::new("cmd");
        shell.raw_arg(format!("/S /C \"{command}\"")).stdin(Stdio::null()).stdout(log).stderr(errors).creation_flags(CREATE_NO_WINDOW);
        if let Some(folder) = folder.filter(|folder| folder.is_dir()) {
            shell.current_dir(folder);
        }
        shell.spawn()
    }

    /// Вместе с командой закрывает всё, что она запустила.
    pub fn stop_shell(child: &Child) {
        let _ = Command::new("taskkill").args(["/T", "/F", "/PID", &child.id().to_string()]).creation_flags(CREATE_NO_WINDOW).status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_space_random_and_rename_work() {
        let folder = std::env::temp_dir().join(format!("vsunu система {}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert!(free_bytes(&folder).unwrap() > 0);
        assert_eq!(free_bytes(&folder.join("нет такой")), None);
        assert_ne!(random::<16>(), random::<16>());
        let (from, to) = (folder.join("а.part"), folder.join("а.json"));
        std::fs::write(&from, b"1").unwrap();
        std::fs::write(&to, b"0").unwrap();
        rename(&from, &to).unwrap();
        assert_eq!((std::fs::read(&to).unwrap().as_slice(), from.exists()), (&b"1"[..], false));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn shell_command_writes_its_log() {
        let folder = std::env::temp_dir().join(format!("vsunu команда {}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let log = std::fs::File::create(folder.join("log")).unwrap();
        let mut child = start_shell("echo \"два слова\"", Some(&folder), log.try_clone().unwrap(), log).unwrap();
        assert!(child.wait().unwrap().success());
        assert!(!std::fs::read(folder.join("log")).unwrap().is_empty());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
