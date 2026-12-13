//! GPU load and VRAM on Windows for any vendor (Nvidia, AMD, Intel).
//!
//! Uses the same sources as Task Manager:
//! * DXGI lists the video adapters and their dedicated VRAM size
//! * Performance counters (PDH) "GPU Engine" and "GPU Adapter Memory"
//!   give the load of every engine and the VRAM in use
//!
//! The adapter with the most dedicated VRAM is treated as "the GPU",
//! which picks the discrete card on laptops with two GPUs.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use windows::core::{w, PCWSTR};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE,
};
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_MORE_DATA,
};

use crate::system_info::GpuInfo;

struct PdhGpu {
    query: isize,
    engine_counter: isize,
    memory_counter: isize,
    shared_counter: isize,
    /// Text that identifies our adapter in counter instance names,
    /// e.g. "luid_0x00000000_0x0000d1a3"
    luid: String,
    raw_luid: Luid,
    vram_total: u64,
    /// Integrated GPUs have only a tiny "dedicated" carve-out (often 128 MB)
    /// and really use shared system RAM, so count shared memory for them.
    integrated: bool,
}

/// Below this much dedicated VRAM an adapter is treated as integrated.
const INTEGRATED_LIMIT: u64 = 1024 * 1024 * 1024;

struct Adapter {
    name: String,
    luid: String,
    raw_luid: Luid,
    dedicated: u64,
    shared: u64,
}

// PDH handles are plain numbers and only used behind the Mutex.
unsafe impl Send for PdhGpu {}

static STATE: OnceLock<Mutex<Option<PdhGpu>>> = OnceLock::new();

fn adapters() -> Vec<Adapter> {
    let mut list = Vec::new();
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return list;
        };
        let mut i = 0;
        while let Ok(adapter) = factory.EnumAdapters1(i) {
            i += 1;
            let mut desc = DXGI_ADAPTER_DESC1::default();
            if adapter.GetDesc1(&mut desc).is_err() {
                continue;
            }
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue; // "Microsoft Basic Render Driver"
            }
            let len = desc.Description.iter().position(|&c| c == 0).unwrap_or(128);
            list.push(Adapter {
                name: String::from_utf16_lossy(&desc.Description[..len]),
                raw_luid: Luid {
                    low: desc.AdapterLuid.LowPart,
                    high: desc.AdapterLuid.HighPart,
                },
                luid: format!(
                    "luid_0x{:08x}_0x{:08x}",
                    desc.AdapterLuid.HighPart as u32, desc.AdapterLuid.LowPart
                ),
                dedicated: desc.DedicatedVideoMemory as u64,
                shared: desc.SharedSystemMemory as u64,
            });
        }
    }
    list
}

