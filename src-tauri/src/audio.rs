//! Работа со звуком через ffmpeg: волна и хвост трека.

use crate::system;
use std::ffi::OsStr;
use std::path::Path;
use tokio::process::Command;

const RATE: usize = 8000;
const PEAKS: usize = 160;
const FADE_SECONDS: f64 = 4.0;

pub struct Analysis {
    pub duration: f64,
    pub peaks: Vec<u8>,
    /// Трек обрывается на громком месте, концовку надо приглушить.
    pub cut_off: bool,
}

pub async fn ffmpeg<S: AsRef<OsStr>>(args: impl IntoIterator<Item = S>) -> Result<Vec<u8>, String> {
    let mut command = Command::new(system::ffmpeg());
    command.args(["-nostdin", "-v", "error", "-y"]).args(args).kill_on_drop(true);
    system::quiet(&mut command);
    let missing = if cfg!(windows) { "Не запускается ffmpeg из папки программы. Переустанови VSunu" } else { "Не найдена программа ffmpeg. Установи пакет ffmpeg" };
    let output = command.output().await.map_err(|_| missing.to_string())?;
    if !output.status.success() {
        let text = String::from_utf8_lossy(&output.stderr);
        return Err(format!("ffmpeg: {}", text.lines().next().unwrap_or("ошибка")));
    }
    Ok(output.stdout)
}

pub async fn analyse(path: &Path) -> Result<Analysis, String> {
    let rate = RATE.to_string();
    let args: [&OsStr; 9] = ["-i".as_ref(), path.as_ref(), "-vn".as_ref(), "-ac".as_ref(), "1".as_ref(), "-ar".as_ref(), rate.as_ref(), "-f".as_ref(), "s16le".as_ref()];
    let raw = ffmpeg(args.into_iter().chain(["-".as_ref()])).await?;
    let samples: Vec<f32> = raw.chunks_exact(2).map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0).collect();
    if samples.is_empty() {
        return Err("В файле нет звука".into());
    }
    Ok(Analysis { duration: samples.len() as f64 / RATE as f64, peaks: peaks(&samples), cut_off: is_cut_off(&samples) })
}

fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt()
}

fn peaks(samples: &[f32]) -> Vec<u8> {
    let size = samples.len().div_ceil(PEAKS);
    let levels: Vec<f32> = samples.chunks(size).map(rms).collect();
    let top = levels.iter().copied().fold(f32::EPSILON, f32::max);
    levels.iter().map(|level| (8.0 + 92.0 * (level / top).powf(0.8)) as u8).collect()
}

fn is_cut_off(samples: &[f32]) -> bool {
    let tail = &samples[samples.len().saturating_sub(RATE / 4)..];
    rms(tail) > 0.2 * rms(samples)
}

pub async fn fade_out(input: &Path, output: &Path, duration: f64) -> Result<(), String> {
    let filter = format!("afade=t=out:st={:.3}:d={FADE_SECONDS}", (duration - FADE_SECONDS).max(0.0));
    let args: [&OsStr; 6] = ["-i".as_ref(), input.as_ref(), "-af".as_ref(), filter.as_ref(), "-map".as_ref(), "0:a".as_ref()];
    ffmpeg(args.into_iter().chain([output.as_ref()])).await.map(drop)
}

/// Пересохраняет звук в формате, который понятен по расширению `output`.
pub async fn convert(input: &Path, output: &Path) -> Result<(), String> {
    let args: [&OsStr; 6] = ["-i".as_ref(), input.as_ref(), "-vn".as_ref(), "-map".as_ref(), "0:a".as_ref(), output.as_ref()];
    ffmpeg(args).await.map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loud_ending_is_noticed() {
        let tone = |seconds: usize| (0..RATE * seconds).map(|i| (i as f32 * 0.3).sin() * 0.5).collect::<Vec<_>>();
        assert!(is_cut_off(&tone(3)));
        let mut quiet = tone(3);
        quiet.extend(vec![0.0; RATE]);
        assert!(!is_cut_off(&quiet));
        assert_eq!(peaks(&quiet).len(), PEAKS);
    }
}
