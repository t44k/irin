//! System status for irinmenu: CPU load, battery and wifi, read from /proc and /sys (and `iw`
//! for the signal when the kernel has no /proc/net/wireless). Everything is read on a worker
//! thread, so a slow battery or `iw` read never stalls the compositor.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::calloop::channel;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Wifi {
    /// No wireless interface.
    #[default]
    Absent,
    /// An interface, but no link.
    Disconnected,
    /// Link quality in percent.
    Signal(u8),
}

impl Wifi {
    /// 0..=4 bars.
    pub fn bars(self) -> u8 {
        match self {
            Wifi::Signal(q) => match q {
                0..=20 => 1,
                21..=45 => 2,
                46..=70 => 3,
                _ => 4,
            }
            .min(4),
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SysInfo {
    /// Load over the last sampling interval, 0..=1.
    pub cpu: Option<f64>,
    pub battery: Option<Battery>,
    pub wifi: Wifi,
    /// Used and total memory in bytes.
    pub memory: Option<(u64, u64)>,
    /// Used and total swap in bytes (no swap: `(0, 0)`).
    pub swap: Option<(u64, u64)>,
    /// The CPU package temperature in °C.
    pub temperature: Option<f64>,
    /// GPU load over the last sampling interval, 0..=1, from the driver's idle counters.
    pub gpu: Option<f64>,
    /// The fans hwmon knows of, and how fast they turn.
    pub fans: Vec<Fan>,
    /// The last few minutes of loads, for the system page's graphs.
    pub history: History,
}

/// A fan, as hwmon reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fan {
    pub label: String,
    pub rpm: u32,
}

/// The fans under `root` (`/sys/class/hwmon`): each `fanN_input`, named by its `fanN_label`, else
/// "Fan N" when one driver reports them all, else "<the hwmon's name> fan N". ACPI's generic fan
/// is left out when a driver reports the fans itself (it's one of them again).
pub fn read_fans(root: &Path) -> Vec<Fan> {
    let mut hwmons: Vec<PathBuf> = fs::read_dir(root).into_iter().flatten().flatten().map(|e| e.path()).collect();
    hwmons.sort_by_key(|p| p.file_name().and_then(|n| n.to_str()).and_then(|n| n.trim_start_matches("hwmon").parse::<u32>().ok()));
    let has_fans = |dir: &PathBuf| {
        fs::read_dir(dir).into_iter().flatten().flatten().any(|e| e.file_name().to_str().is_some_and(|n| n.starts_with("fan") && n.ends_with("_input")))
    };
    let name_of = |dir: &PathBuf| fs::read_to_string(dir.join("name")).map(|n| n.trim().to_string()).unwrap_or_default();
    let mut sources: Vec<PathBuf> = hwmons.into_iter().filter(has_fans).collect();
    if sources.iter().any(|d| name_of(d) != "acpi_fan") {
        sources.retain(|d| name_of(d) != "acpi_fan");
    }
    let single = sources.len() == 1;
    let mut fans = Vec::new();
    for dir in sources {
        let name = fs::read_to_string(dir.join("name")).map(|n| n.trim().to_string()).unwrap_or_default();
        let mut numbers: Vec<u32> = fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.strip_prefix("fan")?.strip_suffix("_input")?.parse().ok())
            .collect();
        numbers.sort_unstable();
        for n in numbers {
            let Some(rpm) = fs::read_to_string(dir.join(format!("fan{n}_input"))).ok().and_then(|t| t.trim().parse::<u32>().ok()) else {
                continue;
            };
            let label = fs::read_to_string(dir.join(format!("fan{n}_label")))
                .map(|l| l.trim().to_string())
                .ok()
                .filter(|l| !l.is_empty())
                .unwrap_or_else(|| if single { format!("Fan {n}") } else { format!("{name} fan {n}") });
            fans.push(Fan { label, rpm });
        }
    }
    fans
}

/// Samples kept for the graphs: three minutes at one every two seconds.
pub const HISTORY: usize = 90;

/// Recent loads, 0..=1, oldest first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct History {
    pub cpu: VecDeque<f32>,
    pub gpu: VecDeque<f32>,
    pub memory: VecDeque<f32>,
    /// The fastest fan's rpm (not 0..=1).
    pub fans: VecDeque<f32>,
}

