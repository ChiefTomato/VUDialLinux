## Introduction

This project is about creating an application that can run under linux in the background and control the VUDail hardware as shown on https://vudials.com/.

A reference git project for a server that controls the dails can be found as open source here https://github.com/SasaKaranovic/VU-Server.
The problem with that codebase it is that it expose a http server with an API to control the dials. Then the applications that want to manipulate the dials have to connect to the HTTP server locally. This espose a security surface that I don't want to deal with. I want a self contained native application that directly writes to the dials. This application not only writes the "value" to the dials at whatever frequence makes sense, but through a terminal userinterface, it is also possible to configure the dials and the application. Each dial should be be able to be configured individually. The data source, the update frequence and the the visual on the dail.

### Goals
- No network listener of any kind. No HTTP, no TCP, no IPC socket.
- The daemon owns the serial port exclusively and writes directly to the hub.
- Every dial is configured individually: data source, update interval, needle range, e-ink face, backlight.
- The TUI configures everything and shows live daemon status read-only.

### Non-goals (v1)
- Firmware update / bootloader commands (0xF4–0xFD).
- Remote control or an API for third-party applications.
- Non-Linux platforms.
- Shell-command data sources. Excluded to avoid arbitrary command execution from config.
- D-Bus sources (PipeWire volume, MPRIS media) and network-client sources (Home Assistant, Prometheus, MQTT, ping). Excluded (decided 2026-11-07, step 15): they need an outbound IPC/network socket. Feed such values through the `file` source from an external tool instead.
- CPU package power via RAPL powercap: `energy_uj` is root-only (`-r-------- root`, observed on this machine 2026-11-07); vudiald runs as the user.

## Hardware and protocol reference

Derived from the VU-Server source. The reference repo has no license detected by GitHub (API returned 404), so the protocol is reimplemented, not code copied.

- Hub: FTDI USB serial, VID 0x0403 (1027) / PID 0x6015 (24597). 115200 baud, 8N1.
  Source: https://raw.githubusercontent.com/SasaKaranovic/VU-Server/master/dial_driver.py, https://raw.githubusercontent.com/SasaKaranovic/VU-Server/master/serial_driver.py
