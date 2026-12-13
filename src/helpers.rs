pub fn avg_vecu32(v: Vec<u32>) -> u32 {
    v.iter().sum::<u32>() / v.len() as u32
}

/// Unit text padded with zeros to 3 bytes ("GB" -> b"GB\0")
pub fn pop_3u8(barry: &[u8]) -> [u8; 3] {
    [barry, &[0, 0, 0]].concat()[0..3].try_into().unwrap()
}

pub fn nvd_r2u64(res: String) -> Option<u64> {
    let mut chars = res.chars();
    chars.next();
    chars.next_back();

    match chars.as_str().split(" ").collect::<Vec<&str>>()[0]
        .trim()
        .parse()
    {
        Ok(v) => Some(v),
        _ => None,
    }
}

/// Sent instead of a speed when network stats can't be read.
pub const NET_SPEED_UNAVAILABLE: u16 = 0xFFFF;

/// Packs a speed in bytes/s into 16 bits so it fits the small BLE packet.
///
/// Layout: `uu vvvvvvvvvvvvvv`
/// * top 2 bits `u` - unit: 0 = KB/s, 1 = MB/s, 2 = GB/s
/// * low 14 bits `v` - value * 10 (one decimal place), 0..=10239
///
/// Example: 12.3 MB/s -> unit 1, value 123 -> 0x407B
pub fn pack_speed(bytes_per_sec: f64) -> u16 {
    let mut value = bytes_per_sec.max(0.0) / 1024.0; // KB/s
    let mut unit: u16 = 0;
    // Switch to the next unit once the number would need 4 digits
    while value >= 1000.0 && unit < 2 {
        value /= 1024.0;
        unit += 1;
    }
    let tenths = (value * 10.0).round().min(0x3FFF as f64) as u16;
    (unit << 14) | tenths
}

/// Human readable form of a packed speed, the same text the Flipper shows.
pub fn format_speed(packed: u16) -> String {
    if packed == NET_SPEED_UNAVAILABLE {
        return "n/a".to_owned();
    }
    let unit = ["KB/s", "MB/s", "GB/s", "?"][(packed >> 14) as usize];
    format!("{:.1} {}", (packed & 0x3FFF) as f64 / 10.0, unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unpack(v: u16) -> (u16, f64) {
        (v >> 14, (v & 0x3FFF) as f64 / 10.0)
    }

    #[test]
    fn pack_speed_units() {
        assert_eq!(pack_speed(0.0), 0);
        assert_eq!(unpack(pack_speed(512.0)), (0, 0.5));
        assert_eq!(unpack(pack_speed(999.0 * 1024.0)), (0, 999.0));
        assert_eq!(unpack(pack_speed(12.3 * 1024.0 * 1024.0)), (1, 12.3));
        // 1 Gbit/s link at full speed ~ 119.2 MB/s
        assert_eq!(unpack(pack_speed(125_000_000.0)), (1, 119.2));
        assert_eq!(unpack(pack_speed(2.5 * 1024.0 * 1024.0 * 1024.0)), (2, 2.5));
        assert_ne!(pack_speed(1e15), NET_SPEED_UNAVAILABLE);
    }

    #[test]
    fn packet_is_20_bytes() {
        let info = crate::system_info::SystemInfo {
            cpu_usage: 0,
            ram_max: 0,
            ram_usage: 0,
            ram_unit: [0; 3],
            cpu_temp: 0,
            gpu_usage: 0,
            vram_max: 0,
            vram_usage: 0,
            vram_unit: [0; 3],
            gpu_temp: 0,
            net_rx: 0,
            net_tx: 0,
        };
        assert_eq!(bincode::serialize(&info).unwrap().len(), 20);
    }
}