impl History {
    fn push(list: &mut VecDeque<f32>, value: Option<f64>) {
        if let Some(value) = value {
            if list.len() == HISTORY {
                list.pop_front();
            }
            list.push_back(value.clamp(0.0, 1.0) as f32);
        }
    }

    fn record(&mut self, info: &SysInfo) {
        Self::push(&mut self.cpu, info.cpu);
        Self::push(&mut self.gpu, info.gpu);
        Self::push(&mut self.memory, info.memory.filter(|(_, total)| *total > 0).map(|(used, total)| used as f64 / total as f64));
        if let Some(fastest) = info.fans.iter().map(|f| f.rpm).max() {
            if self.fans.len() == HISTORY {
                self.fans.pop_front();
            }
            self.fans.push_back(fastest as f32);
        }
    }
}

/// Where the GPU says how busy it is.
#[derive(Debug, Clone, PartialEq)]
enum GpuSource {
    /// A counter of milliseconds spent idle: xe's render GT `gtidle/idle_residency_ms`, i915's
    /// `rc6_residency_ms`.
    IdleMs(PathBuf),
    /// amdgpu's `gpu_busy_percent`.
    BusyPercent(PathBuf),
}

/// The first GPU under `root` (`/sys/class/drm`) that tells its load.
fn find_gpu(root: &Path) -> Option<GpuSource> {
    let mut cards: Vec<PathBuf> = fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("card") && !n.contains('-')))
        .collect();
    cards.sort();
    for card in cards {
        let busy = card.join("device/gpu_busy_percent");
        if busy.is_file() {
            return Some(GpuSource::BusyPercent(busy));
        }
        // xe: the render/compute GT (named "gt0-rc"); the media GT idles through video.
        let gts = fs::read_dir(card.join("device")).into_iter().flatten().flatten().map(|e| e.path());
        let tiles = gts.filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("tile")));
        for tile in tiles {
            let mut gts: Vec<PathBuf> = fs::read_dir(&tile).into_iter().flatten().flatten().map(|e| e.path().join("gtidle")).collect();
            gts.sort();
            let render = gts.iter().find(|g| fs::read_to_string(g.join("name")).is_ok_and(|n| n.trim().ends_with("-rc")));
            if let Some(gt) = render.or(gts.iter().find(|g| g.join("idle_residency_ms").is_file())) {
                return Some(GpuSource::IdleMs(gt.join("idle_residency_ms")));
            }
        }
        for rc6 in ["gt/gt0/rc6_residency_ms", "power/rc6_residency_ms"] {
            if card.join(rc6).is_file() {
                return Some(GpuSource::IdleMs(card.join(rc6)));
            }
        }
    }
    None
}

/// The busy share between two readings of an idle counter: `(idle ms, wall-clock ms)`.
fn busy_between(before: (f64, f64), now: (f64, f64)) -> Option<f64> {
    let wall = now.1 - before.1;
    let idle = now.0 - before.0;
    (wall > 0.0 && idle >= 0.0).then(|| (1.0 - idle / wall).clamp(0.0, 1.0))
}

/// Turns the GPU's counters into a load figure.
#[derive(Debug, Default)]
pub struct GpuSampler {
    source: Option<Option<GpuSource>>,
    last: Option<(f64, f64)>,
    start: Option<Instant>,
}

impl GpuSampler {
    pub fn sample(&mut self) -> Option<f64> {
        let source = self.source.get_or_insert_with(|| find_gpu(Path::new("/sys/class/drm"))).as_ref()?;
        let read = |path: &Path| -> Option<f64> { fs::read_to_string(path).ok()?.trim().parse().ok() };
        match source {
            GpuSource::BusyPercent(path) => read(path).map(|p| (p / 100.0).clamp(0.0, 1.0)),
            GpuSource::IdleMs(path) => {
                let start = *self.start.get_or_insert_with(Instant::now);
                let now = (read(path)?, start.elapsed().as_secs_f64() * 1000.0);
                let load = self.last.and_then(|before| busy_between(before, now));
                self.last = Some(now);
                load
            }
        }
    }
}

