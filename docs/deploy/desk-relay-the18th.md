# fd-relay on the18th (prepare only — no deploy in feature branch)

FreedomDesk relay behind existing nginx on **443**, subdomain e.g. `desk-relay.petarpetkov.com`. The relay binds **127.0.0.1** only; nginx terminates TLS and proxies WebSocket upgrade.

## Why systemd + native binary (not Docker here)

Single static `fd-relay` binary, no image registry, minimal attack surface. Matches the rest of FreedomDesk (Rust, no container runtime on the18th).

## Pairing file

`/etc/freedomdesk/relay-pairing` (root:root 0600):

```
# session_id host_token viewer_token
petar-home <host-secret> <viewer-secret>
```

Generate tokens with `openssl rand -base64 24` (≥8 chars, no whitespace). Relay never sees device private keys.

## systemd unit (install later)

`/etc/systemd/system/fd-relay.service`:

```ini
[Unit]
Description=FreedomDesk session relay
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=freedomdesk
Group=freedomdesk
ExecStart=/usr/local/bin/fd-relay --listen 127.0.0.1:47880 --pairing-file /etc/freedomdesk/relay-pairing
Restart=on-failure
RestartSec=5
AmbientCapabilities=
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/var/log/freedomdesk

[Install]
WantedBy=multi-user.target
```

## nginx site snippet

```nginx
limit_req_zone $binary_remote_addr zone=fdrelay:10m rate=10r/s;
# Per-client-IP connection cap: fd-relay sees every proxied peer as 127.0.0.1
# and exempts loopback from its own per-IP cap, so nginx must enforce it.
limit_conn_zone $binary_remote_addr zone=fdrelay_conn:10m;

server {
    listen 443 ssl http2;
    server_name desk-relay.petarpetkov.com;

    # TLS certs: existing the18th certbot flow (DNS A record — Guardian at deploy)

    location /v1/relay {
        limit_req zone=fdrelay burst=30 nodelay;
        limit_conn fdrelay_conn 16;
        proxy_pass http://127.0.0.1:47880;
        proxy_http_version 1.1;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
        proxy_set_header Host $host;
        proxy_read_timeout 3600s;
        proxy_send_timeout 3600s;
    }
}
```

Clients use `wss://desk-relay.petarpetkov.com/v1/relay` (WebSocket path hits the upgrade handler on the same listener).

## Relay limits (built in since 3 Dec 2026)

Defaults suit a personal relay; override on the `ExecStart` line if needed:
`--max-conns 256 --max-conns-per-ip 16 --max-wait-secs 3600 --idle-timeout-secs 900 --max-session-secs 43200`.
Waiting peers get a keepalive every 25 s, so `proxy_read_timeout 3600s` is ample.
Handshake timeout 10 s, control frame ≤ 1 KiB, WebSocket message ≤ 256 KiB.

**Upgrading an already-running relay (Guardian):** relays built before 3 Dec send no
keepalive; current clients (324bbc9+) handle that without churn: they apply the 120 s
silence rule only once a relay has sent a second WaitPeer, and use TCP keepalive
otherwise. Upgrading is still recommended (dead-link detection, limits). Replace the binary with `install -m 0755` and restart the unit; hosts and
viewers reconnect on their own. Check the journal shows no tokens.

## Firewall

- Public: **443/tcp** only (nginx).
- **47880** not exposed on WAN; localhost + optional Tailscale admin SSH.

## Cutover checklist (Guardian)

1. Build/install `fd-relay` from release branch artifact.
2. Create `freedomdesk` user, pairing file, systemd unit.
3. DNS `desk-relay` → the18th.
4. certbot/nginx site enable, `nginx -t`, reload.
5. `systemctl enable --now fd-relay`.
6. Run `scripts/relay-e2e.sh` against production URL from the21th (viewer) + the20th (host) with test session.
7. Remove test session from pairing file.

E2E encryption unchanged: relay forwards opaque bytes after pairing; Noise_XX runs host↔viewer only.