export type Vendor = 'hikvision' | 'dahua'

export interface Device {
  id: string
  name: string
  vendor: Vendor
  serialNumber: string
  username: string
  totalChannels: number
  isDemo?: boolean
}

export interface CreateDevicePayload {
  name: string
  vendor: Vendor
  serialNumber: string
  username: string
  password?: string
  verificationCode?: string
  totalChannels: number
  isDemo?: boolean
}

export interface ActivateStreamResponse {
  streamName: string
  go2rtcBase: string
  sourceType: string
}

export type GridMode = '1x1' | '2x2' | '3x3' | '4x4'

export interface GridSlot {
  slotIndex: number
  device: Device | null
  channelNumber: number
}

export interface SavedSlot {
  slotIndex: number
  deviceId: string | null
  channelNumber: number
}

export interface WindowLayout {
  gridMode: GridMode
  slots: SavedSlot[]
}

export interface MonitorInfo {
  index: number
  name: string
  width: number
  height: number
  x: number
  y: number
  isPrimary: boolean
}
