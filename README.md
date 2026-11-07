# VUDialLinux

A native Linux daemon and TUI for the VU dial hub (FTDI USB serial, 0403:6015). There is no network listener and no IPC socket.

- `vudiald`: owns the serial port, drives the dials from the config, writes a status file.
- `vudial-tui`: shows the status and edits the config. It never opens the serial port.

## Requirements

- Linux with systemd and udev.
- Rust toolchain (edition 2024) with `cargo`.
- Optional: NVIDIA driver (NVML) for `gpu` sources with `vendor = "nvidia"`.

## Install

### 1. Binaries

From the repository root:

```sh
cargo install --locked --path crates/vudiald
cargo install --locked --path crates/vudial-tui
```

Binaries go to `$HOME/.cargo/bin` by default (or `$CARGO_HOME/bin` / `--root`). The systemd unit expects `~/.cargo/bin/vudiald`. Adjust `ExecStart=` if installed elsewhere.

### 2. Serial port access (udev)

`dist/70-vudial.rules` grants the active local session access to the hub (`uaccess`). The rule matches every FTDI 0403:6015 device, not only the hub.

```sh
sudo install -m 0644 dist/70-vudial.rules /etc/udev/rules.d/
sudo udevadm control --reload
sudo udevadm trigger --subsystem-match=tty
```

`--reload` affects new events only. `trigger` (or replugging the hub) applies the rule to an already attached hub. Check with `getfacl /dev/ttyUSB0` (the path may differ; see `ls -l /dev/serial/by-id/`).

### 3. Daemon (systemd user service)

```sh
install -Dm 0644 dist/vudiald.service ~/.config/systemd/user/vudiald.service
systemctl --user daemon-reload
systemctl --user enable --now vudiald
```

- Logs: `journalctl --user -u vudiald -f`
- Reload config: `systemctl --user reload vudiald` (SIGHUP). Config edits are also picked up automatically.
- Stop: `systemctl --user stop vudiald`. All dials are parked (needle 0 %, backlight off).
- The service restarts after a failure (non-zero exit, e.g. an invalid config at startup) after 2 s.

### 4. Configure

```sh
vudial-tui
```

The start screen lists every dial on the hub by bus position and hardware UID, with its name, data source, needle position, current value and any error. Configs are stored per UID, so a dial keeps its settings when the chain is re-cabled; dials that are configured but not connected are listed as offline.

![Dial list in vudial-tui](Images/TUI_Home.png)

Each dial is configured on its own. The **source** is what the needle shows: CPU, RAM, swap, pressure stall, disk space and disk I/O, network throughput, hwmon temperature, fan, power, voltage and current sensors, NVIDIA or AMD GPU load, memory, temperature, power and fan, or a number read from a file or FIFO written by your own script. The **interval** sets how often the source is sampled, and **range min/max** map the source's value to 0–100 % on the needle. The e-ink **face** can be generated (label, unit and a scale drawn from the range) or an image of your own. **Easing** smooths needle and backlight movement on the dial itself (presets on ←/→).

The **backlight** has a base colour plus optional **colour zones**: a zone recolours the dial above and/or below a value, either switching at the boundary or fading in over a given width. Zones can be combined, for example green fading to the base colour from 0 to 20 and red fading in from 80 to 100, so only unusual values colour the dial. While editing, the footer shows the live source value, the resulting colour and a colour strip across the range. Every field has a help line explaining its format with an example.

![Dial editor with colour zones in vudial-tui](Images/TUI_Config.png)

Keys: Enter edit dial, `w` swap config between two dials (press on the first, then on the second; to an unconfigured dial the config moves), `x` remove dial config, `s` daemon settings, `p` provision new dials, `r` reload, `q` quit. Saved changes are applied by the running daemon.

New, unprovisioned dials are registered only on request: `p` in the TUI while the daemon runs, or `vudiald --provision` while the daemon is stopped. Connect and provision one new dial at a time: with two new dials attached, one request assigned them addresses already in use by existing dials (observed). If dials collide, disconnect the new ones and provision again with only the previous chain attached. The vendor FAQ (https://vudials.com/) gives the same procedure for dials showing the same data.

## Upgrade

From the repository root:

```sh
git pull
cargo install --locked --path crates/vudiald
cargo install --locked --path crates/vudial-tui
systemctl --user restart vudiald
```

- The running daemon keeps the old binary until restarted. The restart parks the dials briefly; faces are not redrawn unless their content changed (face cache).
- Restart `vudial-tui` if it is open.
- If `dist/vudiald.service` changed: repeat the `install` step from section 3, then `systemctl --user daemon-reload` before the restart.
- If `dist/70-vudial.rules` changed: repeat section 2.
- Check `journalctl --user -u vudiald -n 50` afterwards. Unknown config keys are errors: if the new version rejects the config, the daemon exits and is restarted every 2 s until the config is fixed.

## Files

| Path | Content |
|---|---|
| `$XDG_CONFIG_HOME/vudial/config.toml` (fallback `~/.config/vudial/config.toml`) | Config (TOML). Missing file = no dials configured. |
| `$XDG_RUNTIME_DIR/vudial/status` | Live status written by vudiald. |
| `$XDG_RUNTIME_DIR/vudial/provision` | Provisioning request (written by the TUI, deleted by vudiald). |
| `$XDG_STATE_HOME/vudial/faces` (fallback `~/.local/state/vudial/faces`) | Face cache. Delete it to force a face redraw on the next start. |

## Uninstall

```sh
systemctl --user disable --now vudiald
rm ~/.config/systemd/user/vudiald.service
systemctl --user daemon-reload
sudo rm /etc/udev/rules.d/70-vudial.rules
sudo udevadm control --reload
cargo uninstall vudiald
cargo uninstall vudial-tui
```

Config and face cache are left in place: `~/.config/vudial/`, `~/.local/state/vudial/`.

## License and origin

Licensed under the GNU General Public License v3.0 or later. See `LICENSE`.

The hub protocol is reimplemented from the behaviour of [SasaKaranovic/VU-Server](https://github.com/SasaKaranovic/VU-Server); no code is copied from it. This project was made with AI assistance (Claude Code).
