use crate::helpers::{avg_vecu32, nvd_r2u64, pack_speed, pop_3u8, NET_SPEED_UNAVAILABLE};
use crate::temperature::{pack_temp, CpuTemp};
use serde::Serialize;
use std::time::Instant;
use sysinfo::{MemoryRefreshKind, Networks};
use tokio::io::AsyncReadExt;

/*
typedef struct {
    uint8_t cpu_usage;
    uint16_t ram_max;
    uint8_t ram_usage;
    char ram_unit[3];
    uint8_t cpu_temp; // °C, 0 = not available
    uint8_t gpu_usage;
    uint16_t vram_max;
    uint8_t vram_usage;
    char vram_unit[3];
    uint8_t gpu_temp; // °C, 0 = not available
    uint16_t net_rx; // packed speed, see helpers::pack_speed
    uint16_t net_tx; // packed speed, see helpers::pack_speed
} DataStruct;

Total size is 20 bytes, which is exactly what fits into one BLE packet
with the default ATT MTU (23 - 3 bytes of header), so the packet never has
to be split. New fields are only ever appended at the end, so older
Flipper apps can still recognise the first 16 bytes.

Temperatures live in the last byte of the old 4-byte unit strings. Units are
at most 2 letters ("GB"), so that byte used to be always 0: old Flipper apps
still read the unit correctly, and 0 from old backends means "no data".
*/

#[derive(Serialize, Debug, Clone)]
pub struct SystemInfo {
    pub cpu_usage: u8,
    pub ram_max: u16,
    pub ram_usage: u8,
    pub ram_unit: [u8; 3],
    pub cpu_temp: u8,
    pub gpu_usage: u8,
    pub vram_max: u16,
    pub vram_usage: u8,
    pub vram_unit: [u8; 3],
    pub gpu_temp: u8,
    pub net_rx: u16,
    pub net_tx: u16,
}

/// Remembers the network counters between two packets so we can turn
/// "bytes since last refresh" into "bytes per second".
pub struct NetworkState {
    networks: Networks,
    last_refresh: Instant,
}

impl NetworkState {
    pub fn new() -> Self {
        NetworkState {
            networks: Networks::new_with_refreshed_list(),
            last_refresh: Instant::now(),
        }
    }

    /// Loopback and other purely local adapters would count traffic twice
    /// (or count traffic that never leaves the PC), so skip them.
    fn is_ignored(name: &str) -> bool {
        let n = name.to_lowercase();
        n == "lo" || n.starts_with("lo0") || n.contains("loopback")
    }

    /// Returns (download, upload) in bytes per second, summed over all
    /// real network interfaces.
    pub fn get_speed(&mut self) -> Option<(f64, f64)> {
        // `refresh_list` also picks up adapters that appeared since start
        // (VPN, USB tethering, Wi-Fi reconnect...)
        self.networks.refresh_list();
        let elapsed = self.last_refresh.elapsed().as_secs_f64();
        self.last_refresh = Instant::now();

        if self.networks.iter().next().is_none() || elapsed <= 0.0 {
            return None;
        }

        let (mut rx, mut tx) = (0u64, 0u64);
        for (name, data) in self.networks.iter() {
            if Self::is_ignored(name) {
                continue;
            }
            rx += data.received();
            tx += data.transmitted();
        }

        Some((rx as f64 / elapsed, tx as f64 / elapsed))
    }
}

impl SystemInfo {
    fn get_unit(exp: u32) -> String {
        match exp {
            0 => "B",
            1 => "KB",
            2 => "MB",
            3 => "GB",
            4 => "TB",
            _ => "UB",
        }
        .to_owned()
    }

    fn get_exp(num: u64, base: u64) -> u32 {
        match num {
            x if x > u64::pow(base, 4) => 4,
            x if x > u64::pow(base, 3) => 3,
            x if x > u64::pow(base, 2) => 2,
            x if x > base => 1,
            _ => 0,
        }
    }

    pub async fn get_system_info(
        system_info: &mut sysinfo::System,
        network_state: &mut NetworkState,
        cpu_temp: &mut CpuTemp,
    ) -> Self {
        // Need to refresh only CPU and RAM => big boost when combined with reusing system_info
        // system_info.refresh_all();
        system_info.refresh_memory_specifics(MemoryRefreshKind::new().with_ram());
        let base = 1024;

        let ram_max = system_info.total_memory();
        let ram_exp = Self::get_exp(ram_max, base);

        let gpu_info = GpuInfo::get_gpu_info().await;
        let vram_mult = u64::pow(base, 2); // MiB

        let vram_max = match &gpu_info {
            Some(gi) => gi.vram_max * vram_mult,
            None => 0,
        };
        let vram_exp = Self::get_exp(vram_max, base);

        let (net_rx, net_tx) = match network_state.get_speed() {
            Some((rx, tx)) => (pack_speed(rx), pack_speed(tx)),
            None => (NET_SPEED_UNAVAILABLE, NET_SPEED_UNAVAILABLE),
        };

        // Refresh only CPU usage before reading
        system_info.refresh_cpu_usage();
        SystemInfo {
            cpu_usage: avg_vecu32(
                system_info
                    .cpus()
                    .iter()
                    .map(|c| c.cpu_usage() as u32)
                    .collect(),
            ) as u8,
            // cpu_usage: system_info.cpus().first().unwrap().cpu_usage() as u8,
            ram_max: (ram_max as f64 / u64::pow(base, ram_exp) as f64 * 10.0) as u16,
            ram_usage: (system_info.used_memory() as f64 / ram_max as f64 * 100.0) as u8,
            ram_unit: pop_3u8(Self::get_unit(ram_exp).as_bytes()),
            cpu_temp: pack_temp(cpu_temp.read()),
            gpu_usage: match &gpu_info {
                Some(gi) => gi.gpu_usage as u8,
                None => u8::MAX,
            },
            vram_max: (vram_max as f64 / u64::pow(base, vram_exp) as f64 * 10.0) as u16,
            vram_usage: match &gpu_info {
                // No VRAM info (e.g. AMD driver without mem_info files): hide the row
                Some(_) if vram_max == 0 => u8::MAX,
                Some(gi) => {
                    (gi.vram_used as f64 * vram_mult as f64 / vram_max as f64 * 100.0) as u8
                }
                None => u8::MAX,
            },
            vram_unit: pop_3u8(Self::get_unit(vram_exp).as_bytes()),
            gpu_temp: pack_temp(gpu_info.as_ref().and_then(|gi| gi.temperature)),
            net_rx,
            net_tx,
        }
    }
}

