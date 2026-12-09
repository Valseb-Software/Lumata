package main

import (
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"time"
)

type Go2RTCManager struct {
	baseURL string
	binPath string
	cfgPath string
	cmd     *exec.Cmd
	client  *http.Client
}

func NewGo2RTCManager(binPath, cfgPath, baseURL string) *Go2RTCManager {
	return &Go2RTCManager{
		baseURL: baseURL,
		binPath: binPath,
		cfgPath: cfgPath,
		client:  &http.Client{Timeout: 5 * time.Second},
	}
}

func (g *Go2RTCManager) Start() error {
	absBin, err := filepath.Abs(g.binPath)
	if err != nil {
		return err
	}
	absCfg, err := filepath.Abs(g.cfgPath)
	if err != nil {
		return err
	}

	g.cmd = exec.Command(absBin, "-c", absCfg)
	g.cmd.Stdout = os.Stdout
	g.cmd.Stderr = os.Stderr
	if err := g.cmd.Start(); err != nil {
		return fmt.Errorf("failed to start go2rtc: %w", err)
	}

	// Wait until API responds
	for i := 0; i < 30; i++ {
		resp, err := g.client.Get(g.baseURL + "/api")
		if err == nil {
			resp.Body.Close()
			if resp.StatusCode == http.StatusOK {
				return nil
			}
		}
		time.Sleep(200 * time.Millisecond)
	}
	return fmt.Errorf("go2rtc did not become ready on %s", g.baseURL)
}

func (g *Go2RTCManager) Stop() {
	if g.cmd != nil && g.cmd.Process != nil {
		_ = g.cmd.Process.Kill()
		_ = g.cmd.Wait()
	}
}

func (g *Go2RTCManager) RegisterStream(name, src string) error {
	u := fmt.Sprintf("%s/api/streams?name=%s&src=%s",
		g.baseURL,
		url.QueryEscape(name),
		url.QueryEscape(src),
	)
	req, err := http.NewRequest(http.MethodPut, u, nil)
	if err != nil {
		return err
	}
	resp, err := g.client.Do(req)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	if resp.StatusCode >= 300 {
		body, _ := io.ReadAll(resp.Body)
		return fmt.Errorf("go2rtc register stream failed (%d): %s", resp.StatusCode, string(body))
	}
	return nil
}

func (g *Go2RTCManager) DeleteStream(name string) error {
	u := fmt.Sprintf("%s/api/streams?name=%s", g.baseURL, url.QueryEscape(name))
	req, err := http.NewRequest(http.MethodDelete, u, nil)
	if err != nil {
		return err
	}
	resp, err := g.client.Do(req)
	if err != nil {
		return err
	}
	resp.Body.Close()
	return nil
}
