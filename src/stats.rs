//! How busy the processor, graphics card, memory and network are.

use std::collections::HashMap;
use std::time::Instant;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY,
    PDH_MORE_DATA,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    /// Percentages, 0 to 100.
    pub cpu: f32,
    /// `None` where Windows does not count graphics work.
    pub gpu: Option<f32>,
    pub memory: f32,
    /// Bytes.
    pub memory_used: u64,
    pub memory_total: u64,
    pub video_memory: Option<u64>,
    /// Bytes a second.
    pub down: u64,
    pub up: u64,
}

/// Idle and total processor time, in any one unit.
#[derive(Clone, Copy, Default)]
struct Times {
    idle: u64,
    total: u64,
}

fn busy(before: Times, now: Times) -> f32 {
    let total = now.total.saturating_sub(before.total);
    let idle = now.idle.saturating_sub(before.idle).min(total);
    if total == 0 {
        return 0.0;
    }
    ((total - idle) as f64 / total as f64 * 100.0) as f32
}

/// Task Manager's figure for a graphics card: what each engine does for every
/// process added up, and of the engines the busiest. Instances are named
/// `pid_<process>_luid_<card>_phys_<n>_eng_<engine>_engtype_<kind>`.
pub fn busiest<'a>(instances: impl IntoIterator<Item = (&'a str, f64)>) -> f64 {
    let mut engines: HashMap<&str, f64> = HashMap::new();
    for (name, value) in instances {
        let engine = name.find("luid_").map_or(name, |at| &name[at..]);
        *engines.entry(engine).or_default() += value;
    }
    engines.into_values().fold(0.0, f64::max).min(100.0)
}

/// A rate short enough for the bar: `820 KB/s`, `1.4 MB/s`.
pub fn rate(bytes: u64) -> String {
    format!("{}/s", size(bytes))
}

/// An amount in the largest unit that keeps it at least 1, from kilobytes up.
pub fn size(bytes: u64) -> String {
    let mut value = bytes as f64 / 1024.0;
    let mut unit = "KB";
    for next in ["MB", "GB", "TB"] {
        // Stops before four digits.
        if value < 999.5 {
            break;
        }
        value /= 1024.0;
        unit = next;
    }
    if value < 9.95 && unit != "KB" {
        format!("{value:.1} {unit}")
    } else {
        format!("{value:.0} {unit}")
    }
}

/// The counters for the graphics card, which Windows keeps per process.
struct Graphics {
    query: PDH_HQUERY,
    engines: PDH_HCOUNTER,
    memory: PDH_HCOUNTER,
}

impl Graphics {
    fn open() -> Option<Self> {
        let mut query = PDH_HQUERY::default();
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } != 0 {
            return None;
        }
        let mut graphics =
            Self { query, engines: PDH_HCOUNTER::default(), memory: PDH_HCOUNTER::default() };
        let engines = w!("\\GPU Engine(*)\\Utilization Percentage");
        let memory = w!("\\GPU Adapter Memory(*)\\Dedicated Usage");
        unsafe {
            if PdhAddEnglishCounterW(query, engines, 0, &mut graphics.engines) != 0 {
                return None;
            }
            // Only the extra figure is lost without it.
            PdhAddEnglishCounterW(query, memory, 0, &mut graphics.memory);
            PdhCollectQueryData(query);
        }
        Some(graphics)
    }

    /// Every instance of a counter, by name.
    fn values(counter: PDH_HCOUNTER) -> Vec<(String, f64)> {
        let (mut bytes, mut count) = (0, 0);
        let asked = unsafe {
            PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, None)
        };
        if asked != PDH_MORE_DATA {
            return Vec::new();
        }
        // Of `u64` so that the items in it are aligned.
        let mut buffer = vec![0u64; (bytes as usize).div_ceil(8)];
        let items = buffer.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
        let filled = unsafe {
            PdhGetFormattedCounterArrayW(
                counter,
                PDH_FMT_DOUBLE,
                &mut bytes,
                &mut count,
                Some(items),
            )
        };
        if filled != 0 {
            return Vec::new();
        }
        let items = unsafe { std::slice::from_raw_parts(items, count as usize) };
        items
            .iter()
            // 0 is valid data, 1 is valid and new.
            .filter(|item| item.FmtValue.CStatus <= 1)
            .filter_map(|item| {
                let name = unsafe { item.szName.to_string() }.ok()?;
                Some((name, unsafe { item.FmtValue.Anonymous.doubleValue }))
            })
            .collect()
    }

    fn read(&self) -> (Option<f32>, Option<u64>) {
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return (None, None);
        }
        let engines = Self::values(self.engines);
        let load = (!engines.is_empty()).then(|| {
            busiest(engines.iter().map(|(name, value)| (name.as_str(), *value))) as f32
        });
        let memory = Self::values(self.memory);
        let used = memory.iter().map(|(_, value)| *value as u64).max();
        (load, used)
    }
}

