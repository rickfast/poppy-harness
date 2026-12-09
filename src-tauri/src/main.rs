#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod agent;
mod auth;
mod mcp;
mod wire;

use agent::{Chat, Provider};
use anyhow::{Context, Result};
use auth::{id, Identity};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::Path,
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
    provider: Result<Provider, String>,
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
    let provider = state.provider.as_ref().map_err(Clone::clone)?;
    let identity = state.identity.as_ref().map_err(Clone::clone)?;
    Ok(json!({"model":provider.model,"identity":identity.label}))
}

#[tauri::command]
async fn connect(
    model: String,
    source: String,
    state: State<'_, Harness>,
) -> Result<Value, String> {
    state.provider.as_ref().map_err(Clone::clone)?;
    state.identity.as_ref().map_err(Clone::clone)?;
    if model.trim().is_empty() {
        return Err("Enter a model name".into());
    }
    let target = Target::load(&state.http, &source)
        .await
        .map_err(|e| format!("{e:#}"))?;
    let id = id();
    let info = json!({"id":id,"document":target.document,"agents":target.conversations.len(),"mcps":target.mcps.len()});
    let (stop, _) = watch::channel(0);
    let slot = Slot {
        chat: AsyncMutex::new(Chat::new(model.trim().into(), target)),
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
    let provider = state.provider.as_ref().map_err(Clone::clone)?;
    let identity = state.identity.as_ref().map_err(Clone::clone)?;
    let report: Report = Arc::new(move |event| {
        let _ = progress.send(event);
    });
    let mut cancel = slot.stop.subscribe();
    let result = tokio::select! {
        biased;
        _ = cancel.changed() => Err("Turn stopped".to_string()),
        r = chat.turn(&message,&state.http,provider,identity,report) => r.map_err(|e| format!("{e:#}")),
    };
    if let Err(error) = &result {
        chat.finish_failed_turn(error);
    }
    result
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
                provider: Provider::load().map_err(|e| format!("{e:#}")),
                identity: Identity::load(&app.path().app_data_dir()?).map_err(|e| format!("{e:#}")),
                chats: Default::default(),
            };
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            defaults,
            connect,
            send_message,
            stop_turn
        ])
        .run(tauri::generate_context!())
        .expect("Poppy Harness could not start");
}

#[cfg(test)]
mod tests;
