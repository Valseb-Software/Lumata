package main

import (
	"bytes"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"log"
	"net/http"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"strings"
	"syscall"
)

func randomID() string {
	b := make([]byte, 8)
	_, _ = rand.Read(b)
	return hex.EncodeToString(b)
}

func withCORS(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Access-Control-Allow-Origin", "*")
		w.Header().Set("Access-Control-Allow-Methods", "GET, POST, DELETE, OPTIONS")
		w.Header().Set("Access-Control-Allow-Headers", "Content-Type")
		if r.Method == http.MethodOptions {
			w.WriteHeader(http.StatusNoContent)
			return
		}
		next.ServeHTTP(w, r)
	})
}

func writeJSON(w http.ResponseWriter, code int, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(code)
	_ = json.NewEncoder(w).Encode(v)
}

func main() {
	go2rtcBase := "http://127.0.0.1:1984"
	go2rtcMgr := NewGo2RTCManager("../bin/go2rtc", "../bin/go2rtc.yaml", go2rtcBase)
	if err := go2rtcMgr.Start(); err != nil {
		log.Fatalf("error starting go2rtc: %v", err)
	}
	log.Println("go2rtc ready on", go2rtcBase)

	store, err := NewDeviceStore("data/devices.json")
	if err != nil {
		go2rtcMgr.Stop()
		log.Fatalf("error loading device store: %v", err)
	}

	tunnels := NewTunnelRegistry()
	adapter := NewUnifiedAdapter(tunnels)

	mux := http.NewServeMux()

	mux.HandleFunc("GET /api/health", func(w http.ResponseWriter, r *http.Request) {
		writeJSON(w, http.StatusOK, map[string]string{
			"status":     "ok",
			"go2rtcBase": go2rtcBase,
		})
	})

	mux.HandleFunc("GET /api/devices", func(w http.ResponseWriter, r *http.Request) {
		writeJSON(w, http.StatusOK, store.List())
	})

	mux.HandleFunc("POST /api/devices", func(w http.ResponseWriter, r *http.Request) {
		var req Device
		if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
			writeJSON(w, http.StatusBadRequest, map[string]string{"error": "invalid JSON"})
			return
		}
		if req.Name == "" || req.SerialNumber == "" || (req.Vendor != VendorHikvision && req.Vendor != VendorDahua) {
			writeJSON(w, http.StatusBadRequest, map[string]string{"error": "name, vendor (hikvision|dahua), and serialNumber are required"})
			return
		}
		req.ID = randomID()
		if err := store.Add(req); err != nil {
			writeJSON(w, http.StatusInternalServerError, map[string]string{"error": err.Error()})
			return
		}
		req.Password = ""
		req.VerificationCode = ""
		writeJSON(w, http.StatusCreated, req)
	})

	mux.HandleFunc("POST /api/hikconnect/sync", func(w http.ResponseWriter, r *http.Request) {
		var req struct {
			Username         string `json:"username"`
			Password         string `json:"password"`
			VerificationCode string `json:"verificationCode"`
		}
		if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
			writeJSON(w, http.StatusBadRequest, map[string]string{"error": "invalid JSON"})
			return
		}
		if req.Username == "" || req.Password == "" {
			writeJSON(w, http.StatusBadRequest, map[string]string{"error": "username and password are required"})
			return
		}

		pyBin := filepath.Join("..", "connectors", "hik-connect", "venv", "bin", "python")
		pyScript := filepath.Join("..", "connectors", "hik-connect", "hik_sync.py")
		cmd := exec.Command(pyBin, pyScript, "--username", req.Username, "--password", req.Password)
		var stdout, stderr bytes.Buffer
		cmd.Stdout = &stdout
		cmd.Stderr = &stderr
		if err := cmd.Run(); err != nil {
			msg := strings.TrimSpace(stderr.String())
			if msg == "" {
				msg = err.Error()
			}
			writeJSON(w, http.StatusBadGateway, map[string]string{"error": "Hik-Connect login failed: " + msg})
			return
		}

		var discovered []struct {
			Name          string `json:"name"`
			SerialNumber  string `json:"serialNumber"`
			TotalChannels int    `json:"totalChannels"`
		}
		if err := json.Unmarshal(stdout.Bytes(), &discovered); err != nil {
			writeJSON(w, http.StatusInternalServerError, map[string]string{"error": "failed to parse Hik-Connect devices"})
			return
		}

		added := make([]Device, 0, len(discovered))
		for _, item := range discovered {
			dev := Device{
				ID:               randomID(),
				Name:             item.Name,
				Vendor:           VendorHikvision,
				SerialNumber:     item.SerialNumber,
				Username:         req.Username,
				Password:         req.Password,
				VerificationCode: req.VerificationCode,
				TotalChannels:    item.TotalChannels,
			}
			if err := store.Add(dev); err != nil {
				writeJSON(w, http.StatusInternalServerError, map[string]string{"error": err.Error()})
				return
			}
			dev.Password = ""
			dev.VerificationCode = ""
			added = append(added, dev)
		}

		writeJSON(w, http.StatusOK, added)
	})

	mux.HandleFunc("DELETE /api/devices/{id}", func(w http.ResponseWriter, r *http.Request) {
		id := r.PathValue("id")
		if !store.Delete(id) {
			writeJSON(w, http.StatusNotFound, map[string]string{"error": "device not found"})
			return
		}
		writeJSON(w, http.StatusOK, map[string]string{"deleted": id})
	})

	mux.HandleFunc("POST /api/streams/activate", func(w http.ResponseWriter, r *http.Request) {
		var req ActivateStreamRequest
		if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
			writeJSON(w, http.StatusBadRequest, map[string]string{"error": "invalid JSON"})
			return
		}
		if req.ChannelNumber <= 0 {
			req.ChannelNumber = 1
		}
		if req.Quality != "main" {
			req.Quality = "sub"
		}
		dev, ok := store.Get(req.DeviceID)
		if !ok {
			writeJSON(w, http.StatusNotFound, map[string]string{"error": "device not found"})
			return
		}

		streamName := fmt.Sprintf("%s_%s_ch%d_%s", dev.Vendor, strings.ReplaceAll(dev.ID, "-", "_"), req.ChannelNumber, req.Quality)
		src, srcType, err := adapter.ResolveStreamSource(dev, req.ChannelNumber, req.Quality, streamName)
		if err != nil {
			writeJSON(w, http.StatusUnprocessableEntity, map[string]string{"error": err.Error()})
			return
		}

		if src != "" {
			if err := go2rtcMgr.RegisterStream(streamName, src); err != nil {
				writeJSON(w, http.StatusBadGateway, map[string]string{"error": err.Error()})
				return
			}
		}

		writeJSON(w, http.StatusOK, ActivateStreamResponse{
			StreamName: streamName,
			Go2RTCBase: go2rtcBase,
			SourceType: srcType,
		})
	})

	mux.HandleFunc("POST /api/streams/deactivate", func(w http.ResponseWriter, r *http.Request) {
		var body struct {
			StreamName string `json:"streamName"`
		}
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil || body.StreamName == "" {
			writeJSON(w, http.StatusBadRequest, map[string]string{"error": "streamName required"})
			return
		}
		_ = go2rtcMgr.DeleteStream(body.StreamName)
		tunnels.Stop(body.StreamName)
		writeJSON(w, http.StatusOK, map[string]string{"deactivated": body.StreamName})
	})

	srv := &http.Server{
		Addr:    "127.0.0.1:8080",
		Handler: withCORS(mux),
	}

	stopCh := make(chan os.Signal, 1)
	signal.Notify(stopCh, syscall.SIGINT, syscall.SIGTERM)
	go func() {
		<-stopCh
		log.Println("shutting down...")
		tunnels.StopAll()
		go2rtcMgr.Stop()
		_ = srv.Close()
	}()

	log.Println("P2P Viewer backend listening on http://127.0.0.1:8080")
	if err := srv.ListenAndServe(); err != nil && err != http.ErrServerClosed {
		tunnels.StopAll()
		go2rtcMgr.Stop()
		log.Fatal(err)
	}
}