#[derive(Serialize, Debug, Clone)]
pub struct GpuInfo {
    pub gpu_usage: u64,
    pub vram_max: u64,
    pub vram_used: u64,
    /// °C, if the driver reports it
    pub temperature: Option<f32>,
}

impl GpuInfo {
    /// Tries every supported vendor in turn, first one that answers wins.
    pub async fn get_gpu_info() -> Option<Self> {
        if let Some(info) = Self::get_nvidia_info().await {
            return Some(info);
        }
        #[cfg(target_os = "linux")]
        if let Some(info) = Self::get_amd_linux_info().await {
            return Some(info);
        }
        // Any vendor on Windows, through Task Manager's counters
        #[cfg(windows)]
        if let Some(info) = crate::gpu_windows::get_gpu_info() {
            return Some(info);
        }
        None
    }

    /// AMD on Linux: the `amdgpu` kernel driver exposes load and VRAM as
    /// plain text files in sysfs, no extra tools needed.
    /// Values: gpu_busy_percent in %, mem_info_vram_* in bytes.
    #[cfg(target_os = "linux")]
    async fn get_amd_linux_info() -> Option<Self> {
        async fn read_u64(path: std::path::PathBuf) -> Option<u64> {
            tokio::fs::read_to_string(path)
                .await
                .ok()?
                .trim()
                .parse()
                .ok()
        }

        let mut entries = tokio::fs::read_dir("/sys/class/drm").await.ok()?;
        let mut cards = Vec::new();
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().to_string();
            // card0, card1... but not card0-HDMI-A-1 (those are outputs)
            if name.starts_with("card") && name[4..].chars().all(|c| c.is_ascii_digit()) {
                cards.push(entry.path().join("device"));
            }
        }
        cards.sort();

        for dev in cards {
            let Some(gpu_usage) = read_u64(dev.join("gpu_busy_percent")).await else {
                continue;
            };
            let vram_max = read_u64(dev.join("mem_info_vram_total")).await.unwrap_or(0);
            let vram_used = read_u64(dev.join("mem_info_vram_used")).await.unwrap_or(0);
            // device/hwmon/hwmonN/temp1_input is the GPU edge temperature
            // in thousandths of a degree
            let mut temperature = None;
            if let Ok(mut hw) = tokio::fs::read_dir(dev.join("hwmon")).await {
                while let Ok(Some(entry)) = hw.next_entry().await {
                    if let Some(t) = read_u64(entry.path().join("temp1_input")).await {
                        temperature = Some(t as f32 / 1000.0);
                        break;
                    }
                }
            }
            // Integrated GPUs report tiny "VRAM" carve-outs; still fine to show.
            return Some(GpuInfo {
                gpu_usage,
                // Rest of the code expects MiB, same as nvidia-smi
                vram_max: vram_max / 1024 / 1024,
                vram_used: vram_used / 1024 / 1024,
                temperature,
            });
        }
        None
    }

    async fn get_nvidia_info() -> Option<Self> {
        let Ok(mut cmd) = tokio::process::Command::new("nvidia-smi")
            .arg("-q")
            .arg("-x")
            .stdout(std::process::Stdio::piped())
            .spawn()
        else {
            return None;
        };

        let stdout = cmd.stdout.take().unwrap();
        let mut stdout_reader = tokio::io::BufReader::new(stdout);
        let mut mut_stdout = String::new();
        if stdout_reader.read_to_string(&mut mut_stdout).await.is_err() {
            return None;
        };

        match xmltojson::to_json(&mut_stdout) {
            Ok(json) => {
                let g = json["nvidia_smi_log"]["gpu"].to_owned();

                let Some(gpu_usage) = nvd_r2u64(g["utilization"]["gpu_util"].to_string()) else {
                    return None;
                };
                let Some(vram_max) = nvd_r2u64(g["fb_memory_usage"]["total"].to_string()) else {
                    return None;
                };
                let Some(vram_used) = nvd_r2u64(g["fb_memory_usage"]["used"].to_string()) else {
                    return None;
                };

                // "45 C"
                let temperature =
                    nvd_r2u64(g["temperature"]["gpu_temp"].to_string()).map(|t| t as f32);

                Some(GpuInfo {
                    gpu_usage,
                    vram_max,
                    vram_used,
                    temperature,
                })
            }
            Err(_) => None,
        }
    }
}
