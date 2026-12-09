use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindowBuilder};

use crate::models::MonitorInfo;

#[tauri::command]
pub fn list_monitors(app: AppHandle) -> Result<Vec<MonitorInfo>, String> {
    let primary = app.primary_monitor().map_err(|e| e.to_string())?;
    let monitors = app.available_monitors().map_err(|e| e.to_string())?;

    let list = monitors
        .into_iter()
        .enumerate()
        .map(|(idx, m)| {
            let is_primary = primary
                .as_ref()
                .map(|p| p.position() == m.position() && p.size() == m.size())
                .unwrap_or(idx == 0);
            MonitorInfo {
                index: idx,
                name: m
                    .name()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("Monitor {}", idx + 1)),
                width: m.size().width,
                height: m.size().height,
                x: m.position().x,
                y: m.position().y,
                is_primary,
            }
        })
        .collect();

    Ok(list)
}

#[tauri::command]
pub fn open_monitor_window(
    app: AppHandle,
    monitor_index: usize,
    fullscreen: bool,
) -> Result<String, String> {
    let label = format!("monitor-{monitor_index}");
    if let Some(existing) = app.get_webview_window(&label) {
        let _ = existing.set_focus();
        let _ = existing.set_fullscreen(fullscreen);
        return Ok(label);
    }

    let monitors = app.available_monitors().map_err(|e| e.to_string())?;
    let target = monitors
        .get(monitor_index)
        .ok_or_else(|| format!("Monitor {monitor_index} no encontrado"))?;

    let pos = target.position();
    let size = target.size();
    let url = WebviewUrl::App(format!("index.html?window={label}").into());

    let builder = WebviewWindowBuilder::new(&app, &label, url)
        .title(format!("P2P Unified — Monitor {}", monitor_index + 1))
        .position(pos.x as f64, pos.y as f64)
        .inner_size((size.width as f64).min(1280.0), (size.height as f64).min(800.0))
        .resizable(true);

    let win = builder.build().map_err(|e| e.to_string())?;
    let _ = win.set_position(PhysicalPosition::new(pos.x, pos.y));
    if fullscreen {
        let _ = win.set_fullscreen(true);
    } else {
        let _ = win.set_size(PhysicalSize::new(
            size.width.min(1280),
            size.height.min(800),
        ));
    }

    Ok(label)
}

#[tauri::command]
pub fn close_monitor_window(app: AppHandle, label: String) -> Result<(), String> {
    if label == "main" {
        return Err("No se puede cerrar la ventana principal".to_string());
    }
    if let Some(win) = app.get_webview_window(&label) {
        win.close().map_err(|e| e.to_string())?;
    }
    Ok(())
}
