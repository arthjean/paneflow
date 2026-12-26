package main

import (
	"context"
	"crypto/sha256"
	"crypto/tls"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/netip"
	"net/url"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/tailcfg"
	"tailscale.com/tsnet"
	"tailscale.com/util/dnsname"
)

const opTimeout = 8 * time.Second

type admission struct {
	members  bool
	outbound bool
}

type provider struct {
	server     *tsnet.Server
	client     *local.Client
	companion  companion
	controlURL string
	authKey    string
	policy     atomic.Pointer[admission]
	state      sync.Mutex
	listeners  map[string]net.Listener
	tlsName    string
	tlsPort    uint16
	certifying string
	certRetry  time.Time
	last       string
	problem    string
}

func controlURL(given string) (string, error) {
	if given == "" {
		return "", nil
	}
	u, err := url.Parse(given)
	if err != nil || (u.Scheme != "http" && u.Scheme != "https") || u.Hostname() == "" ||
		u.User != nil || u.RawQuery != "" || u.Fragment != "" {
		return "", errors.New("expected an HTTP or HTTPS Tailscale control URL without credentials")
	}
	control := strings.TrimSuffix(u.String(), "/")
	if control == ipn.DefaultControlURL || ipn.IsLoginServerSynonym(control) {
		return "", nil
	}
	return control, nil
}

func stateDirectory(home, control string) (string, error) {
	home, err := filepath.EvalSymlinks(home)
	if err != nil {
		return "", err
	}
	sum := sha256.Sum256([]byte(control))
	state := filepath.Join(home, "tailscale", hex.EncodeToString(sum[:]))
	if err := os.MkdirAll(state, 0o700); err != nil {
		return "", err
	}
	resolved, err := filepath.EvalSymlinks(state)
	if err != nil {
		return "", err
	}
	if resolved != state {
		return "", errors.New("the Tailscale state directory must be inside the Paneflow home")
	}
	return state, nil
}

func startProvider(home string, cfg options, parent companion) (*provider, error) {
	name := cfg.Hostname
	if name == "" {
		name = "paneflow"
	}
	if err := dnsname.ValidLabel(name); err != nil {
		return nil, errors.New("expected a Tailscale name of up to 63 ASCII letters, digits and hyphens")
	}
	if len(cfg.AdvertiseTags) != 0 && !cfg.AllowTailnetMember {
		return nil, errors.New("a tagged device has no individual owner; allow tailnet members first")
	}
	for _, tag := range cfg.AdvertiseTags {
		if err := tailcfg.CheckTag(tag); err != nil {
			return nil, err
		}
	}
	control, err := controlURL(cfg.ControlURL)
	if err != nil {
		return nil, err
	}
	dir, err := stateDirectory(home, control)
	if err != nil {
		return nil, err
	}
	quiet := func(string, ...any) {}
	server := &tsnet.Server{
		Dir:           dir,
		Hostname:      name,
		ControlURL:    control,
		AuthKey:       cfg.AuthKey,
		AdvertiseTags: cfg.AdvertiseTags,
		UserLogf:      quiet,
		Logf:          quiet,
	}
	if err := server.Start(); err != nil {
		return nil, err
	}
	client, err := server.LocalClient()
	if err != nil {
		server.Close()
		return nil, err
	}
	p := &provider{
		server: server, client: client, companion: parent, controlURL: control,
		authKey: cfg.AuthKey, listeners: make(map[string]net.Listener),
	}
	p.policy.Store(&admission{members: cfg.AllowTailnetMember, outbound: cfg.Outbound})
	return p, nil
}

