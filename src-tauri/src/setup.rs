//! Первый запуск: что показать окну о видеокарте, месте и ходе скачивания.

use crate::app::App;
use crate::models::{self, Step, Stop};
use crate::recipe::Recipe;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const EVENT: &str = "setup";

/// Идущее скачивание: кнопка «Пауза» и последнее, что показано.
#[derive(Default)]
pub struct Setup {
    pause: Mutex<Option<Arc<AtomicBool>>>,
    step: Mutex<Option<Step>>,
}

impl Setup {
    pub fn busy(&self) -> bool {
        self.pause.lock().unwrap().is_some()
    }

    pub async fn view(&self, app: &App) -> Value {
        let folder = app.models();
        let gpu = app.local.gpu().await;
        json!({
            "ready": models::ready(&folder),
            "busy": self.busy(),
            "step": *self.step.lock().unwrap(),
            "present": models::present(&folder),
            "total": models::total(),
            "free": models::free_space(&folder),
            "folder": folder,
            "gpu": gpu.as_ref().ok(),
            "gpu_error": gpu.as_ref().err(),
        })
    }

    pub fn pause(&self) {
        if let Some(pause) = self.pause.lock().unwrap().as_ref() {
            pause.store(true, Ordering::Relaxed);
        }
    }

    /// Качает модели и сообщает окну о ходе. Второй раз одновременно не запускается.
    pub async fn download(&self, app: &App, emit: impl Fn(&str, Value)) {
        let pause = Arc::new(AtomicBool::new(false));
        {
            let mut running = self.pause.lock().unwrap();
            if running.is_some() {
                return;
            }
            *running = Some(pause.clone());
        }
        let mut told: Option<(Instant, &'static str)> = None;
        let result = models::download(&app.models(), &pause, |step| {
            // тысячи мелких кусков в секунду окну не нужны
            if told.is_some_and(|(time, kind)| kind == step.kind && time.elapsed() < Duration::from_millis(250)) {
                return;
            }
            told = Some((Instant::now(), step.kind));
            *self.step.lock().unwrap() = Some(step.clone());
            emit(EVENT, json!({"step": step}));
        })
        .await;
        *self.step.lock().unwrap() = None;
        *self.pause.lock().unwrap() = None;
        emit(EVENT, match result {
            Ok(()) => json!({"finished": true}),
            Err(Stop::Paused) => json!({"paused": true}),
            Err(Stop::Failed(message)) => json!({"error": message}),
        });
    }
}

/// Короткая проба: движок запускается, видеокарта считает, звук получается.
pub async fn try_engine(app: &App) -> Result<f64, String> {
    use crate::comfy::RunError;
    let recipe = Recipe { caption: "Warm acoustic guitar, soft bass, light drums. 100 BPM, 4/4, C major. Instrumental, no vocals.".into(), duration: 5.0, ..Recipe::default() };
    let started = Instant::now();
    let never = AtomicBool::new(false);
    // после первой нехватки памяти движок сам переходит в экономный режим
    for last in [false, true] {
        match app.local.play(&app.models(), &recipe, "", 1, &never).await {
            Ok(_) => return Ok(started.elapsed().as_secs_f64()),
            Err(RunError::Lost(_)) if !last => {}
            Err(RunError::Lost(message) | RunError::Failed(message)) => return Err(message),
            Err(RunError::Cancelled) => return Err("Отменено".into()),
        }
    }
    unreachable!("второй проход всегда возвращает ответ")
}

/// Папка, выбранная человеком: сами модели или место, где их создать.
pub fn models_folder(chosen: PathBuf) -> PathBuf {
    if models::present(&chosen) > 0 || chosen.file_name().is_some_and(|name| name == "VSunu models") {
        chosen
    } else {
        chosen.join("VSunu models")
    }
}
