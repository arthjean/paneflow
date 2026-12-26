package main

import (
	"bufio"
	"context"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"net/netip"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"

	"tailscale.com/derp/derpserver"
	"tailscale.com/envknob"
	"tailscale.com/ipn/ipnlocal"
	"tailscale.com/net/stun"
	"tailscale.com/tailcfg"
	"tailscale.com/tstest/integration/testcontrol"
	"tailscale.com/tstest/tlstest"
	"tailscale.com/types/key"
)

func localControl(t *testing.T, sameUser, interactive bool, setup ...func(*testcontrol.Server)) (*testcontrol.Server, string) {
	t.Helper()
	logf := func(string, ...any) {}
	envknob.SetNoLogsNoSupport()
	relayServer := derpserver.New(key.NewNode(), logf)
	t.Cleanup(func() { _ = relayServer.Close() })
	relay := httptest.NewUnstartedServer(derpserver.Handler(relayServer))
	relay.Config.TLSNextProto = map[string]func(*http.Server, *tls.Conn, http.Handler){}
	relay.StartTLS()
	t.Cleanup(relay.Close)
	udp, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = udp.Close() })
	go func() {
		data := make([]byte, 1500)
		for {
			n, from, err := udp.ReadFromUDPAddrPort(data)
			if err != nil {
				return
			}
			if id, err := stun.ParseBindingRequest(data[:n]); err == nil {
				_, _ = udp.WriteToUDPAddrPort(stun.Response(id, from), from)
			}
		}
	}()
	control := &testcontrol.Server{
		Logf: logf, MagicDNSDomain: "trial.test", AllNodesSameUser: sameUser, RequireAuth: interactive,
		DERPMap: &tailcfg.DERPMap{
			OmitDefaultRegions: true,
			Regions: map[tailcfg.DERPRegionID]*tailcfg.DERPRegion{
				1: {RegionID: 1, RegionCode: "local", Nodes: []*tailcfg.DERPNode{{
					Name: "1a", RegionID: 1, HostName: "127.0.0.1", IPv4: "127.0.0.1", IPv6: "none",
					DERPPort: relay.Listener.Addr().(*net.TCPAddr).Port,
					STUNPort: udp.LocalAddr().(*net.UDPAddr).Port, InsecureForTests: true,
					STUNTestIP: "127.0.0.1",
				}}},
			},
		},
	}
	for _, configure := range setup {
		configure(control)
	}
	web := httptest.NewUnstartedServer(control)
	control.ExplicitBaseURL = "http://" + web.Listener.Addr().String()
	web.Start()
	t.Cleanup(web.Close)
	return control, web.URL
}

func companionListener(t *testing.T) (*net.TCPListener, companion) {
	t.Helper()
	listener, err := net.ListenTCP("tcp4", &net.TCPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = listener.Close() })
	return listener, companion{listener.Addr().(*net.TCPAddr).AddrPort(), "local-test-token"}
}

func readEnvelope(t *testing.T, listener *net.TCPListener) (net.Conn, *bufio.Reader, envelope) {
	t.Helper()
	_ = listener.SetDeadline(time.Now().Add(20 * time.Second))
	stream, err := listener.Accept()
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = stream.Close() })
	_ = stream.SetReadDeadline(time.Now().Add(20 * time.Second))
	r := bufio.NewReader(stream)
	line, err := r.ReadBytes('\n')
	if err != nil {
		t.Fatal(err)
	}
	var message envelope
	if err := json.Unmarshal(line, &message); err != nil {
		t.Fatal(err)
	}
	if message.Token != "local-test-token" {
		t.Fatal("the envelope did not present its companion token")
	}
	return stream, r, message
}

func nodeFor(t *testing.T, name, url string, parent companion) *provider {
	t.Helper()
	node, err := startProvider(t.TempDir(), options{Hostname: name, ControlURL: url, Outbound: true}, parent)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = node.server.Close() })
	return node
}

