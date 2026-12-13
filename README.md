# flipper-pc-monitor-backend
Backend for flipper-pc-monitor written in Rust

**[This backend is for PC Monitor app](https://github.com/TheSainEyereg/flipper-pc-monitor)**  
Sends CPU, RAM, GPU/VRAM and network (download/upload) usage, plus CPU and GPU temperature.

Temperature sources:
- CPU: system sensors on Linux/macOS; on Windows the ACPI thermal zone counter (no admin needed, but it is a motherboard sensor and may react slowly)
- GPU: `nvidia-smi`, `amdgpu` hwmon on Linux, and the driver query Task Manager uses on Windows (usually discrete GPUs only)

GPU info is supported on:
- **Nvidia** (Windows and Linux) via `nvidia-smi`, which ships with the driver
- **Any GPU on Windows 10/11** (AMD, Intel, Nvidia) via the same performance counters Task Manager uses
- **AMD on Linux** via the `amdgpu` kernel driver (`/sys/class/drm/card*/device`)

macOS and Intel GPUs on Linux are not supported yet.

To check what will be sent without a Flipper, run with `--dry-run`:
```
flipper-pc-monitor-backend --dry-run
```

### ⚠️ For Linux users:
If you receive the `Failed to connect to Flipper: Service discovery timed out`, then you need manually run `bluetoothctl` and pair your flipper to your PC.
1. Run `bluetoothctl`
2. Enable scanning: `scan on`
3. Pair to device starting with `PC Mon`: `pair <MAC address>`
4. Enter pin code that was shown on the Flipper

## Screenshots
![app](.github/screenshots/app.png)
