package main

import (
	"fmt"
	"net"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"sync"
	"time"
)

type ProviderAdapter interface {
	ResolveStreamSource(dev Device, channel int, quality string, streamName string) (sourceURL string, sourceType string, err error)
}

type TunnelRegistry struct {
	mu      sync.Mutex
	tunnels map[string]*exec.Cmd
}

func NewTunnelRegistry() *TunnelRegistry {
	return &TunnelRegistry{
		tunnels: make(map[string]*exec.Cmd),
	}
}

func (r *TunnelRegistry) Stop(key string) {
	r.mu.Lock()
	defer r.mu.Unlock()
	if cmd, ok := r.tunnels[key]; ok {
		if cmd != nil && cmd.Process != nil {
			_ = cmd.Process.Kill()
			_ = cmd.Wait()
		}
		delete(r.tunnels, key)
	}
}

func (r *TunnelRegistry) StopAll() {
	r.mu.Lock()
	defer r.mu.Unlock()
	for k, cmd := range r.tunnels {
		if cmd != nil && cmd.Process != nil {
			_ = cmd.Process.Kill()
			_ = cmd.Wait()
		}
		delete(r.tunnels, k)
	}
}

func freeLocalPort() (int, error) {
	l, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return 0, err
	}
	defer l.Close()
	return l.Addr().(*net.TCPAddr).Port, nil
}

type UnifiedAdapter struct {
	registry *TunnelRegistry
}

func NewUnifiedAdapter(registry *TunnelRegistry) *UnifiedAdapter {
	return &UnifiedAdapter{registry: registry}
}

func (a *UnifiedAdapter) ResolveStreamSource(dev Device, channel int, quality string, streamName string) (string, string, error) {
	if dev.IsDemo {
		return a.startDemoStream(dev, channel, quality, streamName)
	}

	switch dev.Vendor {
	case VendorDahua:
		return a.resolveDahuaP2P(dev, channel, quality)
	case VendorHikvision:
		return a.resolveHikvisionP2P(dev, channel, quality)
	default:
		return "", "", fmt.Errorf("unsupported vendor: %s", dev.Vendor)
	}
}

func (a *UnifiedAdapter) startDemoStream(dev Device, channel int, quality string, streamName string) (string, string, error) {
	port, err := freeLocalPort()
	if err != nil {
		return "", "", err
	}
	size := "640x360"
	if quality == "main" {
		size = "1280x720"
	}
	src := "testsrc2"
	if dev.Vendor == VendorDahua {
		src = "smptebars"
	}
	httpTarget := fmt.Sprintf("http://127.0.0.1:%d/live.ts", port)

	a.registry.mu.Lock()
	if old, ok := a.registry.tunnels[streamName]; ok && old.Process != nil {
		_ = old.Process.Kill()
		_ = old.Wait()
	}
	cmd := exec.Command("ffmpeg",
		"-re",
		"-f", "lavfi",
		"-i", fmt.Sprintf("%s=size=%s:rate=25", src, size),
		"-c:v", "libx264",
		"-preset", "ultrafast",
		"-tune", "zerolatency",
		"-pix_fmt", "yuv420p",
		"-g", "25",
		"-f", "mpegts",
		"-listen", "1",
		httpTarget,
	)
	if err := cmd.Start(); err != nil {
		a.registry.mu.Unlock()
		return "", "", fmt.Errorf("failed to start demo ffmpeg stream: %w", err)
	}
	a.registry.tunnels[streamName] = cmd
	a.registry.mu.Unlock()

	return httpTarget, "demo-ffmpeg", nil
}

func fileExists(path string) bool {
	_, err := os.Stat(path)
	return err == nil
}

func waitForTCP(addr string, timeout time.Duration) error {
	deadline := time.Now().Add(timeout)
	for time.Now().Before(deadline) {
		conn, err := net.DialTimeout("tcp", addr, 250*time.Millisecond)
		if err == nil {
			conn.Close()
			return nil
		}
		time.Sleep(150 * time.Millisecond)
	}
	return fmt.Errorf("timeout waiting for tunnel on %s", addr)
}