func TestProviderRelaysBytesForTheNodeOwner(t *testing.T) {
	for _, same := range []bool{true, false} {
		t.Run(fmt.Sprint(same), func(t *testing.T) {
			ctx, done := context.WithTimeout(t.Context(), 45*time.Second)
			defer done()
			_, url := localControl(t, same, false)
			nearSocket, nearParent := companionListener(t)
			farSocket, farParent := companionListener(t)
			near := nodeFor(t, "near", url, nearParent)
			far := nodeFor(t, "far", url, farParent)
			const port = 45278
			listening := fmt.Sprintf("tailscale://*:%d", port)
			if err := far.listen(ctx, listening); err != nil {
				t.Fatal(err)
			}
			nearStatus, err := near.server.Up(ctx)
			if err != nil {
				t.Fatal(err)
			}
			farStatus, err := far.server.Up(ctx)
			if err != nil {
				t.Fatal(err)
			}
			if (nearStatus.Self.UserID == farStatus.Self.UserID) != same {
				t.Fatal("the local control fixture did not create the intended owners")
			}
			address := netip.AddrPortFrom(farStatus.TailscaleIPs[0], port)
			target := "tailscale://" + address.String()
			for {
				status, err := near.client.Status(ctx)
				if err != nil {
					t.Fatal(err)
				}
				if _, err := peerAddress(status, address.Addr().String()); err == nil {
					break
				}
				select {
				case <-ctx.Done():
					t.Fatal("the test peer never appeared in the local netmap")
				case <-time.After(20 * time.Millisecond):
				}
			}
			go near.dial(ctx, command{Type: "dial", Address: target, ID: 0})
			client, clientReader, reply := readEnvelope(t, nearSocket)
			if reply.Type != "connected" || reply.ID == nil || *reply.ID != 0 || reply.Error != "" {
				t.Fatalf("the outgoing connection did not reach the test node: %+v", reply)
			}
			if !same {
				if _, err := clientReader.ReadByte(); err != io.EOF {
					t.Fatalf("the other owner was not refused: %v", err)
				}
				_ = farSocket.SetDeadline(time.Now().Add(100 * time.Millisecond))
				if claimed, err := farSocket.Accept(); err == nil {
					claimed.Close()
					t.Fatal("the refused connection reached the local companion")
				}
				if err := far.change(ctx, command{Type: "policy", Options: options{AllowTailnetMember: true}}); err != nil {
					t.Fatal(err)
				}
				go near.dial(ctx, command{Type: "dial", Address: target, ID: 1})
				client, clientReader, reply = readEnvelope(t, nearSocket)
				if reply.Type != "connected" || reply.ID == nil || *reply.ID != 1 || reply.Error != "" {
					t.Fatalf("the updated member policy did not admit the test node: %+v", reply)
				}
			}
			server, serverReader, incoming := readEnvelope(t, farSocket)
			if incoming.Type != "incoming" || incoming.Listener != listening ||
				incoming.Caller != string(nearStatus.Self.ID) || incoming.Device == nil ||
				incoming.Device.UserID != strconv.FormatInt(int64(nearStatus.Self.UserID), 10) ||
				incoming.Device.Node != strings.TrimSuffix(nearStatus.Self.DNSName, ".") {
				t.Fatalf("the network identity did not accompany the incoming stream: %+v", incoming)
			}
			for _, exchange := range []struct {
				from net.Conn
				to   io.Reader
				want string
			}{{client, serverReader, "from near"}, {server, clientReader, "from far"}} {
				if _, err := io.WriteString(exchange.from, exchange.want); err != nil {
					t.Fatal(err)
				}
				data := make([]byte, len(exchange.want))
				if _, err := io.ReadFull(exchange.to, data); err != nil || string(data) != exchange.want {
					t.Fatalf("the peer received %q: %v", data, err)
				}
			}
		})
	}
}

