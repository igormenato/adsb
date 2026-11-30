# trck

`trck` reads each position readsb accepts on `--net-json-port` and writes one UART frame. It does not open an RTL-SDR. The 34-byte `TRCK` layout is in [ESP32 satellite telemetry](docs/esp32-alert.md). Every flag is in `trck --help`.

## Hardware

Wire 3.3 V UART with a common ground. Do not use a 5 V adapter. Leave the serial login shell off so the console does not share `/dev/serial0`.

| Pi | ESP32-S3 |
| --- | --- |
| GPIO 14 (pin 8) TX | GPIO 11 RX |
| GPIO 15 (pin 10) RX | GPIO 10 TX |
| GND (pin 6) | GND |

readsb owns the dongle. Example:

```
readsb --device-type rtlsdr --gain auto --net --net-json-port 30005
./trck --hex 127.0.0.1:30005
```

`30005` is an example. Pass the same host and port readsb is listening on. `--hex -` reads JSON lines from stdin. `--uart -` writes frames to stdout.

## Build

Install musl-tools, then on an aarch64 host:

```
cargo build --release --locked --target aarch64-unknown-linux-musl
```

Copy `target/aarch64-unknown-linux-musl/release/trck`. The static musl binary runs on the Zero 2 W and the Pi 3B with 64-bit Pi OS Lite. The release asset is `trck-aarch64`. On x86, use `cross` or a similar toolchain.

## Update

```
sudo trck update
```

Needs `curl` (`sudo apt install curl` on Raspberry Pi OS Lite if it is missing). Downloads `trck-aarch64` from the latest GitHub release of [igormenato/adsb](https://github.com/igormenato/adsb) when that tag is newer than this binary. When `/etc/systemd/system/trck.service` exists, it replaces `/usr/local/bin/trck` (needs root) and runs `systemctl try-restart trck`, so a service stopped for `--check` stays stopped. Without the service it replaces this binary. Success exits 0. `trck update --version 0.3.2` installs that tag, including a downgrade. The file must match the listed size and start with an ELF header. When GitHub sends an asset `digest`, `sha256sum` checks it.

## Autostart

On the Pi, as root:

```
sudo ./trck install-service
```

Writes `/etc/systemd/system/trck.service`, replaces `/usr/local/bin/trck` (temp file + rename), creates `/var/lib/trck` for `aircraft.csv`, then `systemctl daemon-reload` and `systemctl enable --now trck`. `ExecStart` is `/usr/local/bin/trck --allow-power-commands --hex 127.0.0.1:30005` with `After=`/`Wants=readsb.service`. This command does not install readsb; run it yourself (for example `readsb --device-type rtlsdr --gain auto --net --net-json-port 30005`). `sudo ./trck install-service --hex ADDR` uses that feed instead. To change other flags, `sudo systemctl edit trck` (clear `ExecStart=` then set a new one); that drop-in survives reinstall. The unit runs as root (`Restart=always`, `RestartSec=1`, `StartLimitIntervalSec=0`, `ProtectHome=yes`, `PrivateTmp=yes`, no `ProtectSystem`) so UART reboot/shutdown work. `sudo trck update` replaces `/usr/local/bin/trck` and restarts the service if it is running. Logs:

```
journalctl -u trck -f
```

## Run on the Pi

```
./trck doctor
```

The command prints one line per host check and exits non-zero if a required check fails. It does not send UART frames.

```
./trck --hex 127.0.0.1:30005
```

`--uart -` writes frames to stdout. `--table` defaults to `aircraft.csv`. `--allow-power-commands` lets a UART `REBOOT` or `SHUTDOWN` run `systemctl reboot` or `systemctl poweroff`.

```
./trck --check
```

Known frames repeat every second. Use this to prove the UART without readsb.

## ESP32

```
pio run -d esp32/pio -t upload
```

Board id is `esp32-s3-devkitc-1`. Arduino IDE settings, Serial words, and firmware trees are in [ESP32-S3 UART ingest](esp32/README.md).

```
make -C esp32/host test
```

## Test

```
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

## Release

A push to `main` opens or updates a release PR. Merging that PR tags `v` plus the crate version and attaches `trck-aarch64`. Do not push tags by hand.