impl Drop for Graphics {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.query) };
    }
}

/// Bytes received and sent by the network adapters since they started.
fn traffic() -> Option<(u64, u64)> {
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    if unsafe { GetIfTable2(&mut table) }.0 != 0 {
        return None;
    }
    let rows = unsafe {
        std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize)
    };
    let total = rows
        .iter()
        // Real adapters only: a VPN or virtual switch would count twice.
        .filter(|row| {
            row.InterfaceAndOperStatusFlags._bitfield & 1 != 0 && row.OperStatus == IfOperStatusUp
        })
        .fold((0, 0), |(down, up), row| (down + row.InOctets, up + row.OutOctets));
    unsafe { FreeMibTable(table as *const _) };
    Some(total)
}

fn processor() -> Option<Times> {
    let (mut idle, mut kernel, mut user) = Default::default();
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).ok()? };
    let ticks =
        |time: FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    // Kernel time includes the idle time.
    Some(Times { idle: ticks(idle), total: ticks(kernel) + ticks(user) })
}

/// Keeps what is needed to turn running totals into figures.
#[derive(Default)]
pub struct Sampler {
    times: Times,
    traffic: Option<((u64, u64), Instant)>,
    graphics: Option<Graphics>,
    reading: Reading,
    ticks: u32,
}

impl Sampler {
    pub fn new() -> Self {
        Self {
            times: processor().unwrap_or_default(),
            graphics: Graphics::open(),
            ..Default::default()
        }
    }

    /// Meant to be called about once a second.
    pub fn sample(&mut self) -> Reading {
        if let Some(now) = processor() {
            self.reading.cpu = busy(self.times, now);
            self.times = now;
        }

        let mut memory = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if unsafe { GlobalMemoryStatusEx(&mut memory) }.is_ok() {
            self.reading.memory = memory.dwMemoryLoad as f32;
            self.reading.memory_total = memory.ullTotalPhys;
            self.reading.memory_used = memory.ullTotalPhys.saturating_sub(memory.ullAvailPhys);
        }

        if let Some(now) = traffic() {
            let at = Instant::now();
            if let Some((before, then)) = self.traffic {
                let seconds = at.duration_since(then).as_secs_f64().max(0.001);
                let per_second = |now: u64, before: u64| {
                    (now.saturating_sub(before) as f64 / seconds) as u64
                };
                self.reading.down = per_second(now.0, before.0);
                self.reading.up = per_second(now.1, before.1);
            }
            self.traffic = Some((now, at));
        }

        // The costliest to ask for, so asked every other time.
        if self.ticks % 2 == 1 {
            if let Some(graphics) = &self.graphics {
                (self.reading.gpu, self.reading.video_memory) = graphics.read();
            }
        }
        self.ticks = self.ticks.wrapping_add(1);
        self.reading
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processor_use_is_the_share_of_time_not_idle() {
        let before = Times { idle: 100, total: 200 };
        assert_eq!(busy(before, Times { idle: 175, total: 300 }), 25.0);
        assert_eq!(busy(before, before), 0.0);
    }

    #[test]
    fn the_graphics_figure_is_the_busiest_engine_over_all_processes() {
        let instances = [
            ("pid_1_luid_0xA_phys_0_eng_0_engtype_3D", 30.0),
            ("pid_2_luid_0xA_phys_0_eng_0_engtype_3D", 15.0),
            ("pid_1_luid_0xA_phys_0_eng_1_engtype_VideoDecode", 40.0),
        ];
        assert_eq!(busiest(instances), 45.0);
        assert_eq!(busiest([("x", 250.0)]), 100.0);
        assert_eq!(busiest([]), 0.0);
    }

    #[test]
    fn sizes_stay_short() {
        assert_eq!(rate(0), "0 KB/s");
        assert_eq!(rate(820 * 1024), "820 KB/s");
        assert_eq!(rate(1_468_006), "1.4 MB/s");
        assert_eq!(size(32 * 1024 * 1024 * 1024), "32 GB");
        assert_eq!(size(1000 * 1024), "1.0 MB");
    }

    #[test]
    #[ignore = "reads the live machine"]
    fn read_this_machine() {
        let mut sampler = Sampler::new();
        sampler.sample();
        std::thread::sleep(std::time::Duration::from_secs(1));
        println!("{:?}", sampler.sample());
    }
}
