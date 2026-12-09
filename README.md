# dogma

[![CI](https://github.com/Tjabooo/dogma/actions/workflows/ci.yml/badge.svg)](https://github.com/Tjabooo/dogma/actions/workflows/ci.yml) [![Release](https://img.shields.io/github/v/release/Tjabooo/dogma?include_prereleases&sort=semver)](https://github.com/Tjabooo/dogma/releases) [![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A btop-style terminal dashboard for a self-hosted home server: the machine, every service, the apps on it,
the VPN and the Cloudflare tunnel, on one screen.

![dogma on a home server](docs/screenshot.png)

btop tells you the box is busy. dogma tells you *why*: which service is eating the CPU, whether the public site
still answers through the tunnel, who is streaming from the media server, whether the torrent VPN is up and
which timer failed last night.

## Features

- **System**: CPU graph + per-thread meters, memory, swap, hwmon temperatures and fans, NVIDIA or AMD GPU
  (utilisation, encoder/decoder, VRAM, power), network graph, disks with usage, I/O and busy %.
- **Services**: any systemd unit, system or user: state, uptime, CPU %, real memory (anonymous memory of the
  unit's cgroup, not page cache), tasks, restarts, plus an HTTP probe on the box (every 5 s) and a public URL
  checked through the internet (every 30 s), so a dead tunnel or DNS record shows up even when the app is fine.
- **Act on them**: select a service, `⏎` opens its journal, `r` restarts it, `s` stops/starts it (asks first;
  `nostop` services are restart-only).
- **Timers**: last run, the result of the service it started, next run (realtime and monotonic timers).
- **Cloudflare tunnel**: HA connections, edge locations, requests and errors per second (cloudflared metrics).
- **DNS**: round trip to your resolver (AdGuard Home, Pi-hole, unbound...).
- **qBittorrent**: speeds, connection state, active torrents with progress and ETA.
- **VPN watchdog**: server, load, handshake age, exit IP, leaks/problems (status JSON).
- **Lilin**: live streams (who, what, how fast vs. what the stream needs), transcode jobs, warnings and the
  house summary from [Lilin](https://github.com/Tjabooo/lilin)'s house API.
- **Docker** containers, **journal** errors of the last 12 h, **top processes** with the unit they belong to,
  client counts on chosen ports (SMB, SSH...).
- `--once` prints a plain-text report (for SSH one-liners, scripts and agents); `--snapshot 200x56` renders one
  frame as ANSI.
- One static-ish Rust binary, no daemon, reads `/proc` and `/sys` directly; slow things (systemctl, nvidia-smi,
  HTTP) run on their own threads so the screen never stalls.

## Install

Needs a Rust toolchain (1.88+) on Linux with systemd.

```sh
git clone https://github.com/Tjabooo/dogma
cd dogma
./install.sh          # builds, installs ~/.local/bin/dogma, writes an example config on first run
```

## Usage

```sh
dogma                         # the dashboard
dogma --once                  # plain-text report after 5 s of sampling
dogma --snapshot 200x56       # one frame as ANSI text
dogma --config other.toml
ssh -t myserver .local/bin/dogma
```

| Key | |
| --- | --- |
| `↑` `↓` / `j` `k` | select a service |
| `⏎` / `l` | its logs (`journalctl -e`, `q` to come back) |
| `r` | restart it (asks first) |
| `s` | stop / start it (asks before stopping) |
| `?` | help |
| `q` / `Esc` | quit |

System units are restarted with `sudo -n systemctl ...`, so they need a sudoers rule, e.g.
`/etc/sudoers.d/dogma`:

```
you ALL=(root) NOPASSWD: /usr/bin/systemctl restart *, /usr/bin/systemctl start *, /usr/bin/systemctl stop *
```

User units (`scope = "user"`) need nothing.

## Configuration

`~/.config/dogma/config.toml`; `dogma --example` prints a commented example
([config.example.toml](config.example.toml)). Every section is optional.

```toml
title = "HOMESERVER"
tunnels = ["wg0"]

[[service]]
name = "Media server"
unit = "media.service"
scope = "user"
probe = "http://127.0.0.1:8080/"
public = "https://media.example.com/"

[[timer]]
name = "backup"
unit = "backup.timer"

[[disk]]
label = "media"
path = "/srv/media"

[[sensor]]
label = "CPU"
hwmon = "coretemp"        # `cat /sys/class/hwmon/*/name`
input = "temp1"

[cloudflared]
metrics = "http://127.0.0.1:20241/metrics"

[qbittorrent]
url = "http://127.0.0.1:8081"
user = { value = "admin" }
password = { env_file = "~/apps/media/.env", key = "QBIT_PASS" }
```

Secrets (qBittorrent password, Lilin token) can be read from an existing `.env` file with
`{ env_file = "...", key = "..." }`, so they never have to be copied into the config.

Colours live in `[theme]`; the default is a green-phosphor palette.

## How it works

Four kinds of samplers share one state behind a mutex and the UI redraws it every `refresh_ms`:

- **fast** (every tick): `/proc/stat`, `/proc/meminfo`, `/proc/net/dev`, `/proc/diskstats`, hwmon, `/proc/<pid>`;
- **units** (2 s): one batched `systemctl show` per scope, cgroup `memory.stat`, `/proc/net/tcp*` for client counts;
- **GPU** (2 s): `nvidia-smi` or amdgpu sysfs;
- **network** (2 s) and **probes** (5 s local / 30 s public): HTTP with short timeouts, a hand-rolled DNS query;
- **slow** (15 s): `docker ps`, `journalctl -p 3 -o json`.

qBittorrent logins are rate-limited and back off for 10 minutes after a refusal, so a wrong password can never
trip qBittorrent's IP ban for everything else on localhost.

## License

MIT
