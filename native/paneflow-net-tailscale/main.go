package main

import (
	"bufio"
	"context"
	"errors"
	"fmt"
	"io"
	"os"
	"strings"

	"tailscale.com/envknob"
)

func run(ctx context.Context, home string, commands io.Reader) error {
	in := bufio.NewScanner(commands)
	in.Buffer(make([]byte, 4096), envelopeLimit)
	start, err := readCommand(in)
	if err != nil {
		return err
	}
	parent, err := companionOf(start)
	if err != nil {
		return err
	}
	p, err := startProvider(home, start.Options, parent)
	if err != nil {
		reason := err.Error()
		if start.Options.AuthKey != "" {
			reason = strings.ReplaceAll(reason, start.Options.AuthKey, "[redacted]")
		}
		_ = parent.report(ctx, envelope{
			Type: "status", State: "failed", Error: reason,
			Tailscale: &tailnetStatus{State: "disabled", Error: reason},
		})
		return errors.New(reason)
	}
	defer p.server.Close()
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	for _, address := range start.Listen {
		if err := p.listen(ctx, address); err != nil {
			p.state.Lock()
			p.problem = p.reason(err)
			p.state.Unlock()
		}
	}
	incoming := make(chan command)
	problems := make(chan error, 2)
	go func() { problems <- p.watch(ctx) }()
	go func() {
		for {
			next, err := readCommand(in)
			if err != nil {
				problems <- err
				return
			}
			select {
			case incoming <- next:
			case <-ctx.Done():
				return
			}
		}
	}()
	for {
		select {
		case <-ctx.Done():
			return ctx.Err()
		case err := <-problems:
			if errors.Is(err, io.EOF) {
				return nil
			}
			return err
		case next := <-incoming:
			switch next.Type {
			case "shutdown":
				return nil
			case "dial":
				go p.dial(ctx, next)
			case "listen":
				if err := p.listen(ctx, next.Address); err != nil {
					p.state.Lock()
					p.problem = p.reason(err)
					p.state.Unlock()
				}
				if err := p.report(ctx); err != nil {
					return err
				}
			default:
				limit, done := context.WithTimeout(ctx, opTimeout)
				err := p.change(limit, next)
				done()
				response := envelope{Type: "reply", ID: &next.ID}
				if err != nil {
					response.Error = p.reason(err)
				}
				if err == nil {
					if err := p.report(ctx); err != nil {
						return err
					}
				}
				if err := parent.report(ctx, response); err != nil {
					return err
				}
			}
		}
	}
}

func main() {
	for _, key := range []string{
		"TS_AUTHKEY", "TS_AUTH_KEY", "TS_CLIENT_ID", "TS_CLIENT_SECRET", "TS_ID_TOKEN", "TS_AUDIENCE", "TS_CONTROL_URL",
	} {
		os.Unsetenv(key)
	}
	envknob.SetNoLogsNoSupport()
	home, err := os.Getwd()
	if err == nil {
		err = run(context.Background(), home, os.Stdin)
	}
	if err != nil {
		_, _ = fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
