package main

import (
	"encoding/json"
	"os"
	"path/filepath"
	"sync"
)

type DeviceStore struct {
	mu      sync.RWMutex
	path    string
	devices []Device
}

func NewDeviceStore(path string) (*DeviceStore, error) {
	s := &DeviceStore{path: path}
	if err := s.load(); err != nil {
		return nil, err
	}
	return s, nil
}

func (s *DeviceStore) load() error {
	s.mu.Lock()
	defer s.mu.Unlock()

	data, err := os.ReadFile(s.path)
	if os.IsNotExist(err) {
		s.devices = []Device{
			{
				ID: "demo-hikvision",
				Name: "Demo Hikvision camera",
				Vendor:        VendorHikvision,
				SerialNumber: "TEST-HIK-0001",
				Username: "demo",
				TotalChannels: 2,
				IsDemo:        true,
			},
			{
				ID: "demo-dahua",
				Name: "Demo Dahua camera",
				Vendor:        VendorDahua,
				SerialNumber: "TEST-DAH-0001",
				Username: "demo",
				TotalChannels: 2,
				IsDemo:        true,
			},
		}
		return s.saveLocked()
	}
	if err != nil {
		return err
	}
	return json.Unmarshal(data, &s.devices)
}

func (s *DeviceStore) saveLocked() error {
	if err := os.MkdirAll(filepath.Dir(s.path), 0o755); err != nil {
		return err
	}
	data, err := json.MarshalIndent(s.devices, "", "  ")
	if err != nil {
		return err
	}
	return os.WriteFile(s.path, data, 0o600)
}

func (s *DeviceStore) List() []Device {
	s.mu.RLock()
	defer s.mu.RUnlock()
	out := make([]Device, len(s.devices))
	for i, d := range s.devices {
		// Mask secrets in API responses
		d.Password = ""
		d.VerificationCode = ""
		out[i] = d
	}
	return out
}

func (s *DeviceStore) Get(id string) (Device, bool) {
	s.mu.RLock()
	defer s.mu.RUnlock()
	for _, d := range s.devices {
		if d.ID == id {
			return d, true
		}
	}
	return Device{}, false
}

func (s *DeviceStore) Add(d Device) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if d.TotalChannels <= 0 {
		d.TotalChannels = 1
	}
	s.devices = append(s.devices, d)
	return s.saveLocked()
}

func (s *DeviceStore) Delete(id string) bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	for i, d := range s.devices {
		if d.ID == id {
			s.devices = append(s.devices[:i], s.devices[i+1:]...)
			_ = s.saveLocked()
			return true
		}
	}
	return false
}
