package main

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/netip"
	"net/url"
	"strconv"
	"time"
)

const protocol = "paneflow.network.v1"
const envelopeLimit = 16 * 1024
const companionTimeout = 2 * time.Second

type command struct {
	Type     string   `json:"type"`
	Protocol string   `json:"protocol"`
	Address  string   `json:"address"`
	Token    string   `json:"token"`
	Listen   []string `json:"listen"`
	Options  options  `json:"options"`
	ID       uint64   `json:"id"`
	Hostname string   `json:"hostname"`
	TLS      bool     `json:"tls"`
}

type options struct {
	Hostname           string   `json:"hostname"`
	ControlURL         string   `json:"control_url"`
	AuthKey            string   `json:"auth_key"`
	AdvertiseTags      []string `json:"advertise_tags"`
	AllowTailnetMember bool     `json:"allow_tailnet_members"`
	Outbound           bool     `json:"outbound"`
}

type tailnetStatus struct {
	State              string      `json:"state"`
	DNSName            string      `json:"dns_name,omitempty"`
	AuthURL            string      `json:"auth_url,omitempty"`
	Account            *account    `json:"account,omitempty"`
	TailnetName        string      `json:"tailnet_name,omitempty"`
	AllowTailnetMember bool        `json:"allow_tailnet_members"`
	Outbound           bool        `json:"outbound,omitempty"`
	Tags               []string    `json:"tags,omitempty"`
	HTTPS              httpsStatus `json:"https"`
	ControlURL         string      `json:"control_url,omitempty"`
	Error              string      `json:"error,omitempty"`
}

type account struct {
	LoginName string `json:"login_name"`
}

type httpsStatus struct {
	State string `json:"state"`
	URL   string `json:"url,omitempty"`
}

type tailnetCaller struct {
	Address   string   `json:"address"`
	UserID    string   `json:"user_id,omitempty"`
	LoginName string   `json:"login_name,omitempty"`
	Node      string   `json:"node,omitempty"`
	Tags      []string `json:"tags,omitempty"`
}

type envelope struct {
	Type      string         `json:"type"`
	Token     string         `json:"token"`
	ID        *uint64        `json:"id,omitempty"`
	State     string         `json:"state,omitempty"`
	Address   string         `json:"address,omitempty"`
	AuthURL   string         `json:"auth_url,omitempty"`
	Error     string         `json:"error,omitempty"`
	Caller    string         `json:"caller,omitempty"`
	Listener  string         `json:"listener,omitempty"`
	Tailscale *tailnetStatus `json:"tailscale,omitempty"`
	Device    *tailnetCaller `json:"device,omitempty"`
}

type companion struct {
	address netip.AddrPort
	token   string
}

func companionOf(start command) (companion, error) {
	if start.Type != "start" || start.Protocol != protocol || start.Token == "" {
		return companion{}, errors.New("expected a Paneflow network start command")
	}
	address, err := netip.ParseAddrPort(start.Address)
	if err != nil || address.Port() == 0 || !address.Addr().IsLoopback() {
		return companion{}, errors.New("expected a local companion address")
	}
	return companion{address, start.Token}, nil
}

func (c companion) send(ctx context.Context, message envelope) (net.Conn, error) {
	message.Token = c.token
	text, err := json.Marshal(message)
	if err != nil {
		return nil, err
	}
	if len(text) >= envelopeLimit {
		return nil, errors.New("the network message is too large")
	}
	dialer := net.Dialer{Timeout: companionTimeout}
	conn, err := dialer.DialContext(ctx, "tcp", c.address.String())
	if err != nil {
		return nil, err
	}
	if err = conn.SetWriteDeadline(time.Now().Add(companionTimeout)); err == nil {
		_, err = conn.Write(append(text, '\n'))
	}
	if err == nil {
		err = conn.SetWriteDeadline(time.Time{})
	}
	if err != nil {
		conn.Close()
		return nil, err
	}
	return conn, nil
}

func (c companion) report(ctx context.Context, message envelope) error {
	conn, err := c.send(ctx, message)
	if err != nil {
		return err
	}
	return conn.Close()
}

func readCommand(in *bufio.Scanner) (command, error) {
	if !in.Scan() {
		if err := in.Err(); err != nil {
			return command{}, err
		}
		return command{}, io.EOF
	}
	var next command
	err := json.Unmarshal(in.Bytes(), &next)
	return next, err
}

func target(address string, listener bool) (string, uint16, bool, error) {
	u, err := url.Parse(address)
	if err != nil || u.Host == "" || u.User != nil || u.RawQuery != "" ||
		u.Fragment != "" || (u.Path != "" && u.Path != "/") {
		return "", 0, false, errors.New("expected a Tailscale host and optional port")
	}
	var fallback uint16
	var tls bool
	switch u.Scheme {
	case "tailscale":
		fallback = 80
	case "https":
		fallback, tls = 443, true
	default:
		return "", 0, false, errors.New("expected a tailscale or HTTPS address")
	}
	if port := u.Port(); port != "" {
		n, err := strconv.ParseUint(port, 10, 16)
		if err != nil || n == 0 {
			return "", 0, false, fmt.Errorf("invalid Tailscale port %q", port)
		}
		fallback = uint16(n)
	}
	if !listener && u.Hostname() == "*" {
		return "", 0, false, errors.New("a Tailscale destination needs a host")
	}
	return u.Hostname(), fallback, tls, nil
}

func relay(a, b net.Conn) {
	defer a.Close()
	defer b.Close()
	done := make(chan struct{})
	go func() {
		defer close(done)
		_, err := io.Copy(a, b)
		finishDirection(a, err)
	}()
	_, err := io.Copy(b, a)
	finishDirection(b, err)
	<-done
}

func finishDirection(to net.Conn, err error) {
	if half, ok := to.(interface{ CloseWrite() error }); ok && err == nil && half.CloseWrite() == nil {
		return
	}
	to.Close()
}
