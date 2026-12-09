import { invoke } from '@tauri-apps/api/core'
import type {
  ActivateStreamResponse,
  CreateDevicePayload,
  Device,
  MonitorInfo,
  WindowLayout,
} from './types'

const API_BASE = 'http://127.0.0.1:8080'

export function isTauri(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window
}

async function parseJsonOrThrow<T>(res: Response, fallbackMsg: string): Promise<T> {
  const text = await res.text()
  let data: any = null
  try {
    data = text ? JSON.parse(text) : null
  } catch {
    if (!res.ok) {
      throw new Error(`${fallbackMsg} (HTTP ${res.status}): ${text.slice(0, 140)}`)
    }
    throw new Error(`Respuesta inválida del servidor: ${text.slice(0, 140)}`)
  }
  if (!res.ok) {
    throw new Error(data?.error || `${fallbackMsg} (HTTP ${res.status})`)
  }
  return data as T
}

export async function fetchDevices(): Promise<Device[]> {
  if (isTauri()) return invoke<Device[]>('list_devices')
  const res = await fetch(`${API_BASE}/api/devices`)
  return parseJsonOrThrow<Device[]>(res, 'Error cargando dispositivos')
}

export async function createDevice(payload: CreateDevicePayload): Promise<Device> {
  if (isTauri()) return invoke<Device>('add_device', { payload })
  const res = await fetch(`${API_BASE}/api/devices`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
  })
  return parseJsonOrThrow<Device>(res, 'Error creando dispositivo')
}

export async function syncHikConnect(payload: {
  username: string
  password: string
  verificationCode?: string
}): Promise<Device[]> {
  if (isTauri()) {
    return invoke<Device[]>('sync_hikconnect', {
      username: payload.username,
      password: payload.password,
      verificationCode: payload.verificationCode ?? null,
    })
  }
  const res = await fetch(`${API_BASE}/api/hikconnect/sync`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
  })
  return parseJsonOrThrow<Device[]>(res, 'Error iniciando sesión en Hik-Connect')
}

export async function deleteDevice(id: string): Promise<void> {
  if (isTauri()) return invoke<void>('delete_device', { id })
  const res = await fetch(`${API_BASE}/api/devices/${encodeURIComponent(id)}`, {
    method: 'DELETE',
  })
  await parseJsonOrThrow<unknown>(res, 'Error eliminando dispositivo')
}

export async function activateStream(
  deviceId: string,
  channelNumber: number,
  quality: 'sub' | 'main'
): Promise<ActivateStreamResponse> {
  if (isTauri()) {
    return invoke<ActivateStreamResponse>('activate_stream', {
      deviceId,
      channelNumber,
      quality,
    })
  }
  const res = await fetch(`${API_BASE}/api/streams/activate`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ deviceId, channelNumber, quality }),
  })
  return parseJsonOrThrow<ActivateStreamResponse>(res, 'Error activando stream')
}

export async function deactivateStream(streamName: string): Promise<void> {
  if (isTauri()) {
    await invoke<void>('deactivate_stream', { streamName }).catch(() => {})
    return
  }
  await fetch(`${API_BASE}/api/streams/deactivate`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ streamName }),
  }).catch(() => {})
}

export async function listMonitors(): Promise<MonitorInfo[]> {
  if (!isTauri()) return []
  return invoke<MonitorInfo[]>('list_monitors')
}

export async function openMonitorWindow(monitorIndex: number, fullscreen = false): Promise<string> {
  if (!isTauri()) throw new Error('Multi-monitor requiere la app de escritorio Tauri')
  return invoke<string>('open_monitor_window', { monitorIndex, fullscreen })
}

export async function getLayout(windowLabel: string): Promise<WindowLayout | null> {
  if (!isTauri()) {
    const raw = localStorage.getItem(`layout:${windowLabel}`)
    return raw ? (JSON.parse(raw) as WindowLayout) : null
  }
  return invoke<WindowLayout | null>('get_layout', { windowLabel })
}

export async function saveLayout(windowLabel: string, layout: WindowLayout): Promise<void> {
  if (!isTauri()) {
    localStorage.setItem(`layout:${windowLabel}`, JSON.stringify(layout))
    return
  }
  await invoke<void>('save_layout', { windowLabel, layout })
}