func (p *provider) report(ctx context.Context) error {
	current, err := p.client.StatusWithoutPeers(ctx)
	if err != nil {
		return err
	}
	p.state.Lock()
	defer p.state.Unlock()
	allowed := p.policy.Load()
	status := tailnetStatus{
		State: "starting", HTTPS: httpsStatus{State: "pending"}, ControlURL: p.controlURL,
		AllowTailnetMember: allowed.members, Outbound: allowed.outbound, Error: p.problem,
	}
	switch current.BackendState {
	case "NeedsLogin":
		status.State, status.AuthURL = "needs_login", current.AuthURL
	case "NeedsMachineAuth":
		status.State = "needs_machine_approval"
	case "Running":
		status.State = "running"
	}
	if self := current.Self; self != nil {
		status.DNSName = strings.TrimSuffix(self.DNSName, ".")
		if self.Tags != nil {
			status.Tags = self.Tags.AsSlice()
		}
		if profile, exists := current.User[self.UserID]; exists && len(status.Tags) == 0 && profile.LoginName != "" {
			status.Account = &account{LoginName: profile.LoginName}
		}
	}
	if current.CurrentTailnet != nil {
		status.TailnetName = current.CurrentTailnet.Name
		if status.TailnetName == "" {
			status.TailnetName = current.CurrentTailnet.MagicDNSSuffix
		}
	}
	if status.State == "running" && p.tlsPort != 0 && p.tlsName != status.DNSName &&
		p.certifying == "" && !time.Now().Before(p.certRetry) &&
		slices.Contains(current.CertDomains, status.DNSName) {
		p.certifying = status.DNSName
		go p.prepareHTTPS(ctx, status.DNSName)
	}
	if status.State == "running" && p.tlsName != "" && p.tlsName == status.DNSName {
		port := ""
		if p.tlsPort != 443 {
			port = ":" + strconv.Itoa(int(p.tlsPort))
		}
		status.HTTPS = httpsStatus{State: "available", URL: "https://" + p.tlsName + port}
	}
	generic := status.State
	if generic == "needs_machine_approval" {
		generic = "needs_approval"
	}
	message := envelope{
		Type: "status", State: generic, AuthURL: status.AuthURL, Error: status.Error, Tailscale: &status,
	}
	if status.State == "running" {
		message.Address = status.DNSName
	}
	line, err := json.Marshal(message)
	if err != nil || p.last == string(line) {
		return err
	}
	if err := p.companion.report(ctx, message); err != nil {
		return err
	}
	p.last = string(line)
	return nil
}

func (p *provider) prepareHTTPS(ctx context.Context, name string) {
	limited, done := context.WithTimeout(ctx, time.Minute)
	defer done()
	_, _, err := p.client.CertPair(limited, name)
	p.state.Lock()
	if err == nil {
		p.tlsName = name
	} else {
		p.certRetry = time.Now().Add(time.Minute)
	}
	p.certifying = ""
	p.state.Unlock()
	_ = p.report(ctx)
}

func (p *provider) watch(ctx context.Context) error {
	watcher, err := p.client.WatchIPNBus(ctx, ipn.NotifyInitialState|ipn.NotifyNoPrivateKeys)
	if err != nil {
		return err
	}
	defer watcher.Close()
	for {
		if _, err := watcher.Next(); err != nil {
			return err
		}
		if err := p.report(ctx); err != nil {
			return err
		}
	}
}

func (p *provider) admit(ctx context.Context, address string) (string, *tailnetCaller, error) {
	identity, err := p.client.WhoIs(ctx, address)
	if err != nil || identity == nil || identity.Node == nil || identity.Node.StableID == "" {
		return "", nil, errors.New("Tailscale could not identify the caller")
	}
	device := &tailnetCaller{Address: address, Node: strings.TrimSuffix(identity.Node.Name, "."), Tags: identity.Node.Tags}
	if len(device.Tags) == 0 && identity.UserProfile != nil {
		device.UserID = strconv.FormatInt(int64(identity.UserProfile.ID), 10)
		device.LoginName = identity.UserProfile.LoginName
	}
	if p.policy.Load().members {
		return string(identity.Node.StableID), device, nil
	}
	status, err := p.client.StatusWithoutPeers(ctx)
	if err != nil || status.Self == nil || status.Self.UserID == 0 ||
		(status.Self.Tags != nil && len(status.Self.Tags.AsSlice()) != 0) {
		return "", nil, errors.New("the local Tailscale node has no individual owner")
	}
	if identity.Node.IsTagged() || identity.UserProfile == nil ||
		identity.UserProfile.ID != status.Self.UserID {
		return "", nil, errors.New("the caller is not the Tailscale account that owns this node")
	}
	return string(identity.Node.StableID), device, nil
}

func (p *provider) listen(ctx context.Context, address string) error {
	_, port, secure, err := target(address, true)
	if err != nil {
		return err
	}
	p.state.Lock()
	defer p.state.Unlock()
	if _, exists := p.listeners[address]; exists {
		return nil
	}
	raw, err := p.server.Listen("tcp", ":"+strconv.Itoa(int(port)))
	if err != nil {
		return err
	}
	listener := raw
	if secure {
		p.tlsPort = port
		listener = tls.NewListener(raw, &tls.Config{MinVersion: tls.VersionTLS12, GetCertificate: p.client.GetCertificate})
	}
	p.listeners[address] = listener
	go p.accept(ctx, listener, address, secure, port)
	return nil
}

func (p *provider) accept(ctx context.Context, listener net.Listener, address string, secure bool, port uint16) {
	for {
		conn, err := listener.Accept()
		if err != nil {
			return
		}
		go p.acceptCaller(ctx, conn, address, secure, port)
	}
}