/// Turns successive /proc/stat readings into a load figure.
#[derive(Debug, Default)]
pub struct CpuSampler {
    last: Option<(u64, u64)>,
}

impl CpuSampler {
    pub fn sample(&mut self) -> Option<f64> {
        let text = fs::read_to_string("/proc/stat").ok()?;
        self.feed(&text)
    }

    fn feed(&mut self, stat: &str) -> Option<f64> {
        let (total, idle) = parse_proc_stat(stat)?;
        let load = self.last.and_then(|(last_total, last_idle)| {
            let dt = total.checked_sub(last_total)?;
            let di = idle.checked_sub(last_idle)?;
            (dt > 0).then(|| (1.0 - di as f64 / dt as f64).clamp(0.0, 1.0))
        });
        self.last = Some((total, idle));
        load
    }
}

/// Total and idle jiffies from the aggregate `cpu` line of /proc/stat.
pub fn parse_proc_stat(text: &str) -> Option<(u64, u64)> {
    let line = text.lines().find(|l| l.starts_with("cpu "))?;
    let fields: Vec<u64> = line.split_whitespace().skip(1).filter_map(|f| f.parse().ok()).collect();
    if fields.len() < 4 {
        return None;
    }
    // user nice system idle iowait irq softirq steal (guest time is already in user/nice).
    let total: u64 = fields.iter().take(8).sum();
    let idle = fields[3] + fields.get(4).copied().unwrap_or(0);
    Some((total, idle))
}

/// The first battery under /sys/class/power_supply.
pub fn read_battery() -> Option<Battery> {
    read_battery_in(Path::new("/sys/class/power_supply"))
}

fn read_battery_in(root: &Path) -> Option<Battery> {
    let mut entries: Vec<_> = fs::read_dir(root).ok()?.flatten().map(|e| e.path()).collect();
    entries.sort();
    entries.into_iter().find_map(|dir| {
        let kind = fs::read_to_string(dir.join("type")).ok()?;
        if kind.trim() != "Battery" {
            return None;
        }
        let percent: u8 = fs::read_to_string(dir.join("capacity")).ok()?.trim().parse().ok()?;
        let status = fs::read_to_string(dir.join("status")).unwrap_or_default();
        Some(Battery { percent: percent.min(100), charging: status.trim() == "Charging" })
    })
}

pub fn read_wifi() -> Wifi {
    let interfaces = wireless_interfaces(Path::new("/sys/class/net"));
    if interfaces.is_empty() {
        return Wifi::Absent;
    }
    let operstate = |iface: &str| fs::read_to_string(format!("/sys/class/net/{iface}/operstate")).ok();
    let wireless = fs::read_to_string("/proc/net/wireless").unwrap_or_default();
    let state = wifi_state(&interfaces, &wireless, operstate);
    if state != Wifi::Disconnected {
        return state;
    }
    // Kernels without wireless extensions leave /proc/net/wireless empty: ask nl80211.
    let up: Vec<&String> = interfaces.iter().filter(|i| operstate(i).is_some_and(|s| s.trim() == "up")).collect();
    let mut iw_works = false;
    for iface in up.iter() {
        let Ok(output) = Command::new("iw").args(["dev", iface, "link"]).output() else { continue };
        iw_works = true;
        if let Some(dbm) = parse_iw_link(&String::from_utf8_lossy(&output.stdout)) {
            return Wifi::Signal(dbm_to_percent(dbm));
        }
    }
    // An interface is up but nothing reports its signal: call it connected.
    if !up.is_empty() && !iw_works { Wifi::Signal(100) } else { Wifi::Disconnected }
}

/// The signal in dBm from `iw dev <iface> link`, or `None` when not connected.
pub fn parse_iw_link(text: &str) -> Option<i32> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix("signal:"))
        .and_then(|rest| rest.split_whitespace().next()?.parse().ok())
}

/// A `/proc/meminfo` field in bytes.
pub(crate) fn meminfo_field(text: &str, name: &str) -> Option<u64> {
    let line = text.lines().find(|l| l.starts_with(name))?;
    let kib: u64 = line[name.len()..].trim().trim_end_matches("kB").trim().parse().ok()?;
    Some(kib * 1024)
}

