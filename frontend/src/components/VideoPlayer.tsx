import { useEffect, useRef, useState } from 'react'
import { Camera, Maximize2, Minimize2, RefreshCw, Volume2, VolumeX, X } from 'lucide-react'
import { activateStream, deactivateStream } from '../api'
import type { Device } from '../types'

interface VideoPlayerProps {
  device: Device | null
  channelNumber: number
  quality: 'sub' | 'main'
  isMaximized: boolean
  onToggleMaximize: () => void
  onClearSlot: () => void
  onDropChannel: (deviceId: string, channelNumber: number) => void
}

type StreamState = 'idle' | 'connecting' | 'live' | 'error'

export function VideoPlayer({
  device,
  channelNumber,
  quality,
  isMaximized,
  onToggleMaximize,
  onClearSlot,
  onDropChannel,
}: VideoPlayerProps) {
  const videoRef = useRef<HTMLVideoElement | null>(null)
  const [state, setState] = useState<StreamState>('idle')
  const [errorMsg, setErrorMsg] = useState<string>('')
  const [muted, setMuted] = useState(true)
  const [protocol, setProtocol] = useState<'WebRTC' | 'MSE' | ''>('')
  const [retryTick, setRetryTick] = useState(0)

  useEffect(() => {
    if (!device) {
      setState('idle')
      setErrorMsg('')
      setProtocol('')
      return
    }

    let cancelled = false
    let pc: RTCPeerConnection | null = null
    let ws: WebSocket | null = null
    let activeStreamName = ''

    const cleanup = () => {
      if (pc) {
        pc.close()
        pc = null
      }
      if (ws) {
        ws.close()
        ws = null
      }
      if (videoRef.current) {
        videoRef.current.srcObject = null
        videoRef.current.removeAttribute('src')
      }
      if (activeStreamName) {
        deactivateStream(activeStreamName)
        activeStreamName = ''
      }
    }

    const startMSE = (go2rtcBase: string, streamName: string) => {
      if (cancelled || !videoRef.current) return
      const wsBase = go2rtcBase.replace(/^http/, 'ws')
      const ms = new MediaSource()
      const video = videoRef.current
      video.src = URL.createObjectURL(ms)

      ms.addEventListener('sourceopen', () => {
        if (cancelled) return
        ws = new WebSocket(`${wsBase}/api/ws?src=${encodeURIComponent(streamName)}`)
        ws.binaryType = 'arraybuffer'
        let sb: SourceBuffer | null = null
        const queue: ArrayBuffer[] = []

        const flush = () => {
          if (sb && !sb.updating && queue.length > 0) {
            const buf = queue.shift()
            if (buf) sb.appendBuffer(buf)
          }
        }

        ws.onopen = () => {
          ws?.send(JSON.stringify({ type: 'mse' }))
        }

        ws.onmessage = (ev) => {
          if (typeof ev.data === 'string') {
            const msg = JSON.parse(ev.data)
            if (msg.type === 'mse' && msg.value) {
              try {
                sb = ms.addSourceBuffer(msg.value)
                sb.mode = 'segments'
                sb.addEventListener('updateend', flush)
                setProtocol('MSE')
                setState('live')
              } catch {
                setState('error')
                setErrorMsg('Codec no soportado en MSE')
              }
            }
          } else if (ev.data instanceof ArrayBuffer) {
            queue.push(ev.data)
            flush()
          }
        }

        ws.onerror = () => {
          if (!cancelled) {
            setState('error')
            setErrorMsg('Error de conexión MSE')
          }
        }
      })
    }

    const connect = async () => {
      setState('connecting')
      setErrorMsg('')
      setProtocol('')

      try {
        const res = await activateStream(device.id, channelNumber, quality)
        if (cancelled) return
        activeStreamName = res.streamName

        pc = new RTCPeerConnection({
          iceServers: [{ urls: 'stun:stun.l.google.com:19302' }],
        })
        pc.addTransceiver('video', { direction: 'recvonly' })
        pc.addTransceiver('audio', { direction: 'recvonly' })

        pc.ontrack = (ev) => {
          if (cancelled || !videoRef.current) return
          const stream = ev.streams[0] ?? new MediaStream([ev.track])
          if (videoRef.current.srcObject !== stream) {
            videoRef.current.srcObject = stream
            videoRef.current.play().catch(() => {})
          }
          setProtocol('WebRTC')
          setState('live')
        }

        pc.oniceconnectionstatechange = () => {
          if (!pc || cancelled) return
          if (pc.iceConnectionState === 'failed' || pc.iceConnectionState === 'disconnected') {
            pc.close()
            pc = null
            startMSE(res.go2rtcBase, res.streamName)
          }
        }

        const offer = await pc.createOffer()
        await pc.setLocalDescription(offer)

        const sdpRes = await fetch(
          `${res.go2rtcBase}/api/webrtc?src=${encodeURIComponent(res.streamName)}`,
          {
            method: 'POST',
            headers: { 'Content-Type': 'application/sdp' },
            body: offer.sdp,
          }
        )

        if (!sdpRes.ok) {
          pc.close()
          pc = null
          startMSE(res.go2rtcBase, res.streamName)
          return
        }

        const answerSdp = await sdpRes.text()
        if (cancelled || !pc) return
        await pc.setRemoteDescription({ type: 'answer', sdp: answerSdp })
      } catch (err) {
        if (!cancelled) {
          setState('error')
          setErrorMsg(err instanceof Error ? err.message : 'Error de conexión P2P')
        }
      }
    }

    connect()

    return () => {
      cancelled = true
      cleanup()
    }
  }, [device, channelNumber, quality, retryTick])

  const takeSnapshot = () => {
    const video = videoRef.current
    if (!video || video.videoWidth === 0) return
    const canvas = document.createElement('canvas')
    canvas.width = video.videoWidth
    canvas.height = video.videoHeight
    const ctx = canvas.getContext('2d')
    if (!ctx) return
    ctx.drawImage(video, 0, 0)
    const link = document.createElement('a')
    link.download = `${device?.name || 'camera'}-ch${channelNumber}-${Date.now()}.png`
    link.href = canvas.toDataURL('image/png')
    link.click()
  }

  return (
    <div
      onDragOver={(e) => e.preventDefault()}
      onDrop={(e) => {
        e.preventDefault()
        const raw = e.dataTransfer.getData('application/json')
        if (!raw) return
        try {
          const parsed = JSON.parse(raw)
          if (parsed.deviceId && parsed.channelNumber) {
            onDropChannel(parsed.deviceId, parsed.channelNumber)
          }
        } catch {
          // ignore invalid drop
        }
      }}
      onDoubleClick={() => device && onToggleMaximize()}
      style={{
        position: 'relative',
        background: '#111827',
        border: '1px solid #1f2937',
        borderRadius: 8,
        overflow: 'hidden',
        display: 'flex',
        alignItems: 'center',
        justifyContent: 'center',
        minHeight: 0,
      }}
    >
      {!device ? (
        <div style={{ textAlign: 'center', color: '#6b7280', fontSize: 13, padding: 16 }}>
          Arrastra una cámara aquí o haz clic en un canal
        </div>
      ) : (
        <>
          <video
            ref={videoRef}
            autoPlay
            playsInline
            muted={muted}
            style={{
              width: '100%',
              height: '100%',
              objectFit: 'contain',
              background: '#000',
            }}
          />

          {/* Top overlay */}
          <div
            style={{
              position: 'absolute',
              top: 0,
              left: 0,
              right: 0,
              padding: '6px 10px',
              background: 'linear-gradient(180deg, rgba(0,0,0,0.75) 0%, transparent 100%)',
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 8,
            }}
          >
            <div style={{ display: 'flex', alignItems: 'center', gap: 6, minWidth: 0 }}>
              <span
                style={{
                  fontSize: 10,
                  fontWeight: 700,
                  padding: '2px 6px',
                  borderRadius: 4,
                  textTransform: 'uppercase',
                  background: device.vendor === 'hikvision' ? '#991b1b' : '#1d4ed8',
                  color: '#fff',
                  flexShrink: 0,
                }}
              >
                {device.vendor === 'hikvision' ? 'HIK' : 'DAHUA'}
              </span>
              <span
                style={{
                  fontSize: 12,
                  fontWeight: 600,
                  color: '#f3f4f6',
                  whiteSpace: 'nowrap',
                  overflow: 'hidden',
                  textOverflow: 'ellipsis',
                }}
              >
                {device.name} · CH{channelNumber}
              </span>
              {protocol && (
                <span style={{ fontSize: 10, color: '#9ca3af', flexShrink: 0 }}>
                  ({protocol} · {quality})
                </span>
              )}
            </div>

            <div style={{ display: 'flex', alignItems: 'center', gap: 4 }}>
              <button
                title={muted ? 'Activar audio' : 'Silenciar'}
                onClick={() => setMuted((m) => !m)}
                style={iconBtnStyle}
              >
                {muted ? <VolumeX size={14} /> : <Volume2 size={14} />}
              </button>
              <button title="Captura PNG" onClick={takeSnapshot} style={iconBtnStyle}>
                <Camera size={14} />
              </button>
              <button
                title="Reconectar"
                onClick={() => setRetryTick((t) => t + 1)}
                style={iconBtnStyle}
              >
                <RefreshCw size={14} />
              </button>
              <button
                title={isMaximized ? 'Restaurar grilla' : 'Maximizar'}
                onClick={onToggleMaximize}
                style={iconBtnStyle}
              >
                {isMaximized ? <Minimize2 size={14} /> : <Maximize2 size={14} />}
              </button>
              <button title="Quitar de celda" onClick={onClearSlot} style={iconBtnStyle}>
                <X size={14} />
              </button>
            </div>
          </div>

          {/* Center status overlay */}
          {state === 'connecting' && (
            <div style={centerOverlayStyle}>
              <div style={{ fontSize: 13, fontWeight: 500 }}>Conectando P2P...</div>
              <div style={{ fontSize: 11, color: '#9ca3af', marginTop: 4 }}>
                SN: {device.serialNumber}
              </div>
            </div>
          )}

          {state === 'error' && (
            <div style={centerOverlayStyle}>
              <div style={{ fontSize: 13, fontWeight: 600, color: '#f87171' }}>
                Error de conexión
              </div>
              <div
                style={{
                  fontSize: 11,
                  color: '#d1d5db',
                  marginTop: 4,
                  maxWidth: 260,
                  textAlign: 'center',
                }}
              >
                {errorMsg}
              </div>
              <button
                onClick={() => setRetryTick((t) => t + 1)}
                style={{
                  marginTop: 10,
                  padding: '5px 12px',
                  borderRadius: 6,
                  border: '1px solid #374151',
                  background: '#1f2937',
                  color: '#fff',
                  fontSize: 12,
                }}
              >
                Reintentar
              </button>
            </div>
          )}
        </>
      )}
    </div>
  )
}

const iconBtnStyle: React.CSSProperties = {
  background: 'rgba(17, 24, 39, 0.7)',
  border: '1px solid rgba(255,255,255,0.12)',
  borderRadius: 5,
  color: '#e5e7eb',
  padding: 4,
  display: 'inline-flex',
  alignItems: 'center',
  justifyContent: 'center',
}

const centerOverlayStyle: React.CSSProperties = {
  position: 'absolute',
  inset: 0,
  background: 'rgba(11, 15, 23, 0.78)',
  display: 'flex',
  flexDirection: 'column',
  alignItems: 'center',
  justifyContent: 'center',
  padding: 16,
  pointerEvents: 'auto',
}
