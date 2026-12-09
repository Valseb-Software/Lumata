use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use crate::models::{Device, Vendor, WindowLayout};

pub struct AppStore {
    devices_path: PathBuf,
    layouts_path: PathBuf,
    devices: Mutex<Vec<Device>>,
    layouts: Mutex<HashMap<String, WindowLayout>>,
}

impl AppStore {
    pub fn load(data_dir: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&data_dir).map_err(|e| e.to_string())?;
        let devices_path = data_dir.join("devices.json");
        let layouts_path = data_dir.join("layouts.json");

        let devices: Vec<Device> = if devices_path.exists() {
            let raw = fs::read_to_string(&devices_path).map_err(|e| e.to_string())?;
            serde_json::from_str(&raw).unwrap_or_default()
        } else {
            let seed = vec![
                Device {
                    id: "demo-hik-1".to_string(),
                    name: "Entrada Principal (Hikvision Demo)".to_string(),
                    vendor: Vendor::Hikvision,
                    serial_number: "HIK-DS2CD-DEMO01".to_string(),
                    username: "admin".to_string(),
                    password: String::new(),
                    verification_code: String::new(),
                    total_channels: 2,
                    is_demo: true,
                },
                Device {
                    id: "demo-dahua-1".to_string(),
                    name: "Bodega Trasera (Dahua Demo)".to_string(),
                    vendor: Vendor::Dahua,
                    serial_number: "DH-IPC-DEMO02".to_string(),
                    username: "admin".to_string(),
                    password: String::new(),
                    verification_code: String::new(),
                    total_channels: 2,
                    is_demo: true,
                },
            ];
            let json = serde_json::to_string_pretty(&seed).map_err(|e| e.to_string())?;
            fs::write(&devices_path, json).map_err(|e| e.to_string())?;
            seed
        };

        let layouts: HashMap<String, WindowLayout> = if layouts_path.exists() {
            let raw = fs::read_to_string(&layouts_path).map_err(|e| e.to_string())?;
            serde_json::from_str(&raw).unwrap_or_default()
        } else {
            HashMap::new()
        };

        Ok(Self {
            devices_path,
            layouts_path,
            devices: Mutex::new(devices),
            layouts: Mutex::new(layouts),
        })
    }

    pub fn list_devices_masked(&self) -> Vec<Device> {
        self.devices
            .lock()
            .unwrap()
            .iter()
            .map(|d| {
                let mut cloned = d.clone();
                cloned.password.clear();
                cloned.verification_code.clear();
                cloned
            })
            .collect()
    }

    pub fn get_device(&self, id: &str) -> Option<Device> {
        self.devices
            .lock()
            .unwrap()
            .iter()
            .find(|d| d.id == id)
            .cloned()
    }

    pub fn add_device(&self, dev: Device) -> Result<(), String> {
        let mut guard = self.devices.lock().unwrap();
        guard.push(dev);
        let json = serde_json::to_string_pretty(&*guard).map_err(|e| e.to_string())?;
        fs::write(&self.devices_path, json).map_err(|e| e.to_string())
    }

    pub fn delete_device(&self, id: &str) -> Result<bool, String> {
        let mut guard = self.devices.lock().unwrap();
        let before = guard.len();
        guard.retain(|d| d.id != id);
        if guard.len() == before {
            return Ok(false);
        }
        let json = serde_json::to_string_pretty(&*guard).map_err(|e| e.to_string())?;
        fs::write(&self.devices_path, json).map_err(|e| e.to_string())?;
        Ok(true)
    }

    pub fn get_layout(&self, window_label: &str) -> Option<WindowLayout> {
        self.layouts.lock().unwrap().get(window_label).cloned()
    }

    pub fn save_layout(&self, window_label: String, layout: WindowLayout) -> Result<(), String> {
        let mut guard = self.layouts.lock().unwrap();
        guard.insert(window_label, layout);
        let json = serde_json::to_string_pretty(&*guard).map_err(|e| e.to_string())?;
        fs::write(&self.layouts_path, json).map_err(|e| e.to_string())
    }

    pub fn list_saved_windows(&self) -> Vec<String> {
        self.layouts.lock().unwrap().keys().cloned().collect()
    }
}