func (p *provider) acceptCaller(ctx context.Context, conn net.Conn, address string, secure bool, port uint16) {
	defer conn.Close()
	check, done := context.WithTimeout(ctx, opTimeout)
	defer done()
	caller, device, err := p.admit(check, conn.RemoteAddr().String())
	if err != nil {
		return
	}
	if secure {
		tlsConn, ok := conn.(*tls.Conn)
		if !ok || tlsConn.HandshakeContext(check) != nil {
			return
		}
		p.state.Lock()
		p.tlsName, p.tlsPort = tlsConn.ConnectionState().ServerName, port
		p.state.Unlock()
		_ = p.report(check)
	}
	localConn, err := p.companion.send(check, envelope{Type: "incoming", Caller: caller, Listener: address, Device: device})
	if err != nil {
		return
	}
	relay(localConn, conn)
}

func peerAddress(status *ipnstate.Status, name string) (netip.Addr, error) {
	if status.BackendState != "Running" || status.Self == nil {
		return netip.Addr{}, errors.New("the Tailscale node is not running")
	}
	requested, _ := netip.ParseAddr(name)
	var matched netip.Addr
	for _, peer := range status.Peer {
		if peer.Expired || peer.ID == "" || len(peer.TailscaleIPs) == 0 {
			continue
		}
		peerName := strings.TrimSuffix(peer.DNSName, ".")
		short, _, _ := strings.Cut(peerName, ".")
		if !requested.IsValid() && !strings.EqualFold(name, peerName) && !strings.EqualFold(name, short) {
			continue
		}
		var address netip.Addr
		if !requested.IsValid() {
			address = peer.TailscaleIPs[0]
		} else {
			for _, ip := range peer.TailscaleIPs {
				if ip == requested.Unmap() {
					address = ip
					break
				}
			}
		}
		if !address.IsValid() {
			continue
		}
		if matched.IsValid() {
			return netip.Addr{}, errors.New("several Tailscale devices have that name")
		}
		matched = address
	}
	if !matched.IsValid() {
		return netip.Addr{}, errors.New("no Tailscale peer has that name or address")
	}
	return matched, nil
}

func (p *provider) open(ctx context.Context, c command) (net.Conn, error) {
	if !p.policy.Load().outbound {
		return nil, errors.New("outbound Tailscale connections are disabled")
	}
	name, port, secure, err := target(c.Address, false)
	if err != nil {
		return nil, err
	}
	status, err := p.client.Status(ctx)
	if err != nil {
		return nil, err
	}
	address, err := peerAddress(status, name)
	if err != nil {
		return nil, err
	}
	raw, err := p.server.Dial(ctx, "tcp", netip.AddrPortFrom(address, port).String())
	if err != nil || (!secure && !c.TLS) {
		return raw, err
	}
	stream := tls.Client(raw, &tls.Config{ServerName: name, MinVersion: tls.VersionTLS12})
	if err := stream.HandshakeContext(ctx); err != nil {
		raw.Close()
		return nil, fmt.Errorf("Tailscale HTTPS connection: %w", err)
	}
	return stream, nil
}

func (p *provider) dial(parent context.Context, c command) {
	ctx, done := context.WithTimeout(parent, opTimeout)
	defer done()
	stream, err := p.open(ctx, c)
	answer := envelope{Type: "connected", ID: &c.ID}
	if err != nil {
		answer.Error = p.reason(err)
		_ = p.companion.report(parent, answer)
		return
	}
	defer stream.Close()
	pipe, err := p.companion.send(ctx, answer)
	if err == nil {
		relay(pipe, stream)
	}
}

func (p *provider) change(ctx context.Context, c command) error {
	switch c.Type {
	case "login":
		return p.client.StartLoginInteractive(ctx)
	case "logout":
		return p.client.Logout(ctx)
	case "rename":
		if err := dnsname.ValidLabel(c.Hostname); err != nil {
			return err
		}
		_, err := p.client.EditPrefs(ctx, &ipn.MaskedPrefs{
			Prefs: ipn.Prefs{Hostname: c.Hostname}, HostnameSet: true,
		})
		return err
	case "policy":
		p.policy.Store(&admission{members: c.Options.AllowTailnetMember, outbound: c.Options.Outbound})
		return nil
	default:
		return errors.New("the Tailscale provider does not know this command")
	}
}

func (p *provider) reason(err error) string {
	message := err.Error()
	if p.authKey != "" {
		message = strings.ReplaceAll(message, p.authKey, "[redacted]")
	}
	return message
}
