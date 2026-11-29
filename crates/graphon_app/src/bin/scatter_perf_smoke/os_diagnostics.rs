//! Opt-in диагностика внешней interference для `scatter_perf_smoke`.
//! Wall-clock сопоставляется с CPU-временем текущего потока, а системная и
//! Brave-нагрузка снимается редкими сэмплами, не на каждом вызове WinAPI.

use std::time::{Duration, Instant};

const SAMPLE_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ThreadTiming {
    pub user_ms: f32,
    pub kernel_ms: f32,
    pub cycles: Option<u64>,
    pub supported: bool,
}

impl ThreadTiming {
    pub fn cpu_ms(self) -> f32 {
        self.user_ms + self.kernel_ms
    }

    pub fn offcpu_ms(self, wall_ms: f32) -> f32 {
        offcpu_ms(wall_ms, self.cpu_ms())
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct OsLoad {
    pub timestamp_ms: u64,
    pub system_busy_pct: f32,
    pub graphon_cores: f32,
    pub brave_cores: f32,
    pub brave_processes: u32,
    pub thread_wall_ms: f32,
    pub thread_user_ms: f32,
    pub thread_kernel_ms: f32,
    pub thread_offcpu_ms: f32,
}

#[derive(Clone, Copy, Debug, Default)]
struct ThreadStamp {
    kernel_ticks: u64,
    user_ticks: u64,
    cycles: Option<u64>,
}

pub(super) struct ThreadTimer {
    start: Option<ThreadStamp>,
    cycles: bool,
}

impl ThreadTimer {
    fn start(enabled: bool, cycles: bool) -> Self {
        Self {
            start: if enabled {
                capture_thread_stamp(cycles)
            } else {
                None
            },
            cycles,
        }
    }

    pub fn finish(self) -> ThreadTiming {
        let Some(start) = self.start else {
            return ThreadTiming::default();
        };
        let Some(end) = capture_thread_stamp(self.cycles) else {
            return ThreadTiming::default();
        };
        ThreadTiming {
            user_ms: ticks_to_ms(end.user_ticks.saturating_sub(start.user_ticks)),
            kernel_ms: ticks_to_ms(end.kernel_ticks.saturating_sub(start.kernel_ticks)),
            cycles: match (start.cycles, end.cycles) {
                (Some(start), Some(end)) => Some(end.saturating_sub(start)),
                _ => None,
            },
            supported: true,
        }
    }
}

pub(super) struct Diagnostics {
    enabled: bool,
    started: Instant,
    previous: Option<SystemStamp>,
    latest: Option<OsLoad>,
    warned: bool,
}

impl Diagnostics {
    pub fn new(enabled: bool) -> Self {
        let mut diagnostics = Self {
            enabled,
            started: Instant::now(),
            previous: None,
            latest: None,
            warned: false,
        };
        if enabled && cfg!(windows) {
            diagnostics.previous = capture_system_stamp();
            diagnostics.warn_if_unavailable();
        }
        diagnostics
    }

    pub fn thread_timer(&self, cycles: bool) -> ThreadTimer {
        ThreadTimer::start(self.enabled, cycles)
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn sample(&mut self) -> Option<OsLoad> {
        if !self.enabled || !cfg!(windows) {
            return None;
        }
        if self
            .previous
            .as_ref()
            .is_some_and(|previous| previous.at.elapsed() < SAMPLE_INTERVAL)
        {
            return self.latest;
        }
        let current = capture_system_stamp();
        let Some(current) = current else {
            self.warn_if_unavailable();
            return self.latest;
        };
        let previous = self.previous.replace(current)?;
        let wall_ticks = duration_to_ticks(current.at.duration_since(previous.at));
        if wall_ticks == 0 {
            return self.latest;
        }
        let system_total = current
            .system_kernel
            .saturating_sub(previous.system_kernel)
            .saturating_add(current.system_user.saturating_sub(previous.system_user));
        let system_idle = current.system_idle.saturating_sub(previous.system_idle);
        let graphon_ticks = process_delta(previous.graphon, current.graphon);
        let brave_ticks = process_delta(previous.brave, current.brave);
        let thread_wall_ms = ticks_to_ms(wall_ticks);
        let thread_user_ms = ticks_to_ms(
            current
                .thread
                .user_ticks
                .saturating_sub(previous.thread.user_ticks),
        );
        let thread_kernel_ms = ticks_to_ms(
            current
                .thread
                .kernel_ticks
                .saturating_sub(previous.thread.kernel_ticks),
        );
        self.latest = Some(OsLoad {
            timestamp_ms: self.started.elapsed().as_millis() as u64,
            system_busy_pct: system_busy_pct(system_total, system_idle),
            graphon_cores: cpu_cores(graphon_ticks, wall_ticks),
            brave_cores: cpu_cores(brave_ticks, wall_ticks),
            brave_processes: current.brave_processes,
            thread_wall_ms,
            thread_user_ms,
            thread_kernel_ms,
            thread_offcpu_ms: offcpu_ms(thread_wall_ms, thread_user_ms + thread_kernel_ms),
        });
        self.latest
    }

    fn warn_if_unavailable(&mut self) {
        if !self.warned && self.previous.is_none() {
            log::warn!("scatter OS diagnostics: системные счётчики недоступны");
            self.warned = true;
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct ProcessStamp {
    kernel_ticks: u64,
    user_ticks: u64,
}

#[derive(Clone, Copy, Debug)]
struct SystemStamp {
    at: Instant,
    system_idle: u64,
    system_kernel: u64,
    system_user: u64,
    graphon: ProcessStamp,
    brave: ProcessStamp,
    brave_processes: u32,
    thread: ThreadStamp,
}

fn process_delta(previous: ProcessStamp, current: ProcessStamp) -> u64 {
    current
        .kernel_ticks
        .saturating_sub(previous.kernel_ticks)
        .saturating_add(current.user_ticks.saturating_sub(previous.user_ticks))
}

fn duration_to_ticks(duration: Duration) -> u64 {
    (duration.as_secs_f64() * 10_000_000.0).round() as u64
}

fn ticks_to_ms(ticks: u64) -> f32 {
    (ticks as f64 / 10_000.0) as f32
}

fn offcpu_ms(wall_ms: f32, cpu_ms: f32) -> f32 {
    (wall_ms - cpu_ms).max(0.0)
}

fn cpu_cores(delta_ticks: u64, wall_ticks: u64) -> f32 {
    if wall_ticks == 0 {
        0.0
    } else {
        delta_ticks as f32 / wall_ticks as f32
    }
}

fn system_busy_pct(total_ticks: u64, idle_ticks: u64) -> f32 {
    if total_ticks == 0 {
        0.0
    } else {
        100.0 * total_ticks.saturating_sub(idle_ticks) as f32 / total_ticks as f32
    }
}

#[cfg(windows)]
fn capture_thread_stamp(cycles: bool) -> Option<ThreadStamp> {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
    use windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime;

    unsafe {
        let thread = GetCurrentThread();
        let mut creation = std::mem::zeroed();
        let mut exit = std::mem::zeroed();
        let mut kernel = std::mem::zeroed();
        let mut user = std::mem::zeroed();
        if GetThreadTimes(thread, &mut creation, &mut exit, &mut kernel, &mut user) == 0 {
            return None;
        }
        let cycles = if cycles {
            let mut value = 0;
            (QueryThreadCycleTime(thread, &mut value) != 0).then_some(value)
        } else {
            None
        };
        Some(ThreadStamp {
            kernel_ticks: filetime_ticks(&kernel),
            user_ticks: filetime_ticks(&user),
            cycles,
        })
    }
}

#[cfg(not(windows))]
fn capture_thread_stamp(_cycles: bool) -> Option<ThreadStamp> {
    None
}

#[cfg(windows)]
fn capture_system_stamp() -> Option<SystemStamp> {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetSystemTimes};

    unsafe {
        let mut idle = std::mem::zeroed();
        let mut kernel = std::mem::zeroed();
        let mut user = std::mem::zeroed();
        if GetSystemTimes(&mut idle, &mut kernel, &mut user) == 0 {
            return None;
        }
        let graphon = process_stamp(GetCurrentProcess())?;
        let (brave, brave_processes) = brave_process_stamp()?;
        let thread = capture_thread_stamp(false)?;
        Some(SystemStamp {
            at: Instant::now(),
            system_idle: filetime_ticks(&idle),
            system_kernel: filetime_ticks(&kernel),
            system_user: filetime_ticks(&user),
            graphon,
            brave,
            brave_processes,
            thread,
        })
    }
}

#[cfg(not(windows))]
fn capture_system_stamp() -> Option<SystemStamp> {
    None
}

#[cfg(windows)]
fn filetime_ticks(value: &windows_sys::Win32::Foundation::FILETIME) -> u64 {
    (u64::from(value.dwHighDateTime) << 32) | u64::from(value.dwLowDateTime)
}

#[cfg(windows)]
unsafe fn process_stamp(handle: windows_sys::Win32::Foundation::HANDLE) -> Option<ProcessStamp> {
    use windows_sys::Win32::System::Threading::GetProcessTimes;

    let mut creation = std::mem::zeroed();
    let mut exit = std::mem::zeroed();
    let mut kernel = std::mem::zeroed();
    let mut user = std::mem::zeroed();
    if GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) == 0 {
        return None;
    }
    Some(ProcessStamp {
        kernel_ticks: filetime_ticks(&kernel),
        user_ticks: filetime_ticks(&user),
    })
}

#[cfg(windows)]
fn brave_process_stamp() -> Option<(ProcessStamp, u32)> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    struct OwnedHandle(HANDLE);
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            unsafe {
                if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                    CloseHandle(self.0);
                }
            }
        }
    }

    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let snapshot = OwnedHandle(snapshot);
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snapshot.0, &mut entry) == 0 {
            return None;
        }
        let mut total = ProcessStamp::default();
        let mut count = 0;
        loop {
            let name_len = entry
                .szExeFile
                .iter()
                .position(|ch| *ch == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..name_len]);
            if name.eq_ignore_ascii_case("brave.exe") {
                count += 1;
                let process =
                    OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.th32ProcessID);
                if !process.is_null() {
                    let process = OwnedHandle(process);
                    if let Some(stamp) = process_stamp(process.0) {
                        total.kernel_ticks = total.kernel_ticks.saturating_add(stamp.kernel_ticks);
                        total.user_ticks = total.user_ticks.saturating_add(stamp.user_ticks);
                    }
                }
            }
            if Process32NextW(snapshot.0, &mut entry) == 0 {
                break;
            }
        }
        Some((total, count))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_ticks_convert_to_milliseconds() {
        assert_eq!(ticks_to_ms(10_000), 1.0);
        assert_eq!(duration_to_ticks(Duration::from_millis(250)), 2_500_000);
    }

    #[test]
    fn offcpu_is_wall_minus_cpu_and_never_negative() {
        assert_eq!(offcpu_ms(12.0, 7.5), 4.5);
        assert_eq!(offcpu_ms(2.0, 3.0), 0.0);
    }

    #[test]
    fn process_cpu_is_measured_in_fully_busy_cores() {
        assert_eq!(cpu_cores(1_250_000, 2_500_000), 0.5);
        assert_eq!(cpu_cores(5_000_000, 2_500_000), 2.0);
        assert_eq!(cpu_cores(1, 0), 0.0);
    }

    #[test]
    fn system_busy_excludes_idle_from_kernel_time() {
        assert_eq!(system_busy_pct(1_000, 750), 25.0);
        assert_eq!(system_busy_pct(0, 0), 0.0);
    }
}
