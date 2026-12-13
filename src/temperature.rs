//! CPU temperature.
//!
//! * Linux / macOS: the sensors sysinfo knows (coretemp, k10temp, SMC...)
//! * Windows: the ACPI "Thermal Zone" performance counter. It needs no admin
//!   rights, but it is the motherboard's own sensor near the CPU, so on some
//!   PCs it moves slowly or not at all. Exact per-core sensors on Windows
//!   need a kernel driver, which this app does not install.

/// Temperature as one byte for the Flipper: whole °C, 0 = not available.
pub fn pack_temp(celsius: Option<f32>) -> u8 {
    match celsius {
        Some(t) if t.is_finite() && t >= 1.0 => t.round().min(250.0) as u8,
        _ => 0,
    }
}

#[cfg(not(windows))]
pub struct CpuTemp {
    components: sysinfo::Components,
}

#[cfg(not(windows))]
impl CpuTemp {
    pub fn new() -> Self {
        CpuTemp {
            components: sysinfo::Components::new_with_refreshed_list(),
        }
    }

    pub fn read(&mut self) -> Option<f32> {
        self.components.refresh();
        let mut best: Option<(u8, f32)> = None;
        for c in self.components.iter() {
            let label = c.label().to_lowercase();
            // Prefer the whole-package sensor, then anything that says CPU
            let rank =
                if label.contains("package") || label.contains("tctl") || label.contains("tdie") {
                    3
                } else if label.contains("cpu")
                    || label.contains("coretemp")
                    || label.contains("k10temp")
                {
                    2
                } else if label.contains("core") {
                    1
                } else {
                    continue;
                };
            let t = c.temperature();
            if !t.is_finite() || t <= 0.0 {
                continue;
            }
            if best.map_or(true, |(r, bt)| rank > r || (rank == r && t > bt)) {
                best = Some((rank, t));
            }
        }
        best.map(|(_, t)| t)
    }
}

#[cfg(windows)]
pub struct CpuTemp {
    query: isize,
    counter: isize,
}

// PDH handles are plain numbers
#[cfg(windows)]
unsafe impl Send for CpuTemp {}

#[cfg(windows)]
impl CpuTemp {
    pub fn new() -> Self {
        use windows::core::{w, PCWSTR};
        use windows::Win32::System::Performance::{
            PdhAddEnglishCounterW, PdhCollectQueryData, PdhOpenQueryW,
        };
        let mut query = 0isize;
        let mut counter = 0isize;
        unsafe {
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) == 0
                && PdhAddEnglishCounterW(
                    query,
                    w!("\\Thermal Zone Information(*)\\Temperature"),
                    0,
                    &mut counter,
                ) == 0
            {
                PdhCollectQueryData(query);
            } else {
                counter = 0;
            }
        }
        CpuTemp { query, counter }
    }

    pub fn read(&mut self) -> Option<f32> {
        use windows::Win32::System::Performance::PdhCollectQueryData;
        if self.counter == 0 {
            return None;
        }
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
        }
        // Values are in Kelvin; zones without a sensor report 0
        crate::gpu_windows::read_counter(self.counter)
            .into_iter()
            .map(|(_, kelvin)| kelvin as f32 - 273.15)
            .filter(|c| *c > 1.0 && *c < 150.0)
            .reduce(f32::max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_temp_values() {
        assert_eq!(pack_temp(None), 0);
        assert_eq!(pack_temp(Some(-5.0)), 0);
        assert_eq!(pack_temp(Some(f32::NAN)), 0);
        assert_eq!(pack_temp(Some(54.6)), 55);
        assert_eq!(pack_temp(Some(300.0)), 250);
    }
}
