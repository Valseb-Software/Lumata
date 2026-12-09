#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod dahua_p2p;
mod hik_p2p;
mod hik_stream;
mod models;
mod monitors;
mod sidecar;
mod store;

use std::path::PathBuf;
use std::sync::Arc;

use tauri::{Manager, RunEvent, State};
use uuid::Uuid;

use crate::models::{
    ActivateStreamResponse, CreateDevicePayload, Device, Vendor, WindowLayout,
};
use crate::monitors::{close_monitor_window, list_monitors, open_monitor_window};
use crate::sidecar::ProcessSupervisor;
use crate::store::AppStore;

struct AppState {
    store: Arc<AppStore>,
    supervisor: Arc<ProcessSupervisor>,
}

#[tauri::command]
fn list_devices(state: State<'_, AppState>) -> Vec<Device> {
    state.store.list_devices_masked()
}

#[tauri::command]
fn add_device(state: State<'_, AppState>, payload: CreateDevicePayload) -> Result<Device, String> {
    let mut dev = Device {
        id: Uuid::new_v4().to_string(),
        name: payload.name,
        vendor: payload.vendor,
        serial_number: payload.serial_number,
        username: payload.username,
        password: payload.password,
        verification_code: payload.verification_code,
        total_channels: payload.total_channels.max(1),
        is_demo: payload.is_demo,
    };
    state.store.add_device(dev.clone())?;
    dev.password.clear();
    dev.verification_code.clear();
    Ok(dev)
}

#[tauri::command]
fn delete_device(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.store.delete_device(&id)?;
    Ok(())
}

#[tauri::command]
async fn sync_hikconnect(
    state: State<'_, AppState>,
    username: String,
    password: String,
    verification_code: Option<String>,
) -> Result<Vec<Device>, String> {
    let discovered = hik_p2p::sync_devices(&username, &password).await?;
    let code = verification_code.unwrap_or_default();
    let mut added = Vec::with_capacity(discovered.len());
    for item in discovered {
        let mut dev = Device {
            id: Uuid::new_v4().to_string(),
            name: item.name,
            vendor: Vendor::Hikvision,
            serial_number: item.serial_number,
            username: username.clone(),
            password: password.clone(),
            verification_code: code.clone(),
            total_channels: item.total_channels.max(1),
            is_demo: false,
        };
        state.store.add_device(dev.clone())?;
        dev.password.clear();
        dev.verification_code.clear();
        added.push(dev);
    }

    Ok(added)
}

#[tauri::command]
async fn activate_stream(
    state: State<'_, AppState>,
    device_id: String,
    channel_number: u32,
    quality: String,
) -> Result<ActivateStreamResponse, String> {
    let dev = state
        .store
        .get_device(&device_id)
        .ok_or_else(|| "device not found".to_string())?;

    let q = if quality == "main" { "main" } else { "sub" };
    let ch = channel_number.max(1);
    let vendor_str = match dev.vendor {
        Vendor::Hikvision => "hikvision",
        Vendor::Dahua => "dahua",
    };
    let stream_name = format!(
        "{vendor_str}_{}_ch{ch}_{q}",
        dev.id.replace('-', "_")
    );

    let source_type = state
        .supervisor
        .activate_stream(&dev, ch, q, &stream_name)
        .await?;

    Ok(ActivateStreamResponse {
        stream_name,
        go2rtc_base: state.supervisor.go2rtc_base.clone(),
        source_type,
    })
}

#[tauri::command]
async fn deactivate_stream(
    state: State<'_, AppState>,
    stream_name: String,
) -> Result<(), String> {
    state.supervisor.deactivate_stream(&stream_name).await;
    Ok(())
}

#[tauri::command]
fn get_layout(state: State<'_, AppState>, window_label: String) -> Option<WindowLayout> {
    state.store.get_layout(&window_label)
}

#[tauri::command]
fn save_layout(
    state: State<'_, AppState>,
    window_label: String,
    layout: WindowLayout,
) -> Result<(), String> {
    state.store.save_layout(window_label, layout)
}

fn resolve_root_dir(app: &tauri::App) -> PathBuf {
    // In dev mode, CARGO_MANIFEST_DIR is .../src-tauri, parent is repo root.
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("connectors").exists() {
            return cwd;
        }
        if let Some(parent) = cwd.parent() {
            if parent.join("connectors").exists() {
                return parent.to_path_buf();
            }
        }
    }
    app.path()
        .resource_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn main() {
    let app = tauri::Builder::default()
        .setup(|app| {
            let root_dir = resolve_root_dir(app);
            let data_dir = if root_dir.join("backend/data").exists() {
                root_dir.join("backend/data")
            } else {
                app.path()
                    .app_data_dir()
                    .unwrap_or_else(|_| root_dir.join("data"))
            };

            let store = Arc::new(AppStore::load(data_dir)?);
            let supervisor = Arc::new(ProcessSupervisor::new(root_dir.clone()));

            let sup_boot = supervisor.clone();
            tauri::async_runtime::spawn(async move {
                let _ = sup_boot.ensure_go2rtc().await;
            });

            // Restore secondary monitor windows if saved layouts exist
            let saved_windows = store.list_saved_windows();
            let handle = app.handle().clone();
            for label in saved_windows {
                if let Some(idx_str) = label.strip_prefix("monitor-") {
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        let _ = open_monitor_window(handle.clone(), idx, false);
                    }
                }
            }

            app.manage(AppState {
                store,
                supervisor,
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_devices,
            add_device,
            delete_device,
            sync_hikconnect,
            activate_stream,
            deactivate_stream,
            get_layout,
            save_layout,
            list_monitors,
            open_monitor_window,
            close_monitor_window,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(|app_handle, event| {
        if let RunEvent::Exit = event {
            if let Some(state) = app_handle.try_state::<AppState>() {
                state.supervisor.stop_all();
            }
        }
    });
}