/// Used (total minus available) and total memory from `/proc/meminfo`, in bytes.
pub fn parse_meminfo(text: &str) -> Option<(u64, u64)> {
    let total = meminfo_field(text, "MemTotal:")?;
    let available = meminfo_field(text, "MemAvailable:")?;
    Some((total.saturating_sub(available), total))
}

/// Used and total swap from `/proc/meminfo`, in bytes.
pub fn parse_swap(text: &str) -> Option<(u64, u64)> {
    let total = meminfo_field(text, "SwapTotal:")?;
    let free = meminfo_field(text, "SwapFree:")?;
    Some((total.saturating_sub(free), total))
}

/// The CPU package temperature: the `x86_pkg_temp` zone, else the hottest one.
fn read_temperature(root: &Path) -> Option<f64> {
    let mut hottest: Option<f64> = None;
    for entry in fs::read_dir(root).ok()?.flatten() {
        let dir = entry.path();
        let Some(milli) = fs::read_to_string(dir.join("temp")).ok().and_then(|t| t.trim().parse::<f64>().ok()) else {
            continue;
        };
        let celsius = milli / 1000.0;
        if fs::read_to_string(dir.join("type")).is_ok_and(|t| t.trim() == "x86_pkg_temp") {
            return Some(celsius);
        }
        hottest = Some(hottest.map_or(celsius, |h| h.max(celsius)));
    }
    hottest
}

/// NetworkManager's mapping: -50 dBm and better is 100%, -100 dBm is 0%.
pub fn dbm_to_percent(dbm: i32) -> u8 {
    (2 * (dbm + 100)).clamp(0, 100) as u8
}

