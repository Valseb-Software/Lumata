import { useState } from 'react'
import { X } from 'lucide-react'
import type { CreateDevicePayload, Device, Vendor } from '../types'
import { syncHikConnect } from '../api'

interface AddDeviceModalProps {
  open: boolean
  onClose: () => void
  onSubmit: (payload: CreateDevicePayload) => Promise<void>
  onSyncedDevices: (devices: Device[]) => void
}

export function AddDeviceModal({ open, onClose, onSubmit, onSyncedDevices }: AddDeviceModalProps) {
  const [vendor, setVendor] = useState<Vendor>('hikvision')
  const [name, setName] = useState('')
  const [serialNumber, setSerialNumber] = useState('')
  const [username, setUsername] = useState('')
  const [password, setPassword] = useState('')
  const [verificationCode, setVerificationCode] = useState('')
  const [totalChannels, setTotalChannels] = useState(4)
  const [isDemo, setIsDemo] = useState(false)
  const [submitting, setSubmitting] = useState(false)
  const [error, setError] = useState('')

  if (!open) return null

  const isHikAccountFlow = vendor === 'hikvision' && !isDemo

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault()
    setError('')
    setSubmitting(true)
    try {
      if (isHikAccountFlow) {
        const synced = await syncHikConnect({
          username: username.trim(),
          password,
          verificationCode: verificationCode.trim() || undefined,
        })
        onSyncedDevices(synced)
      } else {
        await onSubmit({
          name: name.trim(),
          vendor,
          serialNumber: serialNumber.trim(),
          username: username.trim() || 'admin',
          password,
          verificationCode: vendor === 'hikvision' ? verificationCode.trim() : undefined,
          totalChannels: Math.max(1, Number(totalChannels) || 1),
          isDemo,
        })
      }
      setName('')
      setSerialNumber('')
      setUsername('')
      setPassword('')
      setVerificationCode('')
      onClose()
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Error guardando equipo')
    } finally {
      setSubmitting(false)
    }
  }

  return (
    <div
      style={{
        position: 'fixed',
        inset: 0,
        background: 'rgba(0,0,0,0.65)',
        display: 'flex',
        alignItems: 'center',
        justifyContent: 'center',
        zIndex: 50,
      }}
    >
      <form
        onSubmit={handleSubmit}
        style={{
          width: 430,
          background: '#111827',
          border: '1px solid #1f2937',
          borderRadius: 12,
          padding: 20,
          display: 'flex',
          flexDirection: 'column',
          gap: 12,
        }}
      >
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
          <h3 style={{ margin: 0, fontSize: 16 }}>
            {isHikAccountFlow ? 'Conectar cuenta Hik-Connect' : 'Agregar equipo Dahua P2P'}
          </h3>
          <button
            type="button"
            onClick={onClose}
            style={{ background: 'transparent', border: 'none', color: '#9ca3af' }}
          >
            <X size={18} />
          </button>
        </div>

        <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 8 }}>
          {(['hikvision', 'dahua'] as Vendor[]).map((v) => (
            <button
              key={v}
              type="button"
              onClick={() => {
                setVendor(v)
                setError('')
                if (v === 'dahua' && !username) setUsername('admin')
                if (v === 'hikvision' && username === 'admin') setUsername('')
              }}
              style={{
                padding: '8px 12px',
                borderRadius: 8,
                border: vendor === v ? '1px solid #3b82f6' : '1px solid #374151',
                background: vendor === v ? 'rgba(59, 130, 246, 0.15)' : '#1f2937',
                color: '#f3f4f6',
                fontWeight: 600,
              }}
            >
              {v === 'hikvision' ? 'Hikvision (Hik-Connect)' : 'Dahua (SN / DMSS)'}
            </button>
          ))}
        </div>

        {!isHikAccountFlow && (
          <>
            <label style={labelStyle}>
              Nombre del sitio / equipo
              <input
                required
                placeholder="Ej. Sucursal Norte"
                value={name}
                onChange={(e) => setName(e.target.value)}
                style={inputStyle}
              />
            </label>

            <label style={labelStyle}>
              Número de serie (P2P SN)
              <input
                required
                placeholder="Ej. 9806A00PAZB16CE"
                value={serialNumber}
                onChange={(e) => setSerialNumber(e.target.value)}
                style={inputStyle}
              />
            </label>
          </>
        )}

        <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 10 }}>
          <label style={labelStyle}>
            {isHikAccountFlow ? 'Usuario / Correo Hik-Connect' : 'Usuario del equipo'}
            <input
              required={isHikAccountFlow}
              placeholder={isHikAccountFlow ? 'correo@ejemplo.com' : 'admin'}
              value={username}
              onChange={(e) => setUsername(e.target.value)}
              style={inputStyle}
            />
          </label>
          <label style={labelStyle}>
            {isHikAccountFlow ? 'Contraseña Hik-Connect' : 'Contraseña del equipo'}
            <input
              required={isHikAccountFlow}
              type="password"
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              style={inputStyle}
            />
          </label>
        </div>

        {vendor === 'hikvision' && (
          <label style={labelStyle}>
            Código de verificación (opcional, si el stream está cifrado)
            <input
              placeholder="Ej. ABCDEF"
              value={verificationCode}
              onChange={(e) => setVerificationCode(e.target.value)}
              style={inputStyle}
            />
          </label>
        )}

        <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 10, alignItems: 'end' }}>
          {!isHikAccountFlow ? (
            <label style={labelStyle}>
              Cantidad de canales
              <input
                type="number"
                min={1}
                max={64}
                value={totalChannels}
                onChange={(e) => setTotalChannels(Number(e.target.value))}
                style={inputStyle}
              />
            </label>
          ) : (
            <div style={{ fontSize: 11, color: '#9ca3af', paddingBottom: 6 }}>
              Se sincronizarán automáticamente todos los equipos vinculados a tu cuenta.
            </div>
          )}
          <label
            style={{
              display: 'flex',
              alignItems: 'center',
              gap: 8,
              fontSize: 12,
              color: '#d1d5db',
              paddingBottom: 8,
            }}
          >
            <input
              type="checkbox"
              checked={isDemo}
              onChange={(e) => setIsDemo(e.target.checked)}
            />
            Modo Demo (simulado)
          </label>
        </div>

        {error && <div style={{ color: '#f87171', fontSize: 12 }}>{error}</div>}

        <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8, marginTop: 6 }}>
          <button
            type="button"
            onClick={onClose}
            style={{
              padding: '8px 14px',
              borderRadius: 8,
              border: '1px solid #374151',
              background: 'transparent',
              color: '#d1d5db',
            }}
          >
            Cancelar
          </button>
          <button
            type="submit"
            disabled={submitting}
            style={{
              padding: '8px 16px',
              borderRadius: 8,
              border: 'none',
              background: '#2563eb',
              color: '#fff',
              fontWeight: 600,
            }}
          >
            {submitting
              ? isHikAccountFlow
                ? 'Sincronizando...'
                : 'Guardando...'
              : isHikAccountFlow
                ? 'Conectar y Sincronizar'
                : 'Guardar equipo'}
          </button>
        </div>
      </form>
    </div>
  )
}

const labelStyle: React.CSSProperties = {
  display: 'flex',
  flexDirection: 'column',
  gap: 5,
  fontSize: 12,
  color: '#9ca3af',
}

const inputStyle: React.CSSProperties = {
  padding: '8px 10px',
  borderRadius: 6,
  border: '1px solid #374151',
  background: '#0b0f17',
  color: '#f3f4f6',
  fontSize: 13,
}