/// Text for `--dry-run`, so it is easy to see which GPU was picked.
pub fn describe_adapters() -> String {
    adapters()
        .iter()
        .map(|a| {
            format!(
                "{} (dedicated {} MB, shared {} MB)",
                a.name,
                a.dedicated / 1024 / 1024,
                a.shared / 1024 / 1024
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

impl PdhGpu {
    fn new() -> Option<Self> {
        // The adapter with the most dedicated VRAM is the discrete card if there is one
        let main = adapters().into_iter().max_by_key(|a| a.dedicated)?;
        let integrated = main.dedicated < INTEGRATED_LIMIT;
        let luid = main.luid;
        let raw_luid = main.raw_luid;
        let vram_total = if integrated {
            main.dedicated + main.shared
        } else {
            main.dedicated
        };
        unsafe {
            let mut query = 0isize;
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            let mut engine_counter = 0isize;
            let mut memory_counter = 0isize;
            let mut shared_counter = 0isize;
            if PdhAddEnglishCounterW(
                query,
                w!("\\GPU Engine(*)\\Utilization Percentage"),
                0,
                &mut engine_counter,
            ) != 0
            {
                return None;
            }
            // Missing on some older drivers, VRAM usage is then just unknown
            let _ = PdhAddEnglishCounterW(
                query,
                w!("\\GPU Adapter Memory(*)\\Dedicated Usage"),
                0,
                &mut memory_counter,
            );
            if integrated {
                let _ = PdhAddEnglishCounterW(
                    query,
                    w!("\\GPU Adapter Memory(*)\\Shared Usage"),
                    0,
                    &mut shared_counter,
                );
            }
            // Load is a rate: it needs a first sample to compare against
            PdhCollectQueryData(query);
            Some(PdhGpu {
                query,
                engine_counter,
                memory_counter,
                shared_counter,
                luid,
                raw_luid,
                vram_total,
                integrated,
            })
        }
    }

    fn read(counter: isize) -> Vec<(String, f64)> {
        read_counter(counter)
    }
}

/// All instances of a PDH counter as (lowercase instance name, value).
/// The query must have been collected just before.
pub fn read_counter(counter: isize) -> Vec<(String, f64)> {
    {
        if counter == 0 {
            return Vec::new();
        }
        unsafe {
            let mut size = 0u32;
            let mut count = 0u32;
            if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, None)
                != PDH_MORE_DATA
            {
                return Vec::new();
            }
            // Buffer holds the items followed by their names, so use u64 words
            // to keep the items aligned.
            let mut buf = vec![0u64; (size as usize + 7) / 8];
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(
                counter,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                Some(items),
            ) != 0
            {
                return Vec::new();
            }
            std::slice::from_raw_parts(items, count as usize)
                .iter()
                .filter(|item| item.FmtValue.CStatus == 0)
                .map(|item| {
                    let name = item.szName.to_string().unwrap_or_default().to_lowercase();
                    (name, item.FmtValue.Anonymous.doubleValue)
                })
                .collect()
        }
    }
}

impl PdhGpu {
    fn sample(&mut self) -> Option<GpuInfo> {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
        }

        // Instances look like "pid_1234_luid_0x0_0xd1a3_phys_0_eng_3_engtype_3d".
        // Task Manager adds up all processes per engine and shows the busiest
        // engine, so do the same.
        let mut per_engine: HashMap<String, f64> = HashMap::new();
        for (name, value) in Self::read(self.engine_counter) {
            if !name.contains(&self.luid) {
                continue;
            }
            let engine = match name.find("luid_") {
                Some(pos) => name[pos..].to_owned(),
                None => name,
            };
            *per_engine.entry(engine).or_insert(0.0) += value;
        }
        let load = per_engine.values().cloned().fold(0.0, f64::max).min(100.0);

        let mut memory = Self::read(self.memory_counter);
        if self.integrated {
            memory.extend(Self::read(self.shared_counter));
        }
        let vram_used: f64 = memory
            .into_iter()
            .filter(|(name, _)| name.contains(&self.luid))
            .map(|(_, v)| v)
            .sum();

        Some(GpuInfo {
            gpu_usage: load.round() as u64,
            // Rest of the code expects MiB, same as nvidia-smi
            vram_max: self.vram_total / 1024 / 1024,
            vram_used: vram_used as u64 / 1024 / 1024,
            temperature: d3dkmt_temperature(self.raw_luid),
        })
    }
}

pub fn get_gpu_info() -> Option<GpuInfo> {
    let state = STATE.get_or_init(|| Mutex::new(PdhGpu::new()));
    state.lock().ok()?.as_mut()?.sample()
}

// ---------------------------------------------------------------------------
// GPU temperature: the same driver query Task Manager uses (WDDM 2.4+).
// Mostly available for discrete cards; integrated GPUs usually don't report it.
// Declared by hand because these kernel-thunk calls are not in the `windows`
// crate features we use. Layouts follow d3dkmthk.h.

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Luid {
    low: u32,
    high: i32,
}

#[repr(C)]
struct OpenAdapterFromLuid {
    luid: Luid,
    adapter: u32,
}

#[repr(C)]
struct QueryAdapterInfo {
    adapter: u32,
    kind: u32,
    data: *mut core::ffi::c_void,
    size: u32,
}

#[repr(C)]
#[derive(Default)]
struct AdapterPerfData {
    physical_adapter_index: u32,
    memory_frequency: u64,
    max_memory_frequency: u64,
    max_memory_frequency_oc: u64,
    memory_bandwidth: u64,
    pcie_bandwidth: u64,
    fan_rpm: u32,
    power: u32,
    /// tenths of a degree Celsius
    temperature: u32,
    power_state_override: u8,
}

const KMTQAITYPE_ADAPTERPERFDATA: u32 = 62;

#[link(name = "gdi32")]
extern "system" {
    fn D3DKMTOpenAdapterFromLuid(args: *mut OpenAdapterFromLuid) -> i32;
    fn D3DKMTQueryAdapterInfo(args: *const QueryAdapterInfo) -> i32;
    fn D3DKMTCloseAdapter(adapter: *const u32) -> i32;
}

fn d3dkmt_temperature(luid: Luid) -> Option<f32> {
    unsafe {
        let mut open = OpenAdapterFromLuid { luid, adapter: 0 };
        if D3DKMTOpenAdapterFromLuid(&mut open) != 0 {
            return None;
        }
        let mut perf = AdapterPerfData::default();
        let query = QueryAdapterInfo {
            adapter: open.adapter,
            kind: KMTQAITYPE_ADAPTERPERFDATA,
            data: &mut perf as *mut _ as *mut core::ffi::c_void,
            size: core::mem::size_of::<AdapterPerfData>() as u32,
        };
        let status = D3DKMTQueryAdapterInfo(&query);
        D3DKMTCloseAdapter(&open.adapter);
        if status != 0 {
            return None;
        }
        let t = perf.temperature as f32 / 10.0;
        (t > 1.0 && t < 150.0).then_some(t)
    }
}
