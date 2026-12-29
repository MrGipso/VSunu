//! Связь с ComfyUI: поставить задание, следить за ходом, забрать результат.

use futures_util::StreamExt;
use reqwest::multipart::{Form, Part};
use reqwest::Client;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio_tungstenite::{connect_async, tungstenite::Message};

/// Столько ComfyUI может не отвечать посреди задания, прежде чем оно считается потерянным.
const LOST_AFTER: Duration = Duration::from_secs(60);

#[derive(Debug, PartialEq)]
pub enum RunError {
    Cancelled,
    /// ComfyUI пропал посреди задания, его можно начать заново.
    Lost(String),
    Failed(String),
}

impl From<String> for RunError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

/// Ход задания: какой узел работает и сколько шагов сделал.
pub struct Progress<'a> {
    pub node: &'a str,
    pub value: f64,
    pub max: f64,
}

#[derive(Clone)]
pub struct Comfy {
    http: Client,
    client_id: String,
}

impl Comfy {
    pub fn new(client_id: String) -> Self {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(120))
            .build()
            .expect("HTTP-клиент");
        Self { http, client_id }
    }

    pub async fn get(&self, base: &str, path: &str) -> Result<Value, String> {
        let response = self.http.get(format!("{base}/api{path}")).send().await;
        let response = response.map_err(|_| "ComfyUI не отвечает".to_string())?;
        response
            .error_for_status()
            .map_err(|error| format!("ComfyUI: {error}"))?
            .json()
            .await
            .map_err(|error| format!("Непонятный ответ ComfyUI: {error}"))
    }

    async fn post(&self, base: &str, path: &str, body: &Value) -> Result<Value, String> {
        let response = self.http.post(format!("{base}/api{path}")).json(body).send().await;
        let response = response.map_err(|_| "ComfyUI не отвечает".to_string())?;
        let failed = !response.status().is_success();
        let text = response.text().await.map_err(|error| error.to_string())?;
        let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if failed {
            return Err(rejection(&value));
        }
        Ok(value)
    }

    /// Скачивает файл, который узел вернул как результат.
    pub async fn fetch(&self, base: &str, file: &Value) -> Result<Vec<u8>, String> {
        let field = |name: &str| file[name].as_str().unwrap_or_default().to_string();
        let query = [("filename", field("filename")), ("subfolder", field("subfolder")), ("type", field("type"))];
        let response = self.http.get(format!("{base}/api/view")).query(&query).send().await;
        let response = response
            .and_then(|response| response.error_for_status())
            .map_err(|error| format!("Не удалось забрать результат: {error}"))?;
        let bytes = response.bytes().await.map_err(|error| error.to_string())?;
        Ok(bytes.to_vec())
    }

    /// Кладёт файл во временную папку ComfyUI и возвращает имя для узла LoadAudio.
    pub async fn upload(&self, base: &str, path: &Path, name: &str) -> Result<String, String> {
        let bytes = tokio::fs::read(path).await.map_err(|error| format!("Не удалось прочитать файл: {error}"))?;
        let file = Part::bytes(bytes).file_name(name.to_string());
        let form = Form::new().part("image", file).text("type", "temp").text("overwrite", "true");
        let response = self.http.post(format!("{base}/api/upload/image")).multipart(form).send().await;
        let response = response.and_then(|response| response.error_for_status()).map_err(|error| format!("ComfyUI не принял файл: {error}"))?;
        let reply: Value = response.json().await.map_err(|error| error.to_string())?;
        Ok(format!("{} [temp]", reply["name"].as_str().unwrap_or(name)))
    }

    /// Просит ComfyUI выгрузить модели из видеопамяти.
    pub async fn unload(&self, base: &str) {
        let _ = self.post(base, "/free", &json!({"unload_models": true, "free_memory": true})).await;
    }

    /// Убирает из ComfyUI только своё задание, чужие не трогает.
    pub async fn stop(&self, base: &str, prompt_id: &str) {
        let _ = self.post(base, "/queue", &json!({"delete": [prompt_id]})).await;
        let _ = self.post(base, "/interrupt", &json!({"prompt_id": prompt_id})).await;
    }

    pub async fn is_idle(&self, base: &str) -> bool {
        let empty = |queue: &Value, name: &str| queue[name].as_array().is_some_and(Vec::is_empty);
        match self.get(base, "/queue").await {
            Ok(queue) => empty(&queue, "queue_running") && empty(&queue, "queue_pending"),
            Err(_) => false,
        }
    }

    /// Выполняет граф и возвращает `outputs` из истории.
    pub async fn run(
        &self,
        base: &str,
        graph: &Value,
        front: bool,
        cancel: &AtomicBool,
        mut started: impl FnMut(&str),
        mut on_progress: impl FnMut(Progress),
    ) -> Result<Value, RunError> {
        let ws_url = format!("{}/ws?clientId={}", base.replacen("http", "ws", 1), self.client_id);
        // Без вебсокета задание всё равно выполнится, пропадёт только полоса прогресса.
        let mut socket = connect_async(&ws_url).await.ok().map(|(socket, _)| socket);
        let request = json!({"prompt": graph, "client_id": self.client_id, "front": front});
        let reply = self.post(base, "/prompt", &request).await?;
        let prompt_id = reply["prompt_id"].as_str().ok_or("ComfyUI не принял задание".to_string())?.to_string();
        started(&prompt_id);

        let mut last_answer = Instant::now();
        let mut next_check = Instant::now() + Duration::from_secs(2);
        loop {
            if cancel.load(Ordering::Relaxed) {
                self.stop(base, &prompt_id).await;
                return Err(RunError::Cancelled);
            }
            let message = match socket.as_mut() {
                Some(stream) => tokio::time::timeout(Duration::from_millis(300), stream.next()).await.ok(),
                None => {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    None
                }
            };
            let mut finished = false;
            match message {
                Some(Some(Ok(Message::Text(text)))) => {
                    let event: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                    let data = &event["data"];
                    if data["prompt_id"].as_str() == Some(&prompt_id) {
                        let node = data["node"].as_str().unwrap_or_default();
                        match event["type"].as_str().unwrap_or_default() {
                            "executing" if !node.is_empty() => on_progress(Progress { node, value: 0.0, max: 1.0 }),
                            "progress" => on_progress(Progress {
                                node,
                                value: data["value"].as_f64().unwrap_or(0.0),
                                max: data["max"].as_f64().unwrap_or(1.0),
                            }),
                            "execution_success" | "execution_error" | "execution_interrupted" => finished = true,
                            _ => {}
                        }
                    }
                }
                Some(Some(Ok(_))) | None => {}
                Some(Some(Err(_))) | Some(None) => socket = None,
            }
            if !finished && Instant::now() < next_check {
                continue;
            }
            next_check = Instant::now() + Duration::from_secs(2);
            match self.get(base, &format!("/history/{prompt_id}")).await {
                Ok(history) => {
                    last_answer = Instant::now();
                    if let Some(entry) = history.get(&prompt_id) {
                        return outcome(entry);
                    }
                    if !finished && !self.is_queued(base, &prompt_id).await {
                        // Задание могло закончиться между двумя запросами.
                        let history = self.get(base, &format!("/history/{prompt_id}")).await.unwrap_or(Value::Null);
                        return match history.get(&prompt_id) {
                            Some(entry) => outcome(entry),
                            None => Err(RunError::Lost("ComfyUI перезапустился и потерял задание".into())),
                        };
                    }
                    if finished {
                        next_check = Instant::now() + Duration::from_millis(200);
                    }
                }
                Err(_) if last_answer.elapsed() > LOST_AFTER => {
                    return Err(RunError::Lost("ComfyUI перестал отвечать".into()));
                }
                Err(_) => {}
            }
        }
    }

    /// При обрыве связи отвечает «да»: задание ещё может выполняться.
    async fn is_queued(&self, base: &str, prompt_id: &str) -> bool {
        let Ok(queue) = self.get(base, "/queue").await else { return true };
        ["queue_running", "queue_pending"]
            .iter()
            .filter_map(|name| queue[name].as_array())
            .flatten()
            .any(|item| item[1].as_str() == Some(prompt_id))
    }
}