- Dials daisy-chain from the hub's VCB port; the hub's USB port connects to the PC. Source: https://vudials.com/
- Request framing: ASCII `>` + cmd (2 hex) + data type (2 hex) + data length (4 hex) + hex-encoded data + `\r\n`. Hex is uppercase. The length is the number of data bytes, not hex characters. Source: https://raw.githubusercontent.com/SasaKaranovic/VU-Server/master/dial_driver.py
- Response: line starting with `<`, same field layout. Lines not starting with `<` are skipped. Responses echo the request command code (observed on hardware); `transact` skips responses whose command code differs from the request's. `<` lines that cannot be decoded are skipped as well; if no valid reply follows before the timeout, the decode error (Malformed) is returned instead of Timeout (review R17). Echo verified on 2026-11-06 for 0x03, 0x04, 0x07, 0x08, 0x0B–0x10, 0x13, 0x18–0x22, on 2026-11-07 for 0x0A, 0x14–0x17; calibration 0x05/0x06 not tested on hardware (the reference matches the echo for every command incl. calibration: https://github.com/SasaKaranovic/VU-Server/blob/HEAD/dial_driver.py). A status reply uses data type 0x05. The hub sends a 4-byte big-endian code (e.g. `<0C050004 00000000`, observed). The reference parses the whole payload as one integer. 0 means OK. Stale input is drained before each transaction. The reference does not check the response length field. `vudial-hw` rejects a mismatch. No mismatch has been seen on hardware so far. Source: https://raw.githubusercontent.com/SasaKaranovic/VU-Server/master/serial_driver.py
- Limits: max TX data 1000 bytes, max RX data 5000 bytes. Data type 0x04 is assigned to both KEY_VALUE_PAIR and MULTIPLE_KEY_VALUE.
- Command codes, data types and status codes: https://raw.githubusercontent.com/SasaKaranovic/VU-Server/master/dials/Comms_Hub_Server.py
  - Discovery: RESCAN_BUS 0x0C, GET_DEVICES_MAP 0x07 (one byte per slot, 0x01 = online, slot index = byte position; the hub returns 100 slots, observed), GET_DEVICE_UID 0x0B (the reference uses the raw hex payload as the UID string).
  - Provisioning: PROVISION_DEVICE 0x08, data type NONE, status reply. Registers at most one new dial per call (observed). Dials sold separately from a hub must be provisioned once; 4-packs come provisioned (https://docs.vudials.com/api/admin_provision_dials/). The reference sends it 3 times with 0.2 s sleeps, then rescans, only when no dial is found at startup or on an admin request (https://raw.githubusercontent.com/SasaKaranovic/VU-Server/master/server_dial_handler.py, https://raw.githubusercontent.com/SasaKaranovic/VU-Server/master/server.py). `vudial-hw` loop (`--example provision`): provision, 1 s settle, rescan, repeat until a round adds no dial. With 0.2 s settle the following rescan timed out once. Whether provisioning persists across hub power cycles is undocumented; observed to persist (2026-11-06, see test log). Provisioning with 2 new dials attached at once gave address collisions (2026-11-06); one dial at a time worked.
  - Request spacing: the hub silently drops (no reply, no status) the third back-to-back info request (0x19–0x22) relayed to a provisioned dial (observed, see test log). Set commands 0x03, 0x13 and 0x04 sent back-to-back with no gap to dials 0–3 were never dropped (720 requests, 0 lost) and were all acknowledged in ~16 ms, dials 1–3 included. `Hub` waits `DEFAULT_REQUEST_GAP` = 20 ms between requests (10 ms tested loss-free for info requests on 6 dials, 2026-11-06, doubled; was 100 ms), except between two commands in `hub::gap_free` (0x03, 0x04, 0x13, the ones verified without a gap). Untested commands keep the gap. Info replies relayed to dials 1–5 take ~0.18–0.19 s; dial 0 and UID requests answer in ~0.01–0.02 s. Likely (inferred) because dial 0 is the hub board itself and UID is answered by the hub, while other info requests are relayed over the chain. The reference update loop sends one 0x03 and one 0x13 per changed dial with no sleep, waiting up to 0.5 s for each reply (https://raw.githubusercontent.com/SasaKaranovic/VU-Server/master/server_dial_handler.py, https://raw.githubusercontent.com/SasaKaranovic/VU-Server/master/dial_driver.py, https://raw.githubusercontent.com/SasaKaranovic/VU-Server/master/serial_driver.py).
  - Value: SET_DIAL_PERC_SINGLE 0x03 `[index, percent]`, SET_DIAL_PERC_MULTIPLE 0x04, SET_DIAL_RAW_SINGLE 0x01.
  - Backlight: SET_RGB_BACKLIGHT 0x13 `[index, r, g, b, w]`.
  - Calibration: 0x05 (max), 0x06 (half). Easing: 0x14–0x17, read with 0x18. Easing meaning (VU docs): step = largest change in % per update period, period in ms; documented default 5 % / 50 ms for both (https://docs.vudials.com/api/dial_UID_easing_dial/, https://docs.vudials.com/api/dial_UID_easing_backlight/). Read from these dials on 2026-11-03: needle 2/50, backlight 5/100, which differs from the documented default.
  - Payload layouts (source: https://raw.githubusercontent.com/SasaKaranovic/VU-Server/master/dial_driver.py):
    - 0x01 raw: KEY_VALUE `[index, hi, lo]` (u16 big-endian).
    - 0x03 percent: KEY_VALUE `[index, percent]`. 0x04: KEY_VALUE, flat `(index, percent)` pairs. The reference does not range-check; `vudial-hw` rejects percent > 100.
    - 0x13 backlight: MULTIPLE_VALUE `[index, r, g, b, w]`, 0–255 each.
    - 0x05/0x06 calibration: KEY_VALUE `[index, u32 BE]`.
    - 0x14–0x17 easing: SINGLE_VALUE `[index, u32 BE]`. 0x18: SINGLE_VALUE `[index]`, reply 16 bytes = 4 × u32 BE (dial step, dial period, backlight step, backlight period).
    - 0x0A DIAL_POWER: SINGLE_VALUE, one byte 1/0, no dial index (whole bus).
  - E-ink: DISPLAY_CLEAR 0x0D, GOTO_XY 0x0E, IMG_DATA 0x0F, SHOW_IMG 0x10.
  - Info: 0x19 build, 0x20 FW, 0x21 HW, 0x22 protocol version. Each takes a dial index (data type 0x02, 1 byte) and returns an ASCII string for that dial. Source: https://raw.githubusercontent.com/SasaKaranovic/VU-Server/master/dial_driver.py
- Serial port: `serialport` 4.10.1 opens TTY ports exclusively by default (TIOCEXCL + flock). A read timeout returns `io::ErrorKind::TimedOut` and a hang-up returns `BrokenPipe`. Verified in the crate source (`src/lib.rs`, `src/posix/tty.rs`, `src/posix/poll.rs`).
- E-ink image: the docs state "Size: 144 x 200" without axis order (https://docs.vudials.com/api/dial_UID_image_set/). The panel is landscape: 200 wide x 144 high (inferred from hardware, see test log). Packing (https://raw.githubusercontent.com/SasaKaranovic/VU-Server/master/dial_driver.py): column-major, x outer, 18 bytes per column, 8 vertical pixels per byte, top pixel = MSB, pixel > 127 = 1; 3600 bytes total. Sent in 1000-byte chunks with a 0.2 s delay after each chunk.
  - E-ink hold-back: set commands sent right after SHOW_IMG were acknowledged OK by the hub but not executed by the dial (needle and backlight, 0 s delay); after 0.5 s they were (2026-11-05). `Hub` holds back every request addressed to that dial for `DEFAULT_EINK_SETTLE` = 1 s after SHOW_IMG; other dials and bus commands are not held back.
  - Upload sequence: DISPLAY_CLEAR `[index, 0=white|1=black]`, GOTO_XY `[index, x u16 BE, y u16 BE]` = (0, 0), IMG_DATA `[index] + chunk` repeated, SHOW_IMG `[index]`. All SINGLE_VALUE. `Hub` keeps the 20 ms request gap between them (not `gap_free`) and waits `DEFAULT_CHUNK_DELAY` = 50 ms after each chunk (reference: 200 ms; 2026-11-06 test). Upload ~1.15 s.
  - The reference IMG_DATA frame is 1001 data bytes (index + 1000), above the 1000-byte TX limit. `vudial-hw` sends 990-byte chunks (55 columns) instead.

## Technology choices

| Area | Choice | Notes |
|---|---|---|
| Language | Rust | Native binaries, no runtime dependency. |
| Structure | Cargo workspace, 4 crates | See Code structure. |
| Daemon ↔ TUI | Config file + reload | TUI writes TOML config; daemon watches the file and also reloads on SIGHUP. No sockets. |
| Daemon status | Status file | Daemon writes read-only status (dials, UIDs, values, errors) to `$XDG_RUNTIME_DIR/vudial/status`; TUI reads it. |
| Config format | TOML | `$XDG_CONFIG_HOME/vudial/config.toml`. Written atomically (temp file + rename). |
| Dial identity | Hardware UID | Config keyed by UID; bus index resolved at runtime. |
| Data sources | System metrics, GPU metrics, file/FIFO | CPU, RAM, swap, pressure stall, disk space, disk I/O, network, hwmon temperature/fan/power/voltage/current; NVIDIA/AMD GPU; numeric value from a file or FIFO. |
| Visuals | E-ink image, generated face, RGBW backlight, colour zones | Generated face: label, unit, scale rendered to 200x144 1-bit. |
| Update rate | Per-dial interval, clamped | `min_interval_ms` default 250 (measured 2026-11-06, see test log); skip write when value unchanged. |
| HW features v1 | Calibration, easing, hot-plug | Reconnect and rescan on hub disconnect. |
| Shutdown | Zero needle, backlight off | On SIGTERM/SIGINT and clean exit. |
| Service | systemd user service | `dist/vudiald.service`: `ExecStart=%h/.cargo/bin/vudiald`, `Restart=on-failure`, `RestartSec=2`, `ExecReload` = SIGHUP, `NoNewPrivileges=yes`, `WantedBy=default.target`. `PrivateTmp=` not used: in user services it implicitly enables `PrivateUsers=` and the daemon does not use /tmp. Serial access via udev rule `dist/70-vudial.rules` (uaccess, installed to `/etc/udev/rules.d/`). Matches all FTDI 0403:6015 devices. Install steps in `README.md`. |
| Distribution | `cargo install` | |
| Testing | Transport trait + mock hub | Unit tests for framing and commands; manual tests on real hardware (more than 4 dials available). |
| License | GPL-3.0-or-later | `LICENSE` (gnu.org text). README states the protocol origin (VU-Server, reimplemented) and AI assistance. Decided 2026-11-07. |

### Toolchain and crates

Toolchain: rustc 1.99.1 stable, edition 2024, workspace resolver 3. Versions are pinned in the root `[workspace.dependencies]`.

| Purpose | Crate | Version | License | Used by |
|---|---|---|---|---|
| TUI | ratatui | 0.30.2 | MIT | vudial-tui |
| Terminal backend | crossterm | 0.29.0 | MIT | vudial-tui |
| Serial | serialport | 4.10.1 | MPL-2.0 | vudial-hw |
| System metrics (CPU, RAM, disk) | sysinfo | 0.40.1 | MIT | vudial-core |
| NVIDIA GPU | nvml-wrapper | 0.13.0 | MIT OR Apache-2.0 | vudial-core |
| Config watch | notify | 8.2.1 | CC0-1.0 | vudiald |
| Config format | toml + serde | 1.1.8 / 1 | MIT OR Apache-2.0 | vudial-core |
| Image decoding | image (png, jpeg only) | 0.25.10 | MIT OR Apache-2.0 | vudial-hw, vudial-core |
| Signals | signal-hook | 0.4.6 | MIT OR Apache-2.0 | vudiald |
| FIFO open flags (`O_NONBLOCK`, `mkfifo` in tests) | libc | 0.2.191 | MIT OR Apache-2.0 | vudial-core |

Notes:
- serialport (MPL-2.0, file-level copyleft) must be taken into account when the license is decided. The alternative is raw termios.
- Temperatures and AMD GPU metrics are read from sysfs directly (no crate). Network throughput is read from `/sys/class/net` directly.

## Code structure
The Code should be structed in a way where the actual hardware calls are maintained in its own class or module. The background application should be a seperate second part and the user interface a third.

```
Cargo.toml            (workspace)
crates/
  vudial-hw/          protocol framing, command set, Transport trait, serial transport, mock transport, image packing
  vudial-core/        config schema (TOML), status file schema, data sources, face renderer, colour zones, bus budget
  vudiald/            daemon binary: hub ownership, discovery, per-dial schedulers, config watch, status writer, hot-plug
  vudial-tui/         TUI binary: dial list from status, per-dial config editor, writes config
dist/
  vudiald.service     systemd user unit
  70-vudial.rules     udev rule
```

Dependency direction: `vudiald` → `vudial-core` + `vudial-hw`; `vudial-tui` → `vudial-core` only (the TUI never opens the serial port).

## Config and status schemas

Defined in `crates/vudial-core/src/{config.rs,status.rs}`; atomic write and paths in `fs.rs`.

- Config `$XDG_CONFIG_HOME/vudial/config.toml` (fallback `$HOME/.config`). Unknown keys are errors. Validated on load and before save.
  - `[daemon]`: `port` (`"auto"` or absolute path), `min_interval_ms` (default 250, measured with 6 dials on 2026-11-06; only `> 0` enforced).
  - `[dials."<UID>"]` (UID = uppercase hex): `name`, `interval_ms` (default 1000, >= `min_interval_ms`), `source` (required, tagged by `kind`: `cpu`, `ram`, `swap`, `pressure{resource=cpu|memory|io, scope=some|full (default some; full rejected for cpu), window=10|60|300 (default 10)}`, `disk{mount}`, `diskio{device, metric=read|write|busy}`, `net{iface, direction=rx|tx}` (bytes/s, scaled by `range`), `temp{sensor}`, `fan{sensor}`, `power{sensor}`, `voltage{sensor}`, `current{sensor}`, `gpu{vendor=nvidia|amd, index, metric=load|memory|temp|power|fan}`, `file{path}`), `range{min,max}` (default 0–100, min < max), `backlight{r,g,b,w}` (base colour), `zones[{above?, below?, color, fade=0}]` (see Colour zones), optional `face` (`generated{label,unit}` or `image{path}`), `easing{dial_step,dial_period,backlight_step,backlight_period}`, `calibration{max,half}` (config file only, not in the TUI).
  - Paths in `source` and `face` must be absolute; existence is not checked at load.
  - serde ignores extra keys on internally tagged unit variants, so `cpu`/`ram`/`swap` are empty struct variants (`Source::Cpu {}`).
- Status `$XDG_RUNTIME_DIR/vudial/status` (no fallback). Unknown keys ignored. `updated` (unix s), `[hub] path, connected`, `[[dials]] index, uid, name, percent, error`.
- Atomic write: `.<name>.tmp` in the same dir (mode 0600), fsync, rename, fsync dir. Missing dirs created with mode 0700.

## Data sources

Implemented in `crates/vudial-core/src/source/`. `source::open(&Source)` returns a `Sampler`; `sample()` gives the value in the source's unit, or `None` while no value is available. `source::percent(value, &range)` maps linearly to 0–100, clamped and rounded.

| Source | Value | Read from |
|---|---|---|
| cpu | % total usage | sysinfo; needs >= `MINIMUM_CPU_UPDATE_INTERVAL` (200 ms on Linux, sysinfo source) between refreshes, else `None` |
| ram | % used | sysinfo |
| swap | % used | sysinfo; error "no swap configured" while total swap is 0 (shown in the dial status; retried each interval) |
| pressure | % of time stalled | `/proc/pressure/{cpu,memory,io}`, line `some`/`full`, field `avg10`/`avg60`/`avg300` (https://docs.kernel.org/accounting/psi.html). System-wide CPU `full` is undefined (reads 0), rejected by validation. |
| disk | % used = (total − available) / total | sysinfo `Disks`, matched by mount point; mount list re-read each sample |
| diskio | bytes/s (read, write) / % busy | `/sys/block/<dev>/stat` delta: field 3 read sectors, 7 write sectors (× 512 bytes), 10 io_ticks ms → busy % clamped to 100 (https://docs.kernel.org/block/stat.html). `None` on first sample and after a counter reset. TUI suggestions leave out loop/ram/zram devices. |
| net | bytes/s | `/sys/class/net/<iface>/statistics/{rx,tx}_bytes` delta; `None` on first sample and after a counter reset |
| temp, fan, power, voltage, current | °C, RPM, W, V, A | `/sys/class/hwmon/hwmon*/` `tempN_input` (m°C), `fanN_input` (RPM), `powerN_input` else `powerN_average` (µW), `inN_input` (mV), `currN_input` (mA) (https://raw.githubusercontent.com/torvalds/linux/master/Documentation/ABI/testing/sysfs-class-hwmon). Sensor id `"<name> <label>"`, label = `<prefix>N_label` or `<prefix>N`; duplicate chip names become `name#2`, ... in hwmon number order. Re-resolved once on read failure. |
| gpu amd | load % / VRAM % / °C / W / RPM | `/sys/class/drm/cardN/device` with driver `amdgpu`; `gpu_busy_percent`, card hwmon `temp1_input` m°C, `power1_input` else `power1_average` µW (on APUs includes the CPU), `fan1_input` RPM (https://docs.kernel.org/gpu/amdgpu/thermal.html); `mem_info_vram_{used,total}` bytes (https://docs.kernel.org/gpu/amdgpu/driver-misc.html). `index` = Nth amdgpu card. |
| gpu nvidia | load % / memory % / °C / W / fan % | NVML (`utilization_rates().gpu`, `memory_info()`, `temperature(Gpu)`, `power_usage()` mW → W, `fan_speed(0)` % of max, https://docs.rs/nvml-wrapper/latest/nvml_wrapper/device/struct.Device.html); `index` = NVML device index. GPU clock not offered: NVML clock unit not verified. |
| file | number on the first line | regular file read each sample (max 4096 bytes); FIFO opened `O_NONBLOCK`, last complete line wins and is kept; other file types rejected |

Open: hwmon numbering stability across boots is not documented (kernel hwmon docs make no statement); the `name#N` suffix for duplicate chips depends on it.

## Colour zones

Decided 2026-11-07 (step 16 interview). Replaces thresholds.

- The base colour is `backlight`. `zones` override it in value ranges: a zone has `above`, `below` or both (a band, `above < below`); boundaries are exclusive, in the source's unit.
- `fade` (>= 0, default 0, source unit) is a blend width inside the zone from each boundary: `above = 80, fade = 20` gives the colour beneath at 80 and the full zone colour from 100. `fade = 0` switches at the boundary. A band fades inward at both edges (weight = the smaller edge weight).
- Zones apply in list order: starting from the base, each zone blends the colour so far toward its colour by its weight (linear RGB(W), rounded). A later zone wins and fades from whatever lies beneath it.
- No value from the source: the last colour stays.
- Migration: old `thresholds[{above, color}]` are read and converted to `{above, color, fade = 0}` zones in order (same result as "highest exceeded wins"); configs are saved with `zones` only. A dial with both keys is invalid.
- Example: base white, `{below = 20, green, fade = 20}`, `{above = 80, red, fade = 20}`: green at 0 → white at 20, white to 80, → red at 100.

## Face renderer

Implemented in `crates/vudial-core/src/face/`. `face::render(&Face, &Range)` returns a 200x144 `GrayImage` (white 255 background, black 0 ink); vudiald packs it with `vudial_hw::eink::pack`. vudial-core depends on vudial-hw only as a dev-dependency (tests, examples), so the panel size is duplicated and a test checks both match.

- Font: embedded 5x7 bitmap (`face/font.rs`), printable ASCII and `°`; other characters render as `?`. Integer scaling; text uses the largest scale that fits, truncated at scale 1.
- Generated layout: label top (y 36, scale <= 3), scale arc with 11 ticks (major at 0/50/100 %), range min/max below the arc ends (y 126, SI suffix k/M/G), unit bottom centre (y 128, scale <= 2).
- Geometry from vendor face `References/blank.png` (tick lines fitted, residual < 1 px): pivot (99.5, 224) below the panel, sweep ±40.6° from vertical, ticks from radius 136, major 15 px. Needle alignment at 0/50/100 % confirmed on hardware.
- `face = image{path}`: PNG/JPEG decoded, scaled and cropped to fill 200x144 (Lanczos3), converted to grayscale.
- Tools: `cargo run -p vudial-core --example face -- [--png OUT] [LABEL [UNIT [MIN MAX]]]` or `--image PATH` (upload to the first online dial, or save a PNG); `cargo run -p vudial-hw --example needle -- PERCENT [INDEX]` (needle only).

## Daemon

Implemented in `crates/vudiald/src/{main.rs,daemon.rs}`. Usage: `vudiald [--config PATH]`.

- Single-threaded loop: sleeps until the next dial is due (max 100 ms, so signals are handled promptly). SIGTERM/SIGINT/SIGHUP set flags (`signal_hook::flag`).
- `Daemon` owns an optional `Session` (one open hub). Startup: load config (missing file = no dials; invalid = exit 1). Connect: open port (`auto` = first 0403:6015 device), rescan (retried once on timeout), read map and UIDs. No hub = retry every 2 s (`RECONNECT_INTERVAL`); the error is logged only when it changes. Never provisions.
- Per configured online dial: easing, calibration and face are sent when set and changed (face also when `range` changes); then every `max(interval_ms, min_interval_ms)`: sample, map to percent, send 0x03 only if the percent changed and 0x13 only if the colour changed. Colour = `vudial_core::color::color_at(backlight, zones, value)` (see Colour zones); with fades the colour changes more often, still at most one 0x13 per interval. A failed write is retried on the next interval.
- Errors: a hub I/O error or 3 consecutive timeouts (`MAX_TIMEOUTS`) end the session: status `connected = false`, reconnect every 2 s. A fresh session rescans, re-reads UIDs, re-maps config by UID and re-applies every dial's config, face included. A single timeout or error status is recorded in the dial's `error` and retried. Source open/sample errors are recorded; opening is retried each interval.
- Bus probe: every 5 s (`PROBE_INTERVAL`) the device map is read; detects a silent hub when no dial traffic is due. If the online set differs from the known bus, the session rediscovers and re-applies the config; a dial whose bus index changed is re-initialised. Whether the map changes without a rescan is unverified.
- Reload: config dir watched with `notify` (atomic saves replace the file by rename); access events are ignored, since reading the file raises them. SIGHUP also reloads. Invalid config is logged and the previous one kept. Unchanged dials keep state; dials removed from the config are parked. Samplers are kept when `source` is unchanged. A changed `daemon.port` parks the dials and reconnects.
- Status: written on change (at most 1/s) and every 5 s. Lists all online dials; unconfigured ones have an empty name. While disconnected and on exit: `connected = false`, no dials, last hub path.
- Shutdown: every online dial (configured or not) set to 0 % and backlight off. Each command is retried up to `PARK_ATTEMPTS` (3) times on timeout or error status; if one times out on every attempt, the hub is treated as unresponsive and the remaining dials are skipped (worst case ~6 s). I/O errors end it at once.
- Face cache: `$XDG_STATE_HOME/vudial/faces` (fallback `~/.local/state/vudial/faces`), TOML UID → FNV-1a 64 hash of the packed image. A face is uploaded only when its hash differs (start, reconnect, config change). Logged as "face redrawn (N s)" or "face unchanged, not redrawn". Deleting the file forces a redraw on the next start; the daemon cannot see if something else drew on a panel.
- Resend: needle and backlight are resent every 30 s (`RESEND_INTERVAL`) even when unchanged, since the hub's OK does not confirm the dial executed a set command.

## TUI

Implemented in `crates/vudial-tui/src/{main.rs,app.rs,form.rs,ui.rs}`. Usage: `vudial-tui [--config PATH]`. Never opens the serial port.

- List: hub line (path, connected; "stale" when the status is older than 15 s), one row per online dial from the status plus configured dials that are offline: bus index, UID, name, source, needle %, raw value with unit, status/error. Status re-read every 1 s.
- Keys: Enter edit dial (unconfigured dials start as `cpu`), `x` remove dial config (confirm), `s` daemon settings, `p` provision (confirm, writes the request file, footer follows `[provision]` by id), `r` reload config, `q` quit.
- Editor: fields per dial, source-specific and face-specific fields shown only when relevant; Left/Right cycles choices and suggestions (interfaces from `/sys/class/net`, hwmon sensors, face units). Compound text: colour `r,g,b` (3 values, 0–255) or a preset name, Left/Right cycles presets (white, red, orange 255,32,0, yellow, green, cyan, blue, magenta, off; values by judgement except orange, chosen by hardware sweep 2026-11-14); the config's `w` is saved as 0, since W has no visible effect; easing `a,b,c,d`.
- Help (step 18): every field has a footer help text (what it does, format, example). A third footer line explains the current field's value: interval (seconds, updates per minute, bus share at 32 ms per update), range (min/max → 0/100 %, clamping, current value mapped), easing (needle and backlight full-change time = ceil(100 / step) × period; empty = not sent, dial keeps its setting). Easing presets on Left/Right: default 2,50,5,100 (read from the dials), smooth 1,50,2,50 and snappy 10,20,20,20 (judgement). The full-change times are computed from the documented meaning; not measured on hardware.
- Swap (step 17): `w` marks the selected configured dial (`⇄` in the Bus column; Esc or `w` on the same dial clears), `w` on a second dial asks for confirmation, then the two configs are exchanged in the config file (read from disk, saved atomically). Second dial unconfigured: the config moves and the first dial becomes unconfigured (parked by vudiald). Offline configured dials can be swapped. The mark is cleared by `x` on the marked dial and by `r`; the second `w` and the confirmation both check that the marked dial still has a config on disk, else "swap cancelled" and nothing is saved. Result message uses the dial labels ("dial 0 (CPU) ⇄ dial 1 (RAM) swapped" / "config of … moved to …"). `calibration` stays with its UID (physical needle; hand-set only, not in the TUI); a dial left without a config loses it from the file. vudiald needs no change: both dials are reloaded as changed (faces redrawn).
- Zones: Enter on the Zones row opens the zone list (↑/↓, Enter edit, a add after the selection, d delete, J/K move down/up, Esc back to the dial form with the cursor moved off the Zones row, so Enter saves). A zone form has Above, Below, Colour, Fade; Enter applies (checked like the config), Esc cancels (a zone just added is removed). Changes are saved with the dial (Enter in the dial form). Footer: `Colour now: <colour> (base | zone N | zone N, x % faded in)` from the live value, and with `COLORTERM=truecolor|24bit` a strip of the colour over the needle range with a ▲ at the value; the zone being edited is previewed as typed. Calibration is not in the editor (decided 2026-11-07: persistent, no read-back, untested); a hand-set value in the config is kept on save.
- Source preview: the editor samples the selected source itself (`vudial_core::source`) every 1 s and shows `Source: <value> <unit> → <percent> % with range a–b · unit <u>, example range a–b`. Units from `source::unit`; example ranges from `source::example_range` (judgement: 0–100 %, 20–90 °C, 0–2000 RPM, 0–300 W, 0–125M B/s; none for V, A, file).
- Source help: with the cursor on the Source field, the footer shows a description of the selected source (what is measured, unit, kernel interface); `form::SOURCES`. Each hwmon kind has its own sensor field so Left/Right cycles that kind's sensors; block devices are suggested for `diskio`.
- Save: re-reads the config from disk, applies the change, validates, writes atomically; on error the editor stays open with the message.
- Status `[[dials]] value` (optional): raw source value written by vudiald.

## Provisioning

Dials that are not yet provisioned are registered only on an explicit operator request, never automatically.

- Request file: `$XDG_RUNTIME_DIR/vudial/provision` (same dir as the status, mode 0700), TOML `id = <u64>`, written atomically by the TUI after a confirmation prompt. No socket, no listener.
- vudiald watches the runtime dir. When the file appears, the daemon reads the id, deletes the file, and:
  - if no hub is connected, it writes state `failed` with "hub not connected";
  - otherwise it writes state `running`, then runs the loop: PROVISION_DEVICE, 1 s settle, rescan (retried up to 3 times on timeout), read the map; it repeats until a round adds no dial, capped at 100 rounds. Then it rediscovers, re-applies the config, and writes state `done` with the added UIDs. Dial updates pause during the loop (~2 s per new dial).
- A request file present when the daemon starts is deleted and logged, not executed, so provisioning never happens without a request made while the daemon runs. The runtime dir is cleared at logout and reboot, so no request survives a reboot.
- Status: optional `[provision] id, state = running|done|failed, added = [UIDs], error`. The TUI matches `id` to its request.
- `vudiald --provision`: runs the same loop once on its own port and prints the added UIDs; meant for setup before the service runs. Fails with "port busy" while the daemon holds the port (exclusive open).
- Implemented: `Hub::provision_all` (vudial-hw), `Session::provision` / `Daemon::{start_provision, run_provision}` (vudiald), `ProvisionRequest`, `ProvisionStatus` (vudial-core `status.rs`), `fs::provision_request_path`.
- Rejected alternatives: a config flag (a one-shot request stored in persistent config, ambiguous on restart) and a CLI only (requires stopping the service).
- The 100-round cap is arbitrary (chain limit verified to 6 only). Provisioning persisted across a hub power cycle (2026-11-06), so no re-provisioning after power-up is needed.
- Operating rule: connect and provision one new dial at a time, then probe (map + UIDs). With 2 new dials attached, one request assigned them slots already in use (2026-11-06). The vendor FAQ gives the same symptom ("dials show the same data", a first-time provisioning issue) and fix: start with only the hub, connect and search one dial at a time (https://vudials.com/).
- Collision check (implemented): after provisioning, UIDs that were on the bus before and are gone after rediscovery are reported as lost; the request ends `failed` with "address collision suspected: <UIDs> ..." and the added UIDs, the session stays open. `vudiald --provision` prints the same and exits 1. A dial unplugged during provisioning gives the same report. The 2026-11-06 round (`done`, 2 added, 2 existing dials gone) would now be `failed`.

## Hardware test log

- 2026-11-02, step 3 probe (`cargo run -p vudial-hw --example probe`): hub at `/dev/serial/by-id/usb-FTDI_FT230X_Basic_UART_DQ0148OI-if00-port0`. 1 dial online (slot 0). UID `240063000750524834313020`, FW `20231218`, HW `KaranovicResearch/Hub_and_Dial_G050`, protocol `v1`, build `0ac0d90c14275b982861b624f5803f88b105f4f2`.
- 2026-11-03, step 4 (`cargo run -p vudial-hw --example dial_ops`): dial 0 percent 0/50/100/0, backlight R/G/B/W/off, easing read + write-back all returned status OK. Easing defaults read: dial step 2, dial period 50, backlight step 5, backlight period 100; unchanged after write-back. Needle positions, backlight colours and easing visually confirmed by the operator. Not run on hardware: calibration (persistent), DIAL_POWER, SET_DIAL_PERC_MULTIPLE (needs > 1 dial).
- 2026-11-03, step 5 (`cargo run -p vudial-hw --example eink`): upload with 144x200 packing (25 bytes/column) accepted (status OK, 1.8 s), but the panel showed solid vertical lines on the left and diagonal dashes elsewhere: stride mismatch. Panel is landscape. Switched to 200x144 (18 bytes/column, 990-byte chunks); re-upload accepted (status OK, 1.8 s), visually confirmed by the operator: border, diagonal, top-left and bottom-right blocks correct.
- 2026-11-04, step 8 (`cargo run -p vudial-core --example face`): first geometry (pivot estimated from a photo) uploaded OK but 0 % and 100 % pointed outside the arc. Geometry replaced with values fitted from `References/blank.png`; re-upload OK; needle at 0/50/100 % (`--example needle`) visually confirmed on the arc ends and middle tick by the operator. Two runs of the face example timed out on the first command after open (`timed out waiting for hub response`); the by-id link was re-created at 18:46 between them. Not reproduced afterwards: probe 5/5, face 3/3 + 1 OK, needle 4/4 OK. Cause unknown.
- 2026-11-04, dial chain: only slot 0 online although 4 dials are chained. Rescan + map read at 0–5 s after rescan unchanged; map bytes only 00/01. Cause: dials 1–3 not provisioned. `--example provision` registered one dial per round (0.2 s settle: [0] → [0,1] → [0,1,2], then rescan timeout; 1 s settle: [0,1,2] → [0,1,2,3], then no change). Rescan takes 32 ms with 1 dial, 0.6 s with 4. UIDs: slot 1 `350025000650564139323920`, slot 2 `870059000650564139323920`, slot 3 `710069000650564139323920`; same build/FW/HW/protocol as dial 0.
- 2026-11-04, request spacing (raw serial, info requests to dials 1–3, 3 runs, lost = no reply in 1.5 s): UID→BUILD→FW→HW→PROTO with 0 ms gap: 9/45 lost (HW every time); 50/100/250/500 ms gap: 0/45 each; HW→FW→BUILD with 0 ms gap: 7/27 lost (BUILD). With `DEFAULT_REQUEST_GAP` = 100 ms: probe returns HW info for all 4 dials; needle 50 % and 0 % on dials 0–3 OK, 50 % visually confirmed by the operator.
- 2026-11-05, set-command gap (`cargo run -p vudial-hw --example gap_test -- ROUNDS 0`, 4 dials, 1.5 s timeout, 3 runs: 10, 20, 20 rounds): 0x03 per dial 0/200 lost, 0x13 per dial 0/200 lost, 0x04 for all dials 0/50 lost, interleaved 0x03+0x13 per dial 0/400 lost; average 16 ms per request for every command and dial. Needle and backlight changes visually confirmed by the operator. After limiting the gap (below): `gap_test -- 5 100` again 16 ms/request, 0/85 lost; probe returns info for all 4 dials. Note (2026-11-07, review R16): `GAP_MS` had no effect in `gap_test` (set commands are `gap_free`), so this "100" run used a 0 ms gap; the 0 ms results stand.
- 2026-11-05, step 9 (`vudiald --config` with a test config: cpu with thresholds at 500 ms, two file sources, ram, generated face on dial 3): all 4 dials discovered and configured, status file written; file value 20 → 85 reflected in status within 2 s; config edit reloaded only the changed dial; invalid TOML rejected with previous config kept; SIGHUP reload; SIGTERM parked all dials and wrote `connected = false`. First run found a reload loop (inotify access events from reading the config), fixed by ignoring access events. Re-run with a timed sequence (start, file values 20 → 85 and 60 → 10, backlight change via config edit, SIGTERM at 30 s): generated face on dial 3, threshold/base backlights, needle moves, reload colour change and shutdown to 0 %/off all visually confirmed by the operator.
- 2026-11-05, step 10 (vudiald running with the 4-dial test config, USB cable unplugged ~10 s and replugged): unplug gave an I/O error → session ended, `connected = false`; retries logged "no hub ... attached"; first open after replug timed out on rescan twice (initial + retry) → session ended; next attempt 2 s later connected, all 4 dials rediscovered and reconfigured. Face redraw, needles and backlights restored, visually confirmed by the operator. SIGTERM afterwards parked all dials.
- 2026-11-05, step 11 provisioning trigger (4 provisioned dials, no unprovisioned dial available): request file present before start deleted and logged, not run; request `id = 42` written while running: status `running` within 0.5 s, then `done`, `added = []`, 4 dials, request file deleted; `vudiald --provision` while the daemon ran: "Device or resource busy" with hint, exit 1; `--provision` with the daemon stopped: 4 online before, `added: 0`, exit 0. The dial-added path is tested only with the mock hub.
- 2026-11-05, step 11 TUI: list, editor (cpu/ram/gpu/temp sources, generated faces on all 4 dials), save + daemon reload confirmed working by the operator. On the following daemon restart: all 4 faces were redrawn (by design so far) and one dial's backlight was not set correctly (dial 3, the last face uploaded).
- 2026-11-05, e-ink then set (`cargo run -p vudial-hw --example eink_then_set`, dial 3, face upload then needle 80 % + backlight after a delay): 0 s: neither needle nor backlight executed although both replies were OK; 0.5, 1, 2, 3 s: executed, visually confirmed by the operator. W-only backlight `0,0,0,60` (2 s trial) did not light visibly; needle moved.
- 2026-11-05, face cache + hold-back (two daemon runs, empty cache first): run 1 drew all 4 faces, all backlights correct incl. dial 3; run 2 logged "face unchanged, not redrawn" for all 4, no redraw, needles and backlights restored at once. Visually confirmed by the operator.
- 2026-11-05, W backlight channel (TUI + daemon, operator varied `r,g,b,w`): the 4th value (W) made no visible difference in any combination, including W alone at 255 and W added to RGB. White and its brightness come from equal R, G, B only. Contradicts the step 4 note "backlight R/G/B/W ... visually confirmed" (2026-11-03), whose W value is not recorded. Hub replies to 0x13 are OK regardless; W is still sent as in the reference protocol.
- 2026-11-03, step 7 (`cargo run -p vudial-core --example sources`): all sources opened and sampled 5x at 1 s: cpu, ram, disk `/`, file, net eno1/wlan0 rx/tx, 18 hwmon temperatures (nvme x2, k10temp, asusec, spd5118 x2, amdgpu, mt7921_phy0), AMD Radeon 610M (card0) load/memory/temp, NVIDIA RTX 4090 (NVML) load/memory/temp. `asusec T_Sensor` reads 0 °C (likely no probe attached; unverified).
- 2026-11-06, step 12 install test: `cargo install --locked --path` for both binaries into `~/.cargo/bin`; udev rule already in `/etc/udev/rules.d/` (identical to `dist/`), ACL `user:andnyg:rw-` on `/dev/ttyUSB0`; unit installed to `~/.config/systemd/user/`, `enable --now`. Started with no config (config dir created, watched), 4 dials listed unconfigured; operator configured all 4 via TUI, each save applied only the changed dial. Timed sequence: `reload` (SIGHUP, "config reloaded"), `restart` (stop 0.14 s, 4 dials rediscovered in 1.3 s, all faces "unchanged, not redrawn"), `stop` (parked), `start` (restored, no redraw); `NRestarts=0`. Park, restore and no e-ink redraw visually confirmed by the operator. Service left enabled.
- 2026-11-06, provisioning with 2 new dials (31006D…, 200069…) added to the 4-dial chain while vudiald ran: the bus probe did not see them (unprovisioned). TUI provisioning request with all 6 attached: `added = [31006D…, 200069…]`, but the map stayed `1111`: the new dials took slots 1 and 2, and 350025… / 870059… were logged "configured but not on the bus". Operator observed two dials sharing config/address. Baseline probe (daemon stopped) then read the old UIDs on slots 1 and 2: UID reads on a shared slot differ between reads. Hub power cycle with all 6: map `1001` (3 probes). New dials disconnected, power cycle: still `1001`, so the old dials 1 and 2 had also lost their addresses, cause unknown. `vudiald --provision` with the original 4: added 350025…, 870059… on slots 1 and 2, map `1111`. Power cycle with the 4: map `1111` with the same UIDs (2 probes): provisioning persists. New dials added one at a time at the end of the chain, `--provision` after each: 31006D… on slot 4, then 200069… on slot 5, map `111111`, 2 probes each stable, old slots unchanged. vudiald with 6 dials: all discovered, no errors; faces on the original 4 confirmed correct by the operator.
- 2026-11-06, step 13 interval test (`cargo run -p vudial-hw --example interval_test`, 6 dials, vudiald stopped): per interval 10 s of 0x03 (triangle 10–90 %) + 0x13 (R/G/B) to every dial, gap-free, map read every 5 s. Pass time (12 commands) min/avg/max: 1000 ms 183/197/288, 500 ms 179/186/195, 250 ms 180/189/288 (1 overrun), 100 ms and 50 ms 184/194/288 (every pass overran, saturated at ~5 passes/s). 0 of 2072 replies lost, 0 errors; map read avg 135 ms, always 6 online. Hold after each segment (50 %, white) and 0x04 to all 6 dials (25/75/0 %) visually confirmed by the operator, as was synchronous needle movement in all segments. Decision: `DEFAULT_MIN_INTERVAL_MS` 500 → 250.
- 2026-11-06, step 13 info-request gap (`cargo run -p vudial-hw --example info_gap_test -- 10`, 6 dials, vudiald stopped): baseline with 100 ms gap, then per gap 10 rounds of UID→BUILD→FW→HW→PROTO→EASING to every dial, each reply compared with the baseline. 0 ms: 301 ok, 59 lost (d0 4, d1–d5 6–14 each; by request HW 31, UID 21, EASING 7), 0 mismatch. 10/20/30/40/50 ms: 360 ok each, 0 lost, 0 mismatch. Reply times excl. gap: d0 ~8–24 ms, d1–d5 avg ~180–190 ms (UID ~8–16 ms). Decision: `DEFAULT_REQUEST_GAP` 100 → 20 ms.
- 2026-11-06, lost set command at shutdown: on `systemctl --user stop` before the info-gap test, "dial 0: backlight off: timed out waiting for hub response"; the needle parked, the backlight stayed white (operator observation). Shutdown had no retry. Fixed: shutdown retries (`PARK_ATTEMPTS`).
- 2026-11-06, step 13 e-ink gap (`cargo run -p vudial-hw --example eink_gap_test -- 5 10`, dial 5, vudiald stopped): orientation pattern + N bars for trial N, one upload per (request gap, chunk delay): 20/200 ok 1.73 s, 20/100 ok 1.34 s, 20/50 ok 1.15 s, 20/0 ok 1.02 s, 0/200 ok 1.68 s, 0/100 ok 1.29 s, 0/50 ok 1.10 s, 0/0 timed out (2.43 s, early in the upload). Trials 1–7 visually correct (border, diagonal, blocks, bar count); trial 8: panel unchanged (7 bars stayed), so the lost request stopped the upload before SHOW_IMG. Confirmed by the operator. Face restored by deleting the dial's face-cache line and restarting vudiald. First stop with the shutdown retry code: all parked, no retries needed. Decision: `DEFAULT_CHUNK_DELAY` 200 → 50 ms, e-ink stays out of `gap_free`.
- 2026-11-06, reply matching (`transact` skips replies with another command code), examples built with the change, vudiald stopped: `probe` 6 dials OK; `info_gap_test 1 20` 36/36 ok; `gap_test 2 0` 0/50 lost; `eink_gap_test 5 5 1` upload ok (1.73 s), 1-bar pattern visually confirmed; `vudiald --provision` added 0, exit 0. Dial 5 face restored ("face redrawn (1.2 s)"), all dials normal (operator).
- 2026-11-07, C3 easing echo (`cargo run -p vudial-hw --example dial_ops`, 6 dials, vudiald stopped, reply matching active): per dial percent 0/50/100/0, backlight R/G/B/W/off, easing read + write-back (0x14–0x17) + read: all OK, 24/24 easing writes matched; easing unchanged (2, 50, 5, 100) on all 6; 0x04 50 % on all OK. Operator: dial 0 (first dial after port open + rescan) did not follow its sweep: needle started toward 50 %, reached neither 50 nor 100 %, returned to 0, although all 4 replies were OK (commands acknowledged but not executed, seen once). Dials 1–5 swept as expected; backlights as expected; 0x04 50 % moved all dials together.
- 2026-11-07, C4 DIAL_POWER (`cargo run -p vudial-hw --example power_test`, 6 dials): 50 % green → power off (OK) → map [0–5] → power on (OK) → map without rescan [0–5] → 80 % blue all OK → rescan OK, map [0–5] → 20 % red all OK → park OK. Map reads after power off/on and the rescan took ~1 s each (normal ~135 ms). Operator: needles as expected in every phase, no rescan needed after power-on; no backlight colour visible in any phase (single channel at 60, see below).
- 2026-11-07, C5 e-ink settle sweep (`cargo run -p vudial-hw --example eink_settle_sweep -- 5`, settle 0, delays 0/0.1/0.2/0.3/0.4/0.5 s, sparse then dense image): 12/12 uploads OK (1.2 s); needle and backlight replies OK except trial 4 (sparse, 0.3 s): backlight timed out (2 s). Operator: yellow, cyan, magenta seen; red, green, blue never seen (single channel at 60), so delays 0–0.2 s cannot be judged from the backlight. Needle and bar count per trial not recorded. Dial 5 face restored by vudiald ("face redrawn (1.2 s)").
- 2026-11-07, backlight visibility (C4/C5 observations vs. `dial_ops`): single channel at 60 (r, g or b) not visible on any dial; single channel at 255 visible; two channels at 60 (yellow, cyan, magenta) visible. Contradicts the 2026-11-05 `eink_then_set` entry (green 0.5 s, blue 1 s at 60 recorded as visually confirmed); cause unknown.
- 2026-11-07, test A post-rescan drops (`cargo run -p vudial-hw --example rescan_settle -- 0`, dial 0, vudiald stopped): 3 rounds × 5 trials of needle sweep 0/50/100/0 (a: port reopened, b: rescan + sweep at once, c: rescan + 1 s, d: rescan + 3 s, e: control): 60/60 replies OK, all 15 sweeps executed (operator). Rescan 1042–1043 ms each with 6 dials (4 dials: 0.6 s, 2026-11-04). The C3 drop did not reproduce.
- 2026-11-07, test B backlight levels (`cargo run -p vudial-hw --example backlight_levels -- 1`, dial 1, needle at 10 % per step as marker): red, green, blue each at 20/40/60/80/120/160/255: 21/21 OK; light visible at every level incl. 20 for all three colours (operator). Contradicts the C4/C5 observation (single channel at 60 not seen on any dial); cause unknown.
- 2026-11-07, test C e-ink settle sweep, repeat with visible colours (`eink_settle_sweep -- 5`, delays 0/0.1/0.2/0.3/0.4/0.5 s → yellow/cyan/magenta/white/orange/purple, sparse then dense): 12/12 uploads OK, 24/24 set replies OK, no timeouts. Operator: needle and colour first appeared at trial 4 (sparse, 0.3 s); trials 1–3 (0–0.2 s) not executed although acknowledged; cyan (0.1 s) and orange (0.4 s, 255,128,0) never seen. Dense half per trial not recorded (too many simultaneous observations). `DEFAULT_EINK_SETTLE` (1 s) unchanged. Dial 5 face restored by vudiald.
- 2026-11-07, test 3 e-ink settle, dense image, needle only (`cargo run -p vudial-hw --example eink_settle_needle -- 5`, black image with N white bars, delays 0/0.2/0.25/0.3/0.35/0.5 s, no backlight): 6/6 uploads (1.1 s) and needle replies OK. Operator: needle stayed at 0 % in trials 1–2 (0, 0.2 s), moved to 80 % in trials 3–6 (0.25–0.5 s). Bar updates not reported. Dense image settles between 0.2 and 0.25 s. Dial 5 face restored by vudiald, confirmed normal.
- 2026-11-07, step 15 (`cargo run -p vudial-core --example sources`, read-only, no dials): all new sources opened and sampled 5x at 1 s: swap, pressure cpu some / memory some+full / io some+full, diskio nvme0n1 + nvme1n1 read/write/busy, hwmon power `amdgpu PPT`, voltage `amdgpu vddgfx`/`vddnb`, gpu amd power, gpu nvidia power (~45 W) and fan (0 %). Not present on this machine: hwmon fan and current channels, amdgpu `fan1_input` (APU; open fails as expected). `amdgpu PPT` reads 33000 µW raw (0.03 W), implausibly low for an APU package; cause unknown. diskio read 0 throughout (disks idle); non-zero rates not observed on hardware, only in unit tests.
- 2026-11-07, step 16 zone test (scratchpad `zone_test.py`, dial 0, file source, base blue, `{below 20, green, fade 20}`, `{above 80, red, fade 20}`, 10 s lead-in, 6 s per value): values 50/0/10/20/50/80/90/100/120 gave blue/green/teal/blue/blue/blue/purple/red/red, all visually confirmed by the operator. The config reloaded twice with only dial 0 re-applied and no errors; the original config was restored (identical to the backup). Instant vs. gradual colour change: not reported.
- 2026-11-07, step 17 swap test (operator in vudial-tui, `w` on RAM USE (dial 4) and GPU MEM (dial 5), confirmed): configs exchanged in the config file; vudiald reloaded only dials 4 and 5, faces redrawn (1.2 s each), no errors; result confirmed by the operator. The TUI save also rewrote CPU TEMP's `thresholds` as the equivalent `zones` (migration).
- 2026-11-14, orange vs. yellow (`cargo run -p vudial-hw --example orange_sweep -- 0`, dial 0, vudiald stopped, 10 s lead-in, white 2 s before each step, needle = step × 10 %, 4 s per colour): step 1 yellow 255,255,0, steps 2–7 orange 255,G,0 with G = 128/96/64/48/32/16; 7/7 steps sent without error. Operator: steps 5–7 (G ≤ 48) clearly orange; 255,128,0 (old preset) looked almost identical to yellow. Orange preset changed to 255,32,0 (step 6). Existing configs keep their stored r,g,b.

## Open questions
- Bus budget: vudiald logs a warning (once per session, again only when it changes; "bus budget OK again" when the load drops back, step 24) on config apply when the summed load `Σ 32 ms / interval` over the configured on-bus dials exceeds 100% (`daemon::bus_load`, added 2026-11-07); not enforced, status file unchanged. 32 ms = needle + backlight at ~16 ms each (judgement from the 2026-11-06 measurement). Cause of the occasional +100 ms pass (288 ms) unverified, likely the map read's 100 ms gap.
- Request gap: info requests verified (0 ms drops, 10–50 ms loss-free, default 20 ms, 2026-11-06). E-ink upload (2026-11-06, one upload per setting): 0 ms gap works with a chunk delay >= 50 ms; 0 ms gap + 0 ms delay lost a request; e-ink keeps the 20 ms gap, chunk delay 50 ms. Each setting tested once only. Set commands (0x03, 0x13, 0x04) need no gap; `hub::gap_free` unchanged.
- Reply matching by command code cannot separate a late reply from a reply to the same command (e.g. two UID reads in a row); the hub has no sequence numbers. Not observed (0 mismatches in 2160 info requests incl. 59 losses at 0 ms).
- Calibration (0x05/0x06): not tested on hardware by decision (2026-11-07): persistent on the dial, no read-back, factory values unknown. Removed from the TUI; vudiald still sends a value set by hand in the config.
- E-ink hold-back: settle time after SHOW_IMG is above 0.2 s and at most 0.3 s: sparse image 0.2–0.3 s (test C), dense image 0.2–0.25 s (test 3), one trial per delay; no clear dependence on image content. `DEFAULT_EINK_SETTLE` (1 s) unchanged. A backlight command timed out 0.3 s after SHOW_IMG once (first sweep, sparse), cause unknown. Orange (255,128,0) at 0.4 s not seen in either half: not executed or not distinguishable, unknown.
- Commands acknowledged but not executed right after port open + rescan: dial 0, once (2026-11-07, `dial_ops`); not reproduced in test A (0 of 15 sweeps after reopen/rescan). Cause unknown. vudiald's 30 s resend corrects a dropped needle/backlight.
- Backlight visibility contradiction: single channel at 60 not seen in C4 (all dials) and the first C5 sweep (dial 5); visible from 20 on dial 1 in test B. Cause unknown (dial difference, operator attention on needles, or an untested condition).
- Provisioning via the TUI request with 2 unprovisioned dials attached gave address collisions; `--provision` with one unprovisioned dial attached worked twice (2026-11-06). The TUI request with a single new dial is untested.

### Closed (2026-11-07)
- Hub address-slot limit: verified up to 6 dials (all owned); device map reports 100 slots; real limit not testable with current hardware.
- Two-new-dial provisioning collision: cause not investigated; unsupported, provision one new dial at a time (documented in README.md).
- Intermittent timeout on first command after open: handled by the reconnect loop; settle time not measured.
- Lost set command (0x13 at shutdown, 2026-11-06): mitigated by `PARK_ATTEMPTS` and the 30 s resend; monitor.
- License: GPL-3.0-or-later.
- Easing writes (0x14–0x17) with reply matching: 24/24 OK on 6 dials (2026-11-07).
- DIAL_POWER (0x0A): off/on returns OK, needles respond after power-on without a rescan (2026-11-07). Visible effect of power off not determined (colours were below visibility).

## Code review (2026-11-07)

Step 19, `code-review` skill at level high. Requested scope: `crates/`. Scope actually reviewed: `git diff origin/main...HEAD -- crates/` (14 unpushed commits, 24 files); code unchanged since `origin/main` was not reviewed. Read-only; no fixes applied yet. Fix steps are in Project execution steps (20–29).

| # | Where | Finding | Fix |
|---|---|---|---|
| R1 | `vudial-core/src/source/diskio.rs:44`, `net.rs` (same pattern) | `new()` stores a baseline sample and both callers sample again immediately, so the first value is a rate over microseconds (busy clamps to 100 %, read/write spikes or 0). Contradicts the help text "No value on the first sample". | **Fixed 2026-11-07 (step 20).** `new()` checks the file is readable without storing the baseline; first `sample()` returns `None`. Same for `net`. Regression test: open + immediate sample → `None`. |
| R2 | `vudial-tui/src/app.rs:529` | After a zone is applied the message says "Esc back to the dial, Enter there saves", but the cursor is still on the Zones row and Enter reopens the zone list: following the message loops. | **Fixed 2026-11-07 (step 21).** On leaving the zone list move the cursor to the next visible field; message "Enter saves the dial". Test: add zone, Esc, Enter → saved. |
| R3 | `vudial-tui/src/app.rs:389` | `swap_mark` is not cleared or revalidated when the marked dial's config is removed (`x`, `r`, external edit): the prompt can say "Swap" while a move happens, or report a swap that changed nothing. | **Fixed 2026-11-07 (step 22).** Clear the mark on `x` and `r`; on the second `w`, check the marked UID still has a config (else clear and report). Tests for both paths. |
| R4 | `vudial-core/src/source/system.rs:89` | Swap returns `None` while total swap is 0; after `swapoff` the dial keeps its last needle and colour and the status shows no error. | **Fixed 2026-11-07 (step 23).** Return an error "no swap configured" so the status shows it; update the help text. Test with total 0. |
| R5 | `vudiald/src/daemon.rs:234` | The bus-budget warning is printed on every config apply, including each reload and rediscovery (pre-existing behaviour). | **Fixed 2026-11-07 (step 24).** Log only when the computed load changes (keep last value in the session). Test: two applies with the same load → one warning. |
| R6 | `vudial-tui/src/app.rs:656` | `BUS_MS_PER_UPDATE = 32.0` hand-copies `daemon::BUS_TIME_PER_DIAL`. | **Fixed 2026-11-07 (step 25).** Move `BUS_TIME_PER_DIAL` and `bus_load` to `vudial-core`; use them in vudiald and the TUI. |
| R7 | `vudial-tui/src/ui.rs:171` | The zone-list swatch always emits 24-bit colour; the colour strip is gated on `truecolor()`. | **Fixed 2026-11-07 (step 26).** Show the swatch only when `truecolor()`; otherwise leave the column empty. |
| R8 | `vudial-tui/src/form.rs:261` | Enum ↔ string mappings (PressureResource, PressureScope, DiskIoMetric, GpuMetric, GpuVendor, NetDirection) are hand-written in 4+ places; `_ =>` fallbacks in `to_source` silently pick a default. | **Fixed 2026-11-07 (step 27)** as `name()` / `NAMES` / `ALL` / `FromStr` (macro `option_names!` in config.rs, test against serde). Also fixed: `describe` lowercased the interface name. Planned: one `as_str()` / `FromStr` per enum in vudial-core (names matching serde); use them in the TUI and `describe`; unknown strings become errors. |
| R9 | `vudial-tui/src/form.rs:197` | `Suggestions::from_system` walks `/sys/class/hwmon` once per channel (5×). | **Fixed 2026-11-07 (step 28).** One pass collecting all channels per chip (`hwmon::all_sensors`), split by channel. Sensor lists on this machine unchanged (16 temp, 1 power, 2 voltage). |

### Step 29 review (2026-11-07)

`code-review` skill, level high, read-only. Target A: full current content of the 29 files under `crates/` not changed in the step 19 range (`95f943b~14..95f943b`). Target B: diff `12bfcc2..HEAD` (fix commits for R1–R9). All findings checked against the code by the main session. Fix steps 30–39 (target B first).

| # | Where | Finding | Fix |
|---|---|---|---|
| R10 | `vudial-tui/src/app.rs:406, 642` | R3 incomplete: only the marked dial is checked on disk; whether the second dial has a config comes from the in-memory config, so prompt and message can say swap while a move happens (or the reverse). | **Fixed 2026-11-07 (step 30).** Second `w` loads the disk config once; prompt and result message use it. Test with the second dial's config removed / added on disk. |
| R11 | `vudiald/src/daemon.rs:424, 431, 740`, `vudial-core/src/error.rs:46` | Source errors shown as "source: source: …" (daemon adds the prefix that `Error::Source` already writes). | **Fixed 2026-11-07 (step 31).** Daemon uses `e.to_string()`. Test: single prefix. |
| R12 | `vudial-core/src/source/hwmon.rs:136` | R9 regression: `sensors(sys, channel)` scans all 5 channels and filters (~5× sysfs reads on open and re-resolve). | **Fixed 2026-11-07 (step 32).** `scan(sys, channels)`; `sensors` scans one channel, `all_sensors` all five in one pass. |
| R13 | `vudial-tui/src/form.rs:477` | R8 incomplete: source kind names hand-written in several places; window options copy `PRESSURE_WINDOWS`. | **Fixed 2026-11-07 (step 33).** `SOURCE_KINDS` in core (tested against serde); TUI kind list, `to_source`, `describe` use it; window options from `PRESSURE_WINDOWS`. |
| R14 | `vudial-tui/src/app.rs:418` | A config parse error makes the swap check report "has no config any more". | **Fixed 2026-11-07 (step 30).** Report the load error. Test with a broken config file. |
| R15 | `vudial-core/src/source/file.rs:86` | FIFO read loop has no per-sample bound: a writer keeping the FIFO full stalls the daemon loop and grows the buffer without limit. | **Fixed 2026-11-07 (step 35).** At most 64 KiB per sample; the rest is read on the next sample. Test with a FIFO filled beyond the cap. |
| R16 | `vudial-hw/examples/gap_test.rs:88` | `GAP_MS` has no effect: all commands used are `gap_free`. The 2026-11-05 "gap_test -- 5 100" result ran with 0 ms gap. | **Fixed 2026-11-07 (step 36).** Example sleeps the gap itself; note added to the 2026-11-05 test-log entry. |
| R17 | `vudial-hw/src/transport.rs:45` | An undecodable reply line fails the request before its command code is checked, so a corrupted late reply to another command aborts the current request. Not seen on hardware. | **Fixed 2026-11-07 (step 37).** Skip undecodable lines until the timeout. Mock test: garbled line then valid reply → Ok. |
| R18 | `vudial-hw/src/hub.rs:373` | Easing read accepts 17–19 data bytes (remainder of `as_chunks` ignored). | **Fixed 2026-11-07 (step 38).** Require exactly 16 bytes. Mock test with 18 bytes → Malformed. |
| R19 | `vudial-hw/examples/dial_ops.rs:86`, `eink_then_set.rs:25` | "white" backlight uses only W, which has no visible effect. | **Fixed 2026-11-07 (step 39).** Use 255,255,255,0. |

## Project execution steps

All project execution steps are logged here. Once done, they are removed from the list.
