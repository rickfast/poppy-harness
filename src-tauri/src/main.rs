#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod agent;
mod auth;
mod mcp;
mod model;
mod wire;

use agent::Chat;
use anyhow::{Context, Result};
use auth::{id, Identity};
use model::ModelSettings;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tauri::{ipc::Channel, Manager, State};
use tokio::sync::{watch, Mutex as AsyncMutex};
use wire::{http_client, Report, Target};

struct Slot {
    chat: AsyncMutex<Chat>,
    stop: watch::Sender<u64>,
}
struct Harness {
    http: reqwest::Client,
    config: PathBuf,
    model: Mutex<Result<ModelSettings, String>>,
    identity: Result<Identity, String>,
    chats: Mutex<HashMap<String, Arc<Slot>>>,
}

impl Harness {
    fn slot(&self, id: &str) -> Result<Arc<Slot>, String> {
        self.chats
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| "Chat no longer exists".into())
    }
}

fn load_env(config: &Path) {
    // Finder launches use app config. A native build inside this checkout can use its project .env.
    let mut candidates = vec![config.join(".env")];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(project) = exe
            .ancestors()
            .find(|p| p.ends_with("src-tauri/target"))
            .and_then(Path::parent)
            .and_then(Path::parent)
        {
            candidates.push(project.join(".env"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join(".env"));
    }
    if let Some(path) = candidates.into_iter().find(|p| p.is_file()) {
        let _ = dotenvy::from_path(path);
    }
}

#[tauri::command]
fn defaults(state: State<Harness>) -> Result<Value, String> {
    let guard = state.model.lock().unwrap();
    let fallback = ModelSettings::environment();
    let settings = guard.as_ref().unwrap_or(&fallback);
    let identity = state.identity.as_ref().map_err(Clone::clone)?;
    Ok(
        json!({"modelSettings":settings.info(),"saved":state.config.join("model.json").is_file(),"error":guard.as_ref().err(),"identity":identity.label}),
    )
}

#[tauri::command]
fn save_model(
    model: String,
    base_url: String,
    api_key: Option<String>,
    state: State<Harness>,
) -> Result<Value, String> {
    let mut guard = state.model.lock().unwrap();
    let fallback = ModelSettings::environment();
    let next = guard
        .as_ref()
        .unwrap_or(&fallback)
        .save(&state.config, &model, &base_url, api_key.as_deref())
        .map_err(|e| format!("{e:#}"))?;
    let info = next.info();
    *guard = Ok(next);
    Ok(info)
}

#[tauri::command]
async fn connect(source: String, state: State<'_, Harness>) -> Result<Value, String> {
    state.identity.as_ref().map_err(Clone::clone)?;
    let target = Target::load(&state.http, &source)
        .await
        .map_err(|e| format!("{e:#}"))?;
    let id = id();
    let info = json!({"id":id,"document":target.document,"agents":target.conversations.len(),"mcps":target.mcps.len()});
    let (stop, _) = watch::channel(0);
    let slot = Slot {
        chat: AsyncMutex::new(Chat::new(target)),
        stop,
    };
    state.chats.lock().unwrap().insert(id, Arc::new(slot));
    Ok(info)
}

#[tauri::command]
async fn send_message(
    chat_id: String,
    message: String,
    progress: Channel<Value>,
    state: State<'_, Harness>,
) -> Result<String, String> {
    let slot = state.slot(&chat_id)?;
    let mut chat = slot
        .chat
        .try_lock()
        .map_err(|_| "A turn is already running".to_string())?;
    let provider = state
        .model
        .lock()
        .unwrap()
        .as_ref()
        .map_err(Clone::clone)?
        .provider()
        .map_err(|e| format!("{e:#}"))?;
    let identity = state.identity.as_ref().map_err(Clone::clone)?;
    let report: Report = Arc::new(move |event| {
        let _ = progress.send(event);
    });
    let mut cancel = slot.stop.subscribe();
    let result = tokio::select! {
        biased;
        _ = cancel.changed() => Err("Turn stopped".to_string()),
        r = chat.turn(&message,&state.http,&provider,identity,report) => r.map_err(|e| format!("{e:#}")),
    };
    if let Err(error) = &result {
        chat.finish_failed_turn(error);
    }
    result
}

#[tauri::command]
fn open_chat_link(url: url::Url) -> Result<(), String> {
    if !matches!(url.scheme(), "https" | "http") || !url.has_host() {
        return Err("Chat links must use an HTTP or HTTPS URL".into());
    }
    open::that(url.as_str()).map_err(|e| format!("Could not open the link: {e}"))
}

#[tauri::command]
fn stop_turn(chat_id: String, state: State<Harness>) -> Result<(), String> {
    state
        .slot(&chat_id)?
        .stop
        .send_modify(|n| *n = n.wrapping_add(1));
    Ok(())
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let config = app.path().app_config_dir()?;
            load_env(&config);
            let state = Harness {
                http: http_client().context("Creating the HTTP client")?,
                model: Mutex::new(ModelSettings::load(&config).map_err(|e| format!("{e:#}"))),
                config,
                identity: Identity::load(&app.path().app_data_dir()?).map_err(|e| format!("{e:#}")),
                chats: Default::default(),
            };
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            defaults,
            save_model,
            connect,
            send_message,
            open_chat_link,
            stop_turn
        ])
        .run(tauri::generate_context!())
        .expect("Poppy Harness could not start");
}

#[cfg(test)]
mod tests;
