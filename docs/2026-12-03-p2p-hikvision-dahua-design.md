# Diseño: App de Escritorio Unificada P2P Hikvision y Dahua

**Fecha:** 2026-12-03  
**Estado:** Aprobado para revisión de especificación  
**Alcance MVP:** Vista en vivo (Live View) en grilla multicámara para equipos Hikvision y Dahua mediante P2P Cloud (número de serie), en app de escritorio local para macOS y Windows.

---

## 1. Objetivo y Alcance

Construir una aplicación de escritorio multiplataforma (macOS Apple Silicon/Intel y Windows x64) que permita visualizar en una sola grilla cámaras, DVRs y NVRs de **Hikvision** y **Dahua** conectando exclusivamente por **P2P Cloud** (número de serie / sin port forwarding ni VPN).

### Dentro del alcance (MVP)
- Gestión local de equipos Hikvision (Hik-Connect / EZVIZ) y Dahua (DMSS / Easy4ip).
- Conexión bajo demanda vía túneles P2P locales unificados mediante `go2rtc`.
- Grilla multicámara (`1x1`, `2x2`, `3x3`, `4x4`) con reproducción de baja latencia (WebRTC con fallback a MSE/fMP4 para H.265).
- Cambio automático entre *substream* (grilla) y *mainstream* (vista maximizada `1x1`).
- Persistencia local de equipos, vistas y credenciales seguras.

### Fuera del alcance (MVP)
- Reproducción de grabaciones (Playback / línea de tiempo).
- Control PTZ y audio bidireccional.
- Alertas push / eventos inteligentes.
- Gestión multiusuario o despliegue SaaS/Cloud.

---

## 2. Arquitectura General

La aplicación utiliza una arquitectura de tres capas desacopladas ejecutándose localmente en el equipo del usuario:

```text
┌───────────────────────────────────────────────────────────┐
│  1. Frontend UI (React + TypeScript + Vite + Tailwind)    │
│     • Grilla multicámara (1x1, 2x2, 3x3, 4x4)             │
│     • Alta/edición de equipos Hikvision y Dahua           │
│     • Reproductor WebRTC / MSE con fallback automático    │
└─────────────────────────▲─────────────────────────────────┘
                          │ HTTP / WebSocket (127.0.0.1) + Tauri IPC
┌─────────────────────────▼─────────────────────────────────┐
│  2. Core Desktop & Orquestador (Tauri v2 / Rust)          │
│     • Gestión de ciclo de vida de sidecars                │
│     • Persistencia en SQLite + Llavero del SO (Keychain)  │
│     • Supervisión y reinicio automático de procesos       │
└─────────────────────────▲─────────────────────────────────┘
                          │ Control / API HTTP local
┌─────────────────────────▼─────────────────────────────────┐
│  3. Capa P2P y Streaming (Sidecars locales)               │
│     • go2rtc (motor único: RTSP/SRT -> WebRTC / MSE)      │
│     • Conector Dahua P2P (túnel PTCP -> RTSP local)       │
│     • Conector Hikvision P2P (Hik-Connect/EZVIZ -> stream)│
└───────────────────────────────────────────────────────────┘
```

### Decisiones tecnológicas clave
1. **Tauri v2 (Rust) + React/TypeScript:** Binario ligero para macOS y Windows, integración nativa con el llavero del sistema operativo y control directo de procesos *sidecar*.
2. **`go2rtc` embebido:** Actúa como plano de datos único. Recibe flujos locales de ambos conectores P2P y los expone uniformemente por WebRTC y MSE (fMP4), aislando al frontend de las diferencias entre fabricantes.

---

## 3. Modelo de Datos y Adaptadores

### 3.1 Modelo Unificado

- **`Device`**
  - `id`: UUID
  - `name`: string (nombre visible)
  - `vendor`: `"hikvision"` | `"dahua"`
  - `serialNumber`: string
  - `username`: string (generalmente `admin`)
  - `passwordRef`: referencia a secreto en Keychain/Credential Manager del SO
  - `verificationCodeRef`: referencia a secreto en Keychain (requerido para cifrado de stream en Hikvision)
  - `cloudAccountId`: identificador opcional de sesión Hik-Connect / EZVIZ
  - `totalChannels`: number (1 para cámara IP, N para DVR/NVR)