func TestProviderReportsAndReusesLocalSignIn(t *testing.T) {
	ctx, done := context.WithTimeout(t.Context(), 45*time.Second)
	defer done()
	control, url := localControl(t, true, true)
	listener, parent := companionListener(t)
	home := t.TempDir()
	settings := options{Hostname: "sign-in", ControlURL: url}
	boot := func() *provider {
		p, err := startProvider(home, settings, parent)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = p.server.Close() })
		return p
	}
	p := boot()
	watch, finishWatch := context.WithCancel(ctx)
	go func() { _ = p.watch(watch) }()
	defer finishWatch()
	if err := p.change(ctx, command{Type: "login"}); err != nil {
		t.Fatal(err)
	}
	for {
		_, _, status := readEnvelope(t, listener)
		if status.State == "needs_login" && status.AuthURL != "" {
			if status.Tailscale == nil || status.Tailscale.ControlURL != url ||
				!strings.HasPrefix(status.AuthURL, url+"/") || !control.CompleteAuth(status.AuthURL) {
				t.Fatal("the fake controller could not approve the published login")
			}
			break
		}
	}
	for {
		_, _, status := readEnvelope(t, listener)
		if status.State == "running" {
			if status.AuthURL != "" || status.Tailscale == nil || status.Tailscale.DNSName == "" {
				t.Fatal("running state kept the sign-in link or lost the node name")
			}
			if status.Tailscale.Account == nil || status.Tailscale.Account.LoginName != "user-123@fake-control.example.net" || status.Tailscale.TailnetName == "" {
				t.Fatal("the companion did not receive the signed-in test user and tailnet name")
			}
			break
		}
	}
	finishWatch()
	_ = p.server.Close()
	p = boot()
	status, err := p.server.Up(ctx)
	if err != nil || status.Self == nil {
		t.Fatalf("the persisted login did not resume: %v", err)
	}
	if err := p.change(ctx, command{Type: "rename", Hostname: "new-name"}); err != nil {
		t.Fatal(err)
	}
	prefs, err := p.client.GetPrefs(ctx)
	if err != nil || prefs.Hostname != "new-name" {
		t.Fatalf("the canonical node preferences did not receive the new name: %v", err)
	}
	if err := p.change(ctx, command{Type: "logout"}); err != nil {
		t.Fatal(err)
	}
}

func TestStateIsScopedToTheControlServer(t *testing.T) {
	home := t.TempDir()
	one, err := stateDirectory(home, "https://first.example.test")
	if err != nil {
		t.Fatal(err)
	}
	two, err := stateDirectory(home, "https://second.example.test")
	if err != nil || one == two || filepath.Dir(one) != filepath.Dir(two) {
		t.Fatalf("control servers did not get independent profiles: %q, %q, %v", one, two, err)
	}
}

func TestEnrollmentKeyStaysPrivateWhileApprovalIsPending(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 45*time.Second)
	defer cancel()
	const enrollment = "mock-enrollment-key"
	_, url := localControl(t, true, false, func(control *testcontrol.Server) {
		control.RequireAuthKey = enrollment
		control.RequireMachineAuth = true
	})
	listener, parent := companionListener(t)
	node, err := startProvider(t.TempDir(), options{Hostname: "awaiting", ControlURL: url, AuthKey: enrollment}, parent)
	if err != nil {
		t.Fatal(err)
	}
	defer node.server.Close()
	go func() { _ = node.watch(ctx) }()
	for {
		_, _, notice := readEnvelope(t, listener)
		if encoded, err := json.Marshal(notice); err != nil || strings.Contains(string(encoded), enrollment) {
			t.Fatal("the provider exposed its enrollment key")
		}
		if notice.Tailscale != nil && notice.Tailscale.State == "needs_machine_approval" {
			if notice.AuthURL != "" || notice.Tailscale.AuthURL != "" || notice.Tailscale.Outbound || notice.Tailscale.HTTPS.State != "pending" {
				t.Fatal("the pending approval announced an active endpoint or an unexpected sign-in link")
			}
			break
		}
	}
}

func TestATaggedNodeCannotClaimAnIndividualOwner(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 45*time.Second)
	defer cancel()
	const tag = "tag:builder"
	_, url := localControl(t, true, false, func(control *testcontrol.Server) {
		control.TagOwners = map[string][]string{tag: nil}
	})
	socket, parent := companionListener(t)
	options := options{Hostname: "builder", ControlURL: url, AdvertiseTags: []string{tag}}
	home := t.TempDir()
	if node, err := startProvider(home, options, parent); err == nil {
		node.server.Close()
		t.Fatal("owner-only policy allowed a tagged node to start")
	}
	options.AllowTailnetMember = true
	node, err := startProvider(home, options, parent)
	if err != nil {
		t.Fatal(err)
	}
	defer node.server.Close()
	go func() { _ = node.watch(ctx) }()
	for {
		_, _, notice := readEnvelope(t, socket)
		if notice.Tailscale != nil && notice.Tailscale.State == "running" {
			if got := notice.Tailscale.Tags; len(got) != 1 || got[0] != tag || notice.Tailscale.Account != nil {
				t.Fatal("the tagged node advertised an individual account or failed to publish its tag")
			}
			break
		}
	}
}