/// Reads the status every two seconds on its own thread (wifi every six, the battery every
/// thirty) and hands it to the event loop.
pub fn start_worker(loop_handle: &LoopHandle<'static, crate::state::State>) {
    let (sender, receiver) = channel::channel::<SysInfo>();
    let inserted = loop_handle.insert_source(receiver, |event, _, state| {
        if let channel::Event::Msg(info) = event {
            state.irin.sysinfo = info;
            state.irin.refresh_menu();
        }
    });
    if let Err(err) = inserted {
        tracing::warn!("no status updates: {err}");
        return;
    }
    let spawned = std::thread::Builder::new().name("irin-status".into()).spawn(move || {
        crate::priority::background();
        let mut cpu = CpuSampler::default();
        let mut gpu = GpuSampler::default();
        let mut info = SysInfo::default();
        for tick in 0u64.. {
            if let Some(load) = cpu.sample() {
                info.cpu = Some(load);
            }
            info.gpu = gpu.sample();
            let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
            info.memory = parse_meminfo(&meminfo);
            info.swap = parse_swap(&meminfo);
            info.temperature = read_temperature(Path::new("/sys/class/thermal"));
            info.fans = read_fans(Path::new("/sys/class/hwmon"));
            let mut history = std::mem::take(&mut info.history);
            history.record(&info);
            info.history = history;
            if tick % 3 == 0 {
                info.wifi = read_wifi();
            }
            if tick % 15 == 0 {
                info.battery = read_battery();
            }
            if sender.send(info.clone()).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
    if let Err(err) = spawned {
        tracing::warn!("no status thread: {err}");
    }
}

fn wireless_interfaces(root: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(root) else { return Vec::new() };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().join("wireless").exists())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();
    names
}

fn wifi_state(interfaces: &[String], wireless: &str, operstate: impl Fn(&str) -> Option<String>) -> Wifi {
    let links = parse_wireless(wireless);
    let best = interfaces
        .iter()
        .filter(|iface| operstate(iface).is_some_and(|s| s.trim() == "up"))
        .filter_map(|iface| links.iter().find(|(name, _)| name == iface).map(|(_, q)| *q))
        .fold(None, |best: Option<f64>, q| Some(best.map_or(q, |b| b.max(q))));
    match best {
        // Link quality is reported out of 70 by most drivers.
        Some(q) => Wifi::Signal((q / 70.0 * 100.0).round().clamp(0.0, 100.0) as u8),
        None => Wifi::Disconnected,
    }
}

/// Interface names and link quality from /proc/net/wireless.
pub fn parse_wireless(text: &str) -> Vec<(String, f64)> {
    text.lines()
        .skip(2)
        .filter_map(|line| {
            let (name, rest) = line.split_once(':')?;
            let quality = rest.split_whitespace().nth(1)?.trim_end_matches('.').parse().ok()?;
            Some((name.trim().to_string(), quality))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fans_come_from_hwmon() {
        let root = std::env::temp_dir().join(format!("irin-hwmon-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mon = |n: u32, name: &str, files: &[(&str, &str)]| {
            let dir = root.join(format!("hwmon{n}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("name"), format!("{name}\n")).unwrap();
            for (file, text) in files {
                fs::write(dir.join(file), text).unwrap();
            }
        };
        mon(10, "thinkpad", &[("fan2_input", "1800\n"), ("fan1_input", "2140\n")]);
        mon(2, "nct6775", &[("fan1_input", "900"), ("fan1_label", "CPU fan\n"), ("temp1_input", "40000")]);
        mon(3, "coretemp", &[("temp1_input", "40000")]);
        mon(1, "acpi_fan", &[("fan1_input", "2140")]);
        let fans = read_fans(&root);
        fs::remove_dir_all(root.join("hwmon2")).unwrap();
        let alone = read_fans(&root);
        let _ = fs::remove_dir_all(&root);
        assert_eq!(alone.iter().map(|f| f.label.as_str()).collect::<Vec<_>>(), ["Fan 1", "Fan 2"], "one driver: plain names, no ACPI copy");
        assert_eq!(
            fans,
            vec![
                Fan { label: "CPU fan".into(), rpm: 900 },
                Fan { label: "thinkpad fan 1".into(), rpm: 2140 },
                Fan { label: "thinkpad fan 2".into(), rpm: 1800 },
            ],
            "by hwmon number, then fan number; labelled where hwmon says"
        );
    }

    const STAT_A: &str = "cpu  100 0 50 800 50 0 0 0 0 0\ncpu0 50 0 25 400 25 0 0 0 0 0\n";
    const STAT_B: &str = "cpu  160 0 70 900 70 0 0 0 0 0\ncpu0 80 0 35 450 35 0 0 0 0 0\n";

    #[test]
    fn gpu_load_from_idle_counters() {
        assert_eq!(busy_between((1000.0, 0.0), (1800.0, 1000.0)), Some(0.19999999999999996));
        assert_eq!(busy_between((1000.0, 0.0), (2000.0, 1000.0)), Some(0.0));
        assert_eq!(busy_between((1000.0, 0.0), (1000.0, 1000.0)), Some(1.0));
        assert_eq!(busy_between((1000.0, 0.0), (900.0, 1000.0)), None, "a counter that went back");
        assert_eq!(busy_between((1000.0, 5.0), (1000.0, 5.0)), None);
    }

    #[test]
    fn xe_render_gt_is_found() {
        let dir = std::env::temp_dir().join(format!("irin-gpu-{}", std::process::id()));
        let gt = |n: &str, name: &str| {
            let p = dir.join(format!("card0/device/tile0/{n}/gtidle"));
            fs::create_dir_all(&p).unwrap();
            fs::write(p.join("name"), format!("{name}\n")).unwrap();
            fs::write(p.join("idle_residency_ms"), "5\n").unwrap();
        };
        gt("gt1", "gt1-mc");
        gt("gt0", "gt0-rc");
        fs::create_dir_all(dir.join("card0-eDP-1")).unwrap();
        let found = find_gpu(&dir);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(found, Some(GpuSource::IdleMs(dir.join("card0/device/tile0/gt0/gtidle/idle_residency_ms"))));
    }

    #[test]
    fn history_keeps_the_last_minutes() {
        let mut h = History::default();
        for i in 0..(HISTORY + 5) {
            h.record(&SysInfo { cpu: Some(i as f64 / 1000.0), memory: Some((1, 4)), ..SysInfo::default() });
        }
        assert_eq!(h.cpu.len(), HISTORY);
        assert_eq!(h.cpu.back().copied(), Some((HISTORY + 4) as f32 / 1000.0));
        assert_eq!(h.memory.back().copied(), Some(0.25));
        assert!(h.gpu.is_empty());
    }

    #[test]
    fn cpu_load_from_deltas() {
        assert_eq!(parse_proc_stat(STAT_A), Some((1000, 850)));
        let mut sampler = CpuSampler::default();
        assert_eq!(sampler.feed(STAT_A), None, "the first sample has nothing to compare with");
        // 200 jiffies passed, 120 of them idle (100 idle + 20 iowait).
        let load = sampler.feed(STAT_B).unwrap();
        assert!((load - 0.4).abs() < 1e-9, "{load}");
    }

    #[test]
    fn memory_and_temperature() {
        let meminfo = "MemTotal:       32000000 kB\nMemFree:         1000000 kB\nMemAvailable:   20000000 kB\n";
        assert_eq!(parse_meminfo(meminfo), Some((12_000_000 * 1024, 32_000_000 * 1024)));
        assert_eq!(parse_meminfo("MemTotal: 1 kB\n"), None);
        let swap = "SwapTotal:       8000000 kB\nSwapFree:        6000000 kB\n";
        assert_eq!(parse_swap(swap), Some((2_000_000 * 1024, 8_000_000 * 1024)));
        assert_eq!(parse_swap(meminfo), None);
        let root = std::env::temp_dir().join(format!("irin-thermal-{}", std::process::id()));
        for (zone, kind, milli) in [("thermal_zone0", "acpitz", "70000"), ("thermal_zone1", "x86_pkg_temp", "61500")] {
            std::fs::create_dir_all(root.join(zone)).unwrap();
            std::fs::write(root.join(zone).join("type"), kind).unwrap();
            std::fs::write(root.join(zone).join("temp"), milli).unwrap();
        }
        assert_eq!(read_temperature(&root), Some(61.5));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn wireless_quality() {
        let text = "Inter-| sta-|   Quality        |   Discarded packets               | Missed | WE\n \
                    face | tus | link level noise |  nwid  crypt   frag  retry   misc | beacon | 22\n \
                    wlan0: 0000   58.  -52.  -256        0      0      0      0     63        0\n";
        assert_eq!(parse_wireless(text), vec![("wlan0".to_string(), 58.0)]);
        let ifaces = vec!["wlan0".to_string()];
        let up = |_: &str| Some("up\n".to_string());
        let down = |_: &str| Some("down\n".to_string());
        assert_eq!(wifi_state(&ifaces, text, up), Wifi::Signal(83));
        assert_eq!(wifi_state(&ifaces, text, down), Wifi::Disconnected);
        assert_eq!(wifi_state(&ifaces, "", up), Wifi::Disconnected);
        assert_eq!(Wifi::Signal(83).bars(), 4);
        assert_eq!(Wifi::Signal(30).bars(), 2);
    }

    #[test]
    fn iw_link_signal() {
        let connected = "Connected to 00:11:22:33:44:55 (on wlan0)\n\tSSID: x\n\tfreq: 2447.0\n\tsignal: -59 dBm\n\trx bitrate: 121.5 MBit/s\n";
        assert_eq!(parse_iw_link(connected), Some(-59));
        assert_eq!(parse_iw_link("Not connected.\n"), None);
        assert_eq!(dbm_to_percent(-59), 82);
        assert_eq!(dbm_to_percent(-40), 100);
        assert_eq!(dbm_to_percent(-105), 0);
    }

    #[test]
    fn battery_from_sysfs() {
        let root = std::env::temp_dir().join(format!("irin-psu-{}", std::process::id()));
        let ac = root.join("AC");
        let bat = root.join("BAT0");
        fs::create_dir_all(&ac).unwrap();
        fs::create_dir_all(&bat).unwrap();
        fs::write(ac.join("type"), "Mains\n").unwrap();
        fs::write(bat.join("type"), "Battery\n").unwrap();
        fs::write(bat.join("capacity"), "77\n").unwrap();
        fs::write(bat.join("status"), "Charging\n").unwrap();
        assert_eq!(read_battery_in(&root), Some(Battery { percent: 77, charging: true }));
        fs::write(bat.join("status"), "Discharging\n").unwrap();
        assert_eq!(read_battery_in(&root), Some(Battery { percent: 77, charging: false }));
        fs::remove_dir_all(&root).ok();
    }
}
