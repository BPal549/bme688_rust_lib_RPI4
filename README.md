# BME688 Web Monitor on Raspberry Pi

A Rust program for the Raspberry Pi that reads temperature, humidity and pressure from a Bosch BME688 sensor over SPI and shows live graphs in the browser.

## Requirements

**Hardware**
- Raspberry Pi with 64-bit Raspberry Pi OS (aarch64)
- BME688 sensor connected via SPI0, chip select CE0:

  | Sensor     | Pi pin            |
  |------------|-------------------|
  | VCC        | 1 (3.3 V)         |
  | GND        | 6                 |
  | SDI (MOSI) | 19 (GPIO 10)      |
  | SDO (MISO) | 21 (GPIO 9)       |
  | SCK        | 23 (GPIO 11)      |
  | CS         | 24 (CE0, GPIO 8)  |

**On the Pi**
- SPI enabled: `sudo raspi-config` → Interface Options → SPI → Enable
- User in the `spi` group: `sudo usermod -aG spi $USER` (log in again afterwards)
- SSH enabled

**On the PC (Linux)**
- Rust 1.85 or newer (the project uses edition 2024)
- The aarch64 Rust target, cross linker and `sshpass`:
  ```bash
  rustup target add aarch64-unknown-linux-gnu
  sudo apt install gcc-aarch64-linux-gnu sshpass
  ```

## Usage

Build on the PC:
```bash
cargo build --target aarch64-unknown-linux-gnu
```

Copy the binary to the Pi and run it there:
```bash
sshpass -p '<password>' scp ./target/aarch64-unknown-linux-gnu/debug/pi_project <user>@<pi_ip>:~/
sshpass -p '<password>' ssh -t <user>@<pi_ip> './pi_project'
```

If an old instance is still running on the Pi, the copy fails; stop it first:
```bash
sshpass -p '<password>' ssh <user>@<pi_ip> 'pkill -x pi_project'
```

Then open `http://<pi_ip>:3000/` in a browser.

| URL       | Content                                          |
|-----------|--------------------------------------------------|
| `/`       | Live graphs, updated every second                |
| `/raw`    | Latest reading as plain text                     |
| `/charts` | The graphs as SVG (requested by the main page)   |
| `/test`   | Simple text to check that the server is running  |

The main page loads htmx from `unpkg.com`, so the browser needs internet access.

## Project structure

```
.cargo/config.toml    cross linker for aarch64
src/main.rs           entry point, starts the web server
src/build_app.rs      web server (axum), main page and SVG graphs
src/sensor_lib.rs     BME688 SPI driver and background measurement thread
```