func TestHTTPSIsAvailableWithACertificateAndRejectsAnUntrustedIssuer(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 45*time.Second)
	defer cancel()
	control, url := localControl(t, true, false)
	control.SetDNSConfig(&tailcfg.DNSConfig{Proxied: true})
	const name = "far.trial.test"
	const port = 443
	nameCert := tlstest.Domain(name)
	cert := &ipnlocal.TLSCertKeyPair{CertPEM: nameCert.CertPEM(), KeyPEM: nameCert.KeyPEM()}
	t.Cleanup(ipnlocal.HookGetCertPEM.SetForTest(func(_ context.Context, _ *ipnlocal.LocalBackend, domain string, _ time.Duration) (*ipnlocal.TLSCertKeyPair, error) {
		if domain != name {
			return nil, fmt.Errorf("unexpected TLS name %q", domain)
		}
		return cert, nil
	}))
	_, nearParent := companionListener(t)
	farSocket, farParent := companionListener(t)
	near := nodeFor(t, "near", url, nearParent)
	far := nodeFor(t, "far", url, farParent)
	if err := far.listen(ctx, "https://*:443"); err != nil {
		t.Fatal(err)
	}
	go func() { _ = far.watch(ctx) }()
	if _, err := near.server.Up(ctx); err != nil {
		t.Fatal(err)
	}
	status, err := far.server.Up(ctx)
	if err != nil {
		t.Fatal(err)
	}
	for {
		_, _, notice := readEnvelope(t, farSocket)
		if notice.Tailscale != nil && notice.Tailscale.HTTPS.State == "available" {
			if notice.Tailscale.HTTPS.URL != "https://"+name {
				t.Fatalf("the available HTTPS URL was %s", notice.Tailscale.HTTPS.URL)
			}
			break
		}
	}
	for {
		peer, err := near.client.Status(ctx)
		if err != nil {
			t.Fatal(err)
		}
		if _, err := peerAddress(peer, name); err == nil {
			break
		}
		select {
		case <-ctx.Done():
			t.Fatal("the HTTPS peer never appeared in the local netmap")
		case <-time.After(20 * time.Millisecond):
		}
	}
	if bad, err := near.open(ctx, command{Address: "https://" + name}); err == nil {
		bad.Close()
		t.Fatal("the outbound transport trusted a private test issuer by default")
	} else if !strings.Contains(err.Error(), "unknown authority") {
		t.Fatalf("expected certificate verification to refuse the private issuer: %v", err)
	}
	address := netip.AddrPortFrom(status.TailscaleIPs[0], port).String()
	raw, err := near.server.Dial(ctx, "tcp", address)
	if err != nil {
		t.Fatal(err)
	}
	defer raw.Close()
	roots := x509.NewCertPool()
	if !roots.AppendCertsFromPEM(tlstest.TestRootCA()) {
		t.Fatal("the test issuer is not a valid certificate")
	}
	stream := tls.Client(raw, &tls.Config{ServerName: name, RootCAs: roots, MinVersion: tls.VersionTLS12})
	if err := stream.HandshakeContext(ctx); err != nil {
		t.Fatal(err)
	}
	if _, err := io.WriteString(stream, "secure bytes\n"); err != nil {
		t.Fatal(err)
	}
	for {
		_, reader, notice := readEnvelope(t, farSocket)
		if notice.Type != "incoming" {
			continue
		}
		if line, err := reader.ReadString('\n'); err != nil || line != "secure bytes\n" {
			t.Fatalf("the HTTPS companion received %q: %v", line, err)
		}
		break
	}
}