- **`Channel`**
  - `id`: UUID
  - `deviceId`: UUID
  - `channelNumber`: number (1..N)
  - `label`: string
  - `preferredGridQuality`: `"sub"` | `"main"`
- **`GridLayout`**
  - `id`: UUID
  - `name`: string
  - `layout`: `"1x1"` | `"2x2"` | `"3x3"` | `"4x4"`
  - `slots`: arreglo de `{ slotIndex: number, channelId: UUID | null }`

### 3.2 Flujo de Conexión P2P (Lazy Streaming)

Los túneles P2P se activan únicamente cuando un canal se asigna a una celda visible en la grilla y se liberan tras un periodo de gracia de 10 segundos al ocultarse.

1. **Conector Dahua P2P (Easy4ip / DMSS):**
   - Inicia sesión/handshake contra la infraestructura P2P usando `serialNumber`.
   - Levanta un túnel TCP local en `127.0.0.1:<puerto_libre>` hacia el puerto `554` del dispositivo remoto.
   - Registra el stream en `go2rtc` (`PUT /api/streams`) con formato:
     `rtsp://camera.example.invalid/stream`
2. **Conector Hikvision P2P (Hik-Connect / EZVIZ):**
   - Autentica sesión cloud (si aplica) y negocia `P2P_SETUP` (UDP hole-punching o relay SRT/TCP) usando `serialNumber` y `verificationCode`.
   - Entrega el flujo desempaquetado (H.264/H.265 + audio) al stream registrado en `go2rtc`.
3. **Consumo en Frontend:**
   - El reproductor solicita el stream a `go2rtc` por **WebRTC**.
   - Si el stream usa **H.265/HEVC** y el WebView no logra negociar WebRTC, conmuta automáticamente a **MSE (fMP4)** sobre WebSocket.

---

## 4. Interfaz de Usuario (UI)

- **Barra lateral de dispositivos:** Lista agrupada por equipo con badge de marca (`Hikvision` / `Dahua`), estado de conexión y canales desplegables. Incluye modal **"+ Agregar equipo"** que adapta dinámicamente los campos según la marca seleccionada.
- **Grilla multicámara:** Selectores `1x1`, `2x2`, `3x3`, `4x4`. Asignación de canales mediante clic o drag-and-drop.
- **Maximizar canal:** Doble clic sobre cualquier celda cambia temporalmente a vista `1x1` y solicita el *mainstream* (alta resolución); otro doble clic restaura la grilla y vuelve a *substream*.
- **Overlay por celda:** Nombre de cámara, etiqueta de marca, estado (`Conectando P2P...`, `En vivo`, `Reconectando`), botón de silencio/audio y captura de imagen local (PNG).

---

## 5. Manejo de Errores y Resiliencia

- **Errores tipificados en UI:** Distinguir entre *dispositivo offline en nube*, *credenciales o verification code incorrectos*, *timeout de negociación P2P/relay* y *codec incompatible*.
- **Reconexión automática:** Cada túnel maneja su propio ciclo con *backoff* exponencial (`2s -> 5s -> 15s -> 30s`) sin bloquear otros canales activos, más botón de reintento manual.
- **Supervisión de sidecars:** El proceso Rust de Tauri monitorea `go2rtc` y los conectores; ante una caída inesperada, reinicia el proceso y re-registra los streams de la grilla activa.

---

## 6. Estrategia de Pruebas

1. **Pruebas unitarias:** Validación de datos/seriales, gestión de slots de grilla, persistencia en SQLite y lógica de backoff de reconexión.
2. **Pruebas de integración (sin hardware):** Servidor RTSP de prueba generado con `ffmpeg` conectado a `go2rtc` para verificar la reproducción WebRTC/MSE, cambio `sub`/`main` y reinicio de sidecars.
3. **Pruebas End-to-End con hardware real:** Verificación manual guiada conectando al menos 1 equipo Hikvision y 1 equipo Dahua ubicados en redes externas detrás de CGNAT usando únicamente su número de serie.