func (a *UnifiedAdapter) resolveDahuaP2P(dev Device, channel int, quality string) (string, string, error) {
	port, err := freeLocalPort()
	if err != nil {
		return "", "", err
	}

	key := fmt.Sprintf("dahua-%s", dev.ID)
	a.registry.mu.Lock()
	if old, ok := a.registry.tunnels[key]; ok && old.Process != nil {
		_ = old.Process.Kill()
		_ = old.Wait()
	}

	var cmd *exec.Cmd
	if bin := os.Getenv("DHP2P_BIN"); bin != "" {
		cmd = exec.Command(bin, "-u", dev.Username, "-p", dev.Password, "-l", fmt.Sprintf("127.0.0.1:%d", port), dev.SerialNumber)
	} else if tsEntry := filepath.Join("..", "connectors", "dahua-p2p-ts", "dist", "cli.js"); fileExists(tsEntry) {
		cmd = exec.Command("node", tsEntry, "tunnel", dev.SerialNumber, "-l", fmt.Sprintf("%d", port))
	} else if rustBin := filepath.Join("..", "bin", "dh-p2p"); fileExists(rustBin) {
		cmd = exec.Command(rustBin, "-r", "-p", fmt.Sprintf("127.0.0.1:%d:554", port), dev.SerialNumber)
	} else {
		pyBin := filepath.Join("..", "connectors", "dh-p2p", "venv", "bin", "python")
		pyScript := filepath.Join("..", "connectors", "dh-p2p", "main.py")
		if _, err := os.Stat(pyBin); err != nil {
			a.registry.mu.Unlock()
			return "", "", fmt.Errorf("Dahua P2P connector not found at %s (and DHP2P_BIN not set)", pyBin)
		}
		args := []string{pyScript, "--listen-port", fmt.Sprintf("%d", port)}
		if dev.Password != "" {
			args = append(args, "-t", "1", "-u", dev.Username, "-p", dev.Password)
		}
		args = append(args, dev.SerialNumber)
		cmd = exec.Command(pyBin, args...)
	}

	cmd.Stdout = os.Stdout
	cmd.Stderr = os.Stderr
	if err := cmd.Start(); err != nil {
		a.registry.mu.Unlock()
		return "", "", fmt.Errorf("failed to start Dahua P2P tunnel: %w", err)
	}
	a.registry.tunnels[key] = cmd
	a.registry.mu.Unlock()

	if err := waitForTCP(fmt.Sprintf("127.0.0.1:%d", port), 10*time.Second); err != nil {
		return "", "", err
	}

	subtype := 1
	if quality == "main" {
		subtype = 0
	}
	rtspURL := fmt.Sprintf("rtsp://%s:%s@127.0.0.1:%d/cam/realmonitor?channel=%d&subtype=%d",
		url.QueryEscape(dev.Username),
		url.QueryEscape(dev.Password),
		port,
		channel,
		subtype,
	)
	return rtspURL, "dahua-p2p", nil
}

func (a *UnifiedAdapter) resolveHikvisionP2P(dev Device, channel int, quality string) (string, string, error) {
	port, err := freeLocalPort()
	if err != nil {
		return "", "", err
	}

	key := fmt.Sprintf("hik-%s-%d", dev.ID, channel)
	a.registry.mu.Lock()
	if old, ok := a.registry.tunnels[key]; ok && old.Process != nil {
		_ = old.Process.Kill()
		_ = old.Wait()
	}

	var cmd *exec.Cmd
	if bin := os.Getenv("HIKP2P_BIN"); bin != "" {
		cmd = exec.Command(bin,
			"--serial", dev.SerialNumber,
			"--code", dev.VerificationCode,
			"--channel", fmt.Sprintf("%d", channel),
			"--quality", quality,
			"--listen", fmt.Sprintf("127.0.0.1:%d", port),
		)
	} else {
		pyBin := filepath.Join("..", "connectors", "hik-connect", "venv", "bin", "python")
		pyScript := filepath.Join("..", "connectors", "hik-connect", "hik_stream.py")
		if _, err := os.Stat(pyBin); err != nil {
			a.registry.mu.Unlock()
			return "", "", fmt.Errorf("Hikvision connector not found at %s (and HIKP2P_BIN not set)", pyBin)
		}
		cmd = exec.Command(pyBin,
			pyScript,
			"--username", dev.Username,
			"--password", dev.Password,
			"--serial", dev.SerialNumber,
			"--channel", fmt.Sprintf("%d", channel),
			"--quality", quality,
			"--code", dev.VerificationCode,
			"--port", fmt.Sprintf("%d", port),
		)
	}

	cmd.Stdout = os.Stdout
	cmd.Stderr = os.Stderr
	if err := cmd.Start(); err != nil {
		a.registry.mu.Unlock()
		return "", "", fmt.Errorf("failed to start Hikvision P2P tunnel: %w", err)
	}
	a.registry.tunnels[key] = cmd
	a.registry.mu.Unlock()

	if err := waitForTCP(fmt.Sprintf("127.0.0.1:%d", port), 15*time.Second); err != nil {
		return "", "", err
	}

	return fmt.Sprintf("http://127.0.0.1:%d/live.ts", port), "hikvision-p2p", nil
}