fn outcome(entry: &Value) -> Result<Value, RunError> {
    if entry["status"]["status_str"].as_str() == Some("success") {
        return Ok(entry["outputs"].clone());
    }
    let messages = entry["status"]["messages"].as_array().cloned().unwrap_or_default();
    for message in &messages {
        match message[0].as_str() {
            Some("execution_interrupted") => return Err(RunError::Cancelled),
            Some("execution_error") => {
                let text = message[1]["exception_message"].as_str().unwrap_or("неизвестная ошибка").trim();
                if text.contains("out of memory") || text.contains("OutOfMemory") {
                    return Err(RunError::Failed("Не хватило видеопамяти. Закрой другие программы, которые её занимают, и повтори".into()));
                }
                return Err(RunError::Failed(format!("Ошибка в ComfyUI: {text}")));
            }
            _ => {}
        }
    }
    Err(RunError::Failed("ComfyUI не выполнил задание".into()))
}

/// Понятная причина, по которой ComfyUI не принял граф.
fn rejection(reply: &Value) -> String {
    if let Some(nodes) = reply["node_errors"].as_object() {
        for node in nodes.values() {
            let class = node["class_type"].as_str().unwrap_or("?");
            for error in node["errors"].as_array().into_iter().flatten() {
                let details = error["details"].as_str().unwrap_or_default();
                if error["type"].as_str() == Some("value_not_in_list") {
                    let file = error["extra_info"]["received_value"].as_str().unwrap_or(details);
                    return format!("В ComfyUI нет модели {file}");
                }
                let message = error["message"].as_str().unwrap_or_default();
                return format!("ComfyUI не принял узел {class}: {message} {details}").trim().to_string();
            }
        }
    }
    if reply["error"]["type"].as_str() == Some("missing_node_type") {
        return "ComfyUI слишком старый: в нём нет нужного узла. Обнови ComfyUI".into();
    }
    match reply["error"]["message"].as_str() {
        Some(message) => format!("ComfyUI не принял задание: {message}"),
        None => "ComfyUI не принял задание".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_model_is_named() {
        let reply = json!({"error": {"type": "prompt_outputs_failed_validation"}, "node_errors": {"1": {"class_type": "CheckpointLoaderSimple",
            "errors": [{"type": "value_not_in_list", "message": "Value not in list", "details": "ckpt_name: 'a.safetensors' not in []", "extra_info": {"received_value": "a.safetensors"}}]}}});
        assert_eq!(rejection(&reply), "В ComfyUI нет модели a.safetensors");
    }

    #[test]
    fn history_entry_becomes_a_result() {
        let done = json!({"status": {"status_str": "success"}, "outputs": {"8": {"audio": []}}});
        assert!(outcome(&done).unwrap().get("8").is_some());
        let stopped = json!({"status": {"status_str": "error", "messages": [["execution_interrupted", {}]]}});
        assert_eq!(outcome(&stopped), Err(RunError::Cancelled));
        let memory = json!({"status": {"status_str": "error", "messages": [["execution_error", {"exception_message": "CUDA out of memory"}]]}});
        assert!(matches!(outcome(&memory), Err(RunError::Failed(text)) if text.contains("видеопамяти")));
    }
}
