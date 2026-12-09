package main

type Vendor string

const (
	VendorHikvision Vendor = "hikvision"
	VendorDahua     Vendor = "dahua"
)

type Device struct {
	ID               string `json:"id"`
	Name             string `json:"name"`
	Vendor           Vendor `json:"vendor"`
	SerialNumber     string `json:"serialNumber"`
	Username         string `json:"username"`
	Password         string `json:"password,omitempty"`
	VerificationCode string `json:"verificationCode,omitempty"`
	TotalChannels    int    `json:"totalChannels"`
	IsDemo           bool   `json:"isDemo,omitempty"`
}

type ActivateStreamRequest struct {
	DeviceID      string `json:"deviceId"`
	ChannelNumber int    `json:"channelNumber"`
	Quality       string `json:"quality"` // "sub" | "main"
}

type ActivateStreamResponse struct {
	StreamName string `json:"streamName"`
	Go2RTCBase string `json:"go2rtcBase"`
	SourceType string `json:"sourceType"`
}
