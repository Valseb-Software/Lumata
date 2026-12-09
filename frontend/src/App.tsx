import { useEffect, useMemo, useRef, useState } from 'react'
import {
  ChevronDown,
  ChevronRight,
  Grid2x2,
  Grid3x3,
  Monitor,
  PanelLeftClose,
  PanelLeftOpen,
  Plus,
  Square,
  Trash2,
  Video,
} from 'lucide-react'
import {
  createDevice,
  deleteDevice,
  fetchDevices,
  getLayout,
  isTauri,
  listMonitors,
  openMonitorWindow,
  saveLayout,
} from './api'
import { AddDeviceModal } from './components/AddDeviceModal'
import { VideoPlayer } from './components/VideoPlayer'
import type { CreateDevicePayload, Device, GridMode, GridSlot, MonitorInfo } from './types'

const GRID_COUNTS: Record<GridMode, number> = {
  '1x1': 1,
  '2x2': 4,
  '3x3': 9,
  '4x4': 16,
}

function getWindowLabel(): string {
  const params = new URLSearchParams(window.location.search)
  return params.get('window') || 'main'
}

export default function App() {
  const windowLabel = useMemo(() => getWindowLabel(), [])
  const isSecondary = windowLabel !== 'main'

  const [devices, setDevices] = useState<Device[]>([])
  const [expanded, setExpanded] = useState<Record<string, boolean>>({})
  const [sidebarOpen, setSidebarOpen] = useState(!isSecondary)
  const [gridMode, setGridMode] = useState<GridMode>('2x2')
  const [maximizedSlot, setMaximizedSlot] = useState<number | null>(null)
  const [slots, setSlots] = useState<GridSlot[]>(() =>
    Array.from({ length: 16 }, (_, i) => ({ slotIndex: i, device: null, channelNumber: 1 }))
  )
  const [modalOpen, setModalOpen] = useState(false)
  const [monitors, setMonitors] = useState<MonitorInfo[]>([])
  const [monitorMenuOpen, setMonitorMenuOpen] = useState(false)
  const layoutLoadedRef = useRef(false)

  useEffect(() => {
    Promise.all([fetchDevices(), getLayout(windowLabel)])
      .then(([list, saved]) => {
        setDevices(list)
        const exp: Record<string, boolean> = {}
        list.forEach((d) => {
          exp[d.id] = true
        })
        setExpanded(exp)

        if (saved) {
          setGridMode(saved.gridMode || '2x2')
          setSlots(
            Array.from({ length: 16 }, (_, i) => {
              const s = saved.slots.find((x) => x.slotIndex === i)
              const dev = s?.deviceId ? list.find((d) => d.id === s.deviceId) || null : null
              return {
                slotIndex: i,
                device: dev,
                channelNumber: s?.channelNumber || 1,
              }
            })
          )
        } else if (!isSecondary) {
          setSlots((prev) => {
            const next = [...prev]
            let idx = 0
            for (const dev of list) {
              if (idx < 4 && !next[idx].device) {
                next[idx] = { slotIndex: idx, device: dev, channelNumber: 1 }
                idx++
              }
            }
            return next
          })
        }
        layoutLoadedRef.current = true
      })
      .catch(console.error)
  }, [windowLabel, isSecondary])

  useEffect(() => {
    if (!layoutLoadedRef.current) return
    saveLayout(windowLabel, {
      gridMode,
      slots: slots.map((s) => ({
        slotIndex: s.slotIndex,
        deviceId: s.device ? s.device.id : null,
        channelNumber: s.channelNumber,
      })),
    }).catch(() => {})
  }, [windowLabel, gridMode, slots])

  const refreshMonitors = async () => {
    const list = await listMonitors().catch(() => [])
    setMonitors(list)
    setMonitorMenuOpen((o) => !o)
  }

  const visibleSlots = useMemo(() => {
    if (maximizedSlot !== null) {
      return [slots[maximizedSlot]]
    }
    return slots.slice(0, GRID_COUNTS[gridMode])
  }, [slots, gridMode, maximizedSlot])

  const assignToSlot = (slotIndex: number, device: Device, channelNumber: number) => {
    setSlots((prev) =>
      prev.map((s) => (s.slotIndex === slotIndex ? { ...s, device, channelNumber } : s))
    )
  }

  const assignToNextAvailable = (device: Device, channelNumber: number) => {
    const count = GRID_COUNTS[gridMode]
    const emptyIdx = slots.slice(0, count).findIndex((s) => !s.device)
    const target = emptyIdx >= 0 ? emptyIdx : 0
    assignToSlot(target, device, channelNumber)
  }

  const handleAddDevice = async (payload: CreateDevicePayload) => {
    const created = await createDevice(payload)
    setDevices((prev) => [...prev, created])
    setExpanded((prev) => ({ ...prev, [created.id]: true }))
  }

  const handleDeleteDevice = async (id: string) => {
    await deleteDevice(id)
    setDevices((prev) => prev.filter((d) => d.id !== id))
    setSlots((prev) =>
      prev.map((s) => (s.device?.id === id ? { ...s, device: null, channelNumber: 1 } : s))
    )
  }

  const cols =
    maximizedSlot !== null
      ? 1
      : gridMode === '1x1'
        ? 1
        : gridMode === '2x2'
          ? 2
          : gridMode === '3x3'
            ? 3
            : 4

  return (
    <div style={{ display: 'flex', height: '100vh', width: '100vw', background: '#0b0f17' }}>
      {/* Sidebar */}
      {sidebarOpen && (
        <aside
          style={{
            width: 280,
            borderRight: '1px solid #1f2937',
            background: '#0f1623',
            display: 'flex',
            flexDirection: 'column',
            flexShrink: 0,
          }}
        >
          <div
            style={{
              padding: '14px 16px',
              borderBottom: '1px solid #1f2937',
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
            }}
          >
            <div>
              <div style={{ fontWeight: 700, fontSize: 15, color: '#f9fafb' }}>P2P Unified</div>
              <div style={{ fontSize: 11, color: '#9ca3af' }}>
                {isSecondary ? windowLabel : 'Hikvision + Dahua'}
              </div>
            </div>
            {!isSecondary && (
              <button
                onClick={() => setModalOpen(true)}
                style={{
                  display: 'inline-flex',
                  alignItems: 'center',
                  gap: 5,
                  padding: '6px 10px',
                  borderRadius: 6,
                  border: 'none',
                  background: '#2563eb',
                  color: '#fff',
                  fontSize: 12,
                  fontWeight: 600,
                }}
              >
                <Plus size={14} /> Agregar
              </button>
            )}
          </div>

          <div style={{ flex: 1, overflowY: 'auto', padding: 10 }}>
            {devices.map((dev) => {
              const isOpen = !!expanded[dev.id]
              return (
                <div
                  key={dev.id}
                  style={{
                    marginBottom: 8,
                    border: '1px solid #1f2937',
                    borderRadius: 8,
                    background: '#111827',
                  }}
                >
                  <div
                    style={{
                      display: 'flex',
                      alignItems: 'center',
                      justifyContent: 'space-between',
                      padding: '8px 10px',
                    }}
                  >
                    <button
                      onClick={() => setExpanded((p) => ({ ...p, [dev.id]: !isOpen }))}
                      style={{
                        display: 'flex',
                        alignItems: 'center',
                        gap: 6,
                        background: 'transparent',
                        border: 'none',
                        color: '#f3f4f6',
                        padding: 0,
                        textAlign: 'left',
                        minWidth: 0,
                        flex: 1,
                      }}
                    >
                      {isOpen ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
                      <span
                        style={{
                          fontSize: 9,
                          fontWeight: 700,
                          padding: '2px 5px',
                          borderRadius: 4,
                          background: dev.vendor === 'hikvision' ? '#991b1b' : '#1d4ed8',
                          color: '#fff',
                          flexShrink: 0,
                        }}
                      >
                        {dev.vendor === 'hikvision' ? 'HIK' : 'DAHUA'}
                      </span>
                      <span
                        style={{
                          fontSize: 12,
                          fontWeight: 600,
                          whiteSpace: 'nowrap',
                          overflow: 'hidden',
                          textOverflow: 'ellipsis',
                        }}
                      >
                        {dev.name}
                      </span>
                    </button>
                    {!isSecondary && (
                      <button
                        title="Eliminar equipo"
                        onClick={() => handleDeleteDevice(dev.id)}
                        style={{
                          background: 'transparent',
                          border: 'none',
                          color: '#6b7280',
                          padding: 2,
                        }}
                      >
                        <Trash2 size={13} />
                      </button>
                    )}
                  </div>

                  {isOpen && (
                    <div
                      style={{
                        padding: '0 8px 8px 24px',
                        display: 'flex',
                        flexDirection: 'column',
                        gap: 4,
                      }}
                    >
                      {Array.from({ length: dev.totalChannels }, (_, idx) => idx + 1).map((ch) => (
                        <div
                          key={ch}
                          draggable
                          onDragStart={(e) => {
                            e.dataTransfer.setData(
                              'application/json',
                              JSON.stringify({ deviceId: dev.id, channelNumber: ch })
                            )
                          }}
                          onClick={() => assignToNextAvailable(dev, ch)}
                          style={{
                            display: 'flex',
                            alignItems: 'center',
                            gap: 6,
                            padding: '5px 8px',
                            borderRadius: 5,
                            background: '#1a2232',
                            color: '#d1d5db',
                            fontSize: 12,
                            cursor: 'pointer',
                          }}
                        >
                          <Video size={13} color="#60a5fa" />
                          <span>Canal {ch}</span>
                          {dev.isDemo && (
                            <span style={{ marginLeft: 'auto', fontSize: 10, color: '#6b7280' }}>
                              Demo
                            </span>
                          )}
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              )
            })}
          </div>
        </aside>
      )}

      {/* Main Grid Area */}
      <main style={{ flex: 1, display: 'flex', flexDirection: 'column', minWidth: 0 }}>
        <header
          style={{
            height: 50,
            borderBottom: '1px solid #1f2937',
            padding: '0 14px',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            background: '#0f1623',
            gap: 10,
          }}
        >
          <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
            <button
              title={sidebarOpen ? 'Ocultar barra lateral' : 'Mostrar barra lateral'}
              onClick={() => setSidebarOpen((s) => !s)}
              style={{
                display: 'inline-flex',
                alignItems: 'center',
                justifyContent: 'center',
                padding: 6,
                borderRadius: 6,
                border: '1px solid #1f2937',
                background: '#111827',
                color: '#d1d5db',
              }}
            >
              {sidebarOpen ? <PanelLeftClose size={15} /> : <PanelLeftOpen size={15} />}
            </button>
            <div style={{ fontSize: 13, color: '#9ca3af' }}>
              {maximizedSlot !== null
                ? 'Vista maximizada (Mainstream)'
                : `${isSecondary ? `${windowLabel} · ` : ''}Grilla (${gridMode}) — doble clic para maximizar`}
            </div>
          </div>

          <div style={{ display: 'flex', alignItems: 'center', gap: 6, position: 'relative' }}>
            {!isSecondary && isTauri() && (
              <div style={{ position: 'relative' }}>
                <button
                  onClick={refreshMonitors}
                  style={{
                    display: 'inline-flex',
                    alignItems: 'center',
                    gap: 5,
                    padding: '5px 10px',
                    borderRadius: 6,
                    border: '1px solid #1f2937',
                    background: '#111827',
                    color: '#e5e7eb',
                    fontSize: 12,
                  }}
                >
                  <Monitor size={13} /> Pantallas
                </button>
                {monitorMenuOpen && (
                  <div
                    style={{
                      position: 'absolute',
                      right: 0,
                      top: '110%',
                      width: 260,
                      background: '#111827',
                      border: '1px solid #374151',
                      borderRadius: 8,
                      padding: 8,
                      zIndex: 40,
                      display: 'flex',
                      flexDirection: 'column',
                      gap: 6,
                    }}
                  >
                    <div style={{ fontSize: 11, color: '#9ca3af', padding: '2px 4px' }}>
                      Abrir layout independiente en:
                    </div>
                    {monitors.map((m) => (
                      <div
                        key={m.index}
                        style={{
                          display: 'flex',
                          alignItems: 'center',
                          justifyContent: 'space-between',
                          gap: 6,
                          padding: '6px 8px',
                          borderRadius: 6,
                          background: '#1a2232',
                          fontSize: 12,
                        }}
                      >
                        <div>
                          <div style={{ fontWeight: 600 }}>
                            Monitor {m.index + 1} {m.isPrimary ? '(Principal)' : ''}
                          </div>
                          <div style={{ fontSize: 10, color: '#9ca3af' }}>
                            {m.width}×{m.height}
                          </div>
                        </div>
                        <div style={{ display: 'flex', gap: 4 }}>
                          <button
                            onClick={() => {
                              openMonitorWindow(m.index, false)
                              setMonitorMenuOpen(false)
                            }}
                            style={miniBtnStyle}
                          >
                            Ventana
                          </button>
                          <button
                            onClick={() => {
                              openMonitorWindow(m.index, true)
                              setMonitorMenuOpen(false)
                            }}
                            style={{ ...miniBtnStyle, background: '#2563eb' }}
                          >
                            Full
                          </button>
                        </div>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}

            {(['1x1', '2x2', '3x3', '4x4'] as GridMode[]).map((mode) => (
              <button
                key={mode}
                onClick={() => {
                  setMaximizedSlot(null)
                  setGridMode(mode)
                }}
                style={{
                  display: 'inline-flex',
                  alignItems: 'center',
                  gap: 4,
                  padding: '5px 10px',
                  borderRadius: 6,
                  border:
                    gridMode === mode && maximizedSlot === null
                      ? '1px solid #3b82f6'
                      : '1px solid #1f2937',
                  background:
                    gridMode === mode && maximizedSlot === null
                      ? 'rgba(59, 130, 246, 0.2)'
                      : '#111827',
                  color: '#e5e7eb',
                  fontSize: 12,
                }}
              >
                {mode === '1x1' ? (
                  <Square size={12} />
                ) : mode === '2x2' ? (
                  <Grid2x2 size={12} />
                ) : (
                  <Grid3x3 size={12} />
                )}
                {mode}
              </button>
            ))}
          </div>
        </header>

        <div
          style={{
            flex: 1,
            padding: 10,
            display: 'grid',
            gridTemplateColumns: `repeat(${cols}, minmax(0, 1fr))`,
            gridTemplateRows: `repeat(${cols}, minmax(0, 1fr))`,
            gap: 10,
            minHeight: 0,
          }}
        >
          {visibleSlots.map((slot) => (
            <VideoPlayer
              key={slot.slotIndex}
              device={slot.device}
              channelNumber={slot.channelNumber}
              quality={maximizedSlot !== null || gridMode === '1x1' ? 'main' : 'sub'}
              isMaximized={maximizedSlot === slot.slotIndex}
              onToggleMaximize={() =>
                setMaximizedSlot((cur) => (cur === slot.slotIndex ? null : slot.slotIndex))
              }
              onClearSlot={() => {
                if (maximizedSlot === slot.slotIndex) setMaximizedSlot(null)
                setSlots((prev) =>
                  prev.map((s) =>
                    s.slotIndex === slot.slotIndex ? { ...s, device: null, channelNumber: 1 } : s
                  )
                )
              }}
              onDropChannel={(deviceId, channelNumber) => {
                const dev = devices.find((d) => d.id === deviceId)
                if (dev) assignToSlot(slot.slotIndex, dev, channelNumber)
              }}
            />
          ))}
        </div>
      </main>

      <AddDeviceModal
        open={modalOpen}
        onClose={() => setModalOpen(false)}
        onSubmit={handleAddDevice}
        onSyncedDevices={(synced) => {
          setDevices((prev) => [...prev, ...synced])
          setExpanded((prev) => {
            const next = { ...prev }
            synced.forEach((d) => {
              next[d.id] = true
            })
            return next
          })
        }}
      />
    </div>
  )
}

const miniBtnStyle: React.CSSProperties = {
  padding: '4px 8px',
  borderRadius: 5,
  border: 'none',
  background: '#374151',
  color: '#fff',
  fontSize: 11,
}
