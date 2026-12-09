//! The apps behind the System page's graphs: the processes grouped by app as `meminfo` groups
//! them, with their share of the CPU or the GPU, or the memory they hold.
//!
//! Read on a thread of its own that exists only while a flyout shows them: `watch_procs` starts
//! it when one opens and drops it when it closes. It reads only what the open view needs: the
//! CPU view `stat` and `cmdline`, the GPU view also the DRM file descriptors, and only the
//! memory view `smaps_rollup` (a few hundred milliseconds of kernel time over every process).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use smithay::reexports::calloop::{LoopHandle, channel};

/// How many groups a view lists.
pub const TOP: usize = 20;

/// What a flyout shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProcView {
    Cpu,
    Gpu,
    Memory,
}

impl ProcView {
    /// How often it is read.
    pub fn every(self) -> Duration {
        match self {
            ProcView::Memory => Duration::from_secs(4),
            ProcView::Cpu | ProcView::Gpu => Duration::from_secs(2),
        }
    }

    /// `cpu`, `gpu` or `memory`.
    pub fn parse(name: &str) -> Option<ProcView> {
        match name {
            "cpu" => Some(ProcView::Cpu),
            "gpu" => Some(ProcView::Gpu),
            "memory" | "mem" => Some(ProcView::Memory),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            ProcView::Cpu => "cpu",
            ProcView::Gpu => "gpu",
            ProcView::Memory => "memory",
        }
    }
}

/// An app's processes (or a tmpfs mount's files), summed. Sizes in bytes, shares 0..=1.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Group {
    pub name: String,
    pub procs: u32,
    /// Its process's id, when it has one process.
    pub pid: Option<u32>,
    pub threads: u32,
    /// Share of all the CPUs over the last interval.
    pub cpu: f64,
    pub rss: u64,
    /// Proportional set size: shared pages split among the processes mapping them.
    pub pss: u64,
    /// Swap, split the same way (SwapPss).
    pub swap: u64,
    /// Private memory: the least that ending the whole group frees.
    pub uss: u64,
    /// GPU buffers in system RAM (shared ones counted half).
    pub gpu: u64,
    /// PSS + swap + GPU, or a tmpfs mount's files.
    pub total: u64,
    /// Share of the GPU's render (and compute) engines and of its video engines.
    pub render: f64,
    pub video: f64,
    /// A tmpfs mount, not processes.
    pub tmpfs: bool,
}

impl Group {
    fn named(name: &str) -> Group {
        Group { name: name.to_string(), ..Group::default() }
    }

    /// Adds a process to the group.
    fn count(&mut self, pid: u32) {
        self.pid = if self.procs == 0 { Some(pid) } else { None };
        self.procs += 1;
    }

    /// Adds another group's figures (into a total).
    fn add(&mut self, other: &Group) {
        self.procs += other.procs;
        self.pid = None;
        self.threads += other.threads;
        self.cpu += other.cpu;
        self.rss += other.rss;
        self.pss += other.pss;
        self.swap += other.swap;
        self.uss += other.uss;
        self.gpu += other.gpu;
        self.total += other.total;
        self.render += other.render;
        self.video += other.video;
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CpuHeader {
    /// Busy share of all CPUs, and the part of it spent in interrupts.
    pub load: f64,
    pub irq: f64,
    pub loadavg: Option<[f64; 3]>,
    /// Runnable tasks and all tasks (threads), from /proc/loadavg.
    pub running: u32,
    pub tasks: u32,
    pub cores: usize,
    pub uptime: Option<Duration>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GpuHeader {
    pub driver: Option<String>,
    /// Current and highest frequency in MHz (current 0: asleep).
    pub freq: Option<(u32, u32)>,
    pub clients: usize,
    /// Every client's share of the render and video engines, summed.
    pub render: f64,
    pub video: f64,
    pub memory: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MemHeader {
    pub total: u64,
    pub available: u64,
    pub swaps: Vec<SwapDevice>,
}

/// A swap device from /proc/swaps, in bytes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SwapDevice {
    /// `zram0`, `swapfile`.
    pub name: String,
    pub size: u64,
    pub used: u64,
    pub priority: i32,
    pub zram: Option<Zram>,
}

/// What a zram device's pages take.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Zram {
    pub compressed: u64,
    /// RAM it takes (compressed data and its overhead).
    pub ram: u64,
    pub ratio: f64,
    /// Written back to its backing device.
    pub on_disk: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum Header {
    #[default]
    None,
    Cpu(CpuHeader),
    Gpu(GpuHeader),
    Memory(MemHeader),
}

/// A view's figures.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Procs {
    /// The view they were read for (none yet: nothing read).
    pub view: Option<ProcView>,
    pub header: Header,
    /// The top groups, the biggest first.
    pub groups: Vec<Group>,
    /// The groups after them, summed, and how many there are.
    pub other: Group,
    pub other_groups: usize,
    /// Every group summed.
    pub all: Group,
    /// Processes of other users whose figures can't be read.
    pub unreadable: usize,
}

/// A process's `/proc/<pid>/stat`.
#[derive(Debug, Clone, PartialEq)]
pub struct Stat {
    pub comm: String,
    pub ppid: u32,
    /// Clock ticks in user and kernel mode.
    pub utime: u64,
    pub stime: u64,
    pub threads: u32,
    /// Clock ticks after boot when it started (with the pid, names the process).
    pub start: u64,
    /// Resident pages.
    pub rss: u64,
}

/// Parses `/proc/<pid>/stat`. The name is between the first `(` and the last `)` (it may hold
/// spaces and parentheses); the fields after it are counted from the state (0).
pub fn stat_fields(text: &str) -> Option<Stat> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let comm = text.get(open + 1..close)?.to_string();
    let fields: Vec<&str> = text.get(close + 1..)?.split_whitespace().collect();
    fn num<T: std::str::FromStr>(fields: &[&str], i: usize) -> Option<T> {
        fields.get(i)?.parse().ok()
    }
    Some(Stat {
        comm,
        ppid: num(&fields, 1)?,
        utime: num(&fields, 11)?,
        stime: num(&fields, 12)?,
        threads: num(&fields, 17)?,
        start: num(&fields, 19)?,
        rss: num(&fields, 21)?,
    })
}

/// A command line split into its arguments; a process that retitled itself (chromium's helpers)
/// has them in one string joined with spaces.
fn parse_cmdline(raw: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(raw);
    let text = text.trim_end_matches('\0');
    let parts: Vec<String> = text.split('\0').map(str::to_string).collect();
    if parts.len() == 1 { parts[0].split_whitespace().map(str::to_string).collect() } else { parts }
}

/// A process as the views group it.
#[derive(Debug, Clone)]
struct Proc {
    stat: Stat,
    argv: Vec<String>,
}

/// Generic runtimes, labelled by the app they run (electron, electron39, python3.13...).
fn is_runtime(comm: &str) -> bool {
    let digits = |rest: &str, dots: bool| rest.chars().all(|c| c.is_ascii_digit() || (dots && c == '.'));
    match comm {
        "node" | "java" | "ruby" | "perl" | "bun" | "deno" => true,
        _ => comm.strip_prefix("electron").is_some_and(|r| digits(r, false)) || comm.strip_prefix("python").is_some_and(|r| digits(r, true)),
    }
}

/// Path components that say nothing about the app: /usr/lib/slack/resources/app.asar → slack.
const GENERIC: &[&str] = &["app", "main", "index", "cli", "__main__", "resources", "dist", "out", "lib", "bin", "src", "build"];

/// The last meaningful component of a path, without its extension.
fn stem(path: &str) -> String {
    let parts: Vec<&str> = path
        .trim_end_matches('/')
        .split('/')
        .filter(|p| !p.is_empty())
        .map(|p| [".py", ".js", ".mjs", ".cjs", ".jar", ".asar"].iter().find_map(|ext| p.strip_suffix(ext)).unwrap_or(p))
        .collect();
    parts.iter().rev().find(|p| !GENERIC.contains(p)).or(parts.last()).map_or_else(|| path.to_string(), |p| p.to_string())
}

/// A Java main class (`org.gradle.launcher.daemon.bootstrap.GradleDaemon`).
fn is_java_main(arg: &str) -> bool {
    let part = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$');
    arg.contains('.') && arg.split('.').all(part)
}

/// The app a runtime runs: `slack` for electron …/slack/resources/app.asar, `GradleDaemon` for
/// java … org.gradle….GradleDaemon, the module for python -m.
fn app_name(comm: &str, argv: &[String]) -> Option<String> {
    let args = argv.get(1..).unwrap_or_default();
    if comm == "java" {
        if let Some(i) = args.iter().position(|a| a == "-jar")
            && let Some(jar) = args.get(i + 1)
        {
            return Some(stem(jar));
        }
        // The main class: not a class path's value, nor a jar.
        let class_path = |i: usize| i > 0 && matches!(args[i - 1].as_str(), "-cp" | "-classpath" | "--class-path");
        return (0..args.len())
            .find(|&i| !class_path(i) && !args[i].ends_with(".jar") && is_java_main(&args[i]))
            .and_then(|i| args[i].rsplit('.').next())
            .map(str::to_string);
    }
    for (i, arg) in args.iter().enumerate() {
        if arg == "-c" || arg == "-e" {
            return Some(arg.clone());
        }
        if arg == "-m" && i + 1 < args.len() {
            return Some(args[i + 1].clone());
        }
        if !arg.starts_with('-') {
            return Some(stem(arg));
        }
    }
    None
}

/// The name of the group a process joins.
struct Labels<'a> {
    procs: &'a HashMap<u32, Proc>,
    known: HashMap<u32, String>,
}

impl<'a> Labels<'a> {
    fn new(procs: &'a HashMap<u32, Proc>) -> Labels<'a> {
        Labels { procs, known: HashMap::new() }
    }

    fn of(&mut self, pid: u32) -> String {
        self.label(pid, 0)
    }

    fn label(&mut self, pid: u32, depth: u32) -> String {
        if let Some(name) = self.known.get(&pid) {
            return name.clone();
        }
        let Some(proc) = self.procs.get(&pid) else { return String::new() };
        let comm = &proc.stat.comm;
        // The kernel's own threads (kthreadd's children): one group, not hundreds of kworkers.
        if pid == 2 || proc.stat.ppid == 2 {
            return "kernel threads".into();
        }
        let mut name = comm.clone();
        // The kernel cuts names at 15 characters: the program's file name is the whole one.
        let exe = proc.argv.first().map(|a| a.rsplit('/').next().unwrap_or(a)).unwrap_or_default();
        if comm.len() == 15 && exe.starts_with(comm.as_str()) {
            name = exe.to_string();
        }
        if is_runtime(comm) {
            let parent = proc.stat.ppid;
            if self.procs.get(&parent).is_some_and(|p| p.stat.comm == *comm) && depth < 64 {
                // Zygotes, renderers, workers: named like the root of their tree.
                name = self.label(parent, depth + 1);
            } else if let Some(app) = app_name(comm, &proc.argv) {
                name = format!("{comm} ({app})");
            }
        }
        self.known.insert(pid, name.clone());
        name
    }
}

/// The top `TOP` groups by `key` (largest first), the rest summed, and everything summed.
fn rank(mut groups: Vec<Group>, key: impl Fn(&Group) -> (f64, u64)) -> (Vec<Group>, Group, usize, Group) {
    groups.sort_by(|a, b| {
        let (ka, kb) = (key(a), key(b));
        kb.0.total_cmp(&ka.0).then(kb.1.cmp(&ka.1)).then(a.name.cmp(&b.name))
    });
    let mut all = Group::named("all");
    groups.iter().for_each(|g| all.add(g));
    let rest = groups.split_off(groups.len().min(TOP));
    let mut other = Group::named("other");
    rest.iter().for_each(|g| other.add(g));
    (groups, other, rest.len(), all)
}

/// A DRM client's engine counter: busy time (ns) or busy cycles out of `total` cycles.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Engine {
    busy: u64,
    total: Option<u64>,
    /// Engines of this class it may run on at once.
    capacity: u64,
}

/// What a DRM file descriptor's fdinfo says.
#[derive(Debug, Clone, Default, PartialEq)]
struct DrmClient {
    driver: Option<String>,
    pdev: Option<String>,
    id: u64,
    engines: HashMap<String, Engine>,
    /// Buffers in system RAM, in bytes, shared ones counted half (as `meminfo`).
    memory: u64,
}

impl DrmClient {
    fn key(&self) -> (String, u64) {
        (self.pdev.clone().unwrap_or_default(), self.id)
    }
}

/// Parses a DRM fdinfo (the kernel's drm-usage-stats): `drm-engine-<e>: N ns` (i915, amdgpu),
/// `drm-cycles-<e>`/`drm-total-cycles-<e>` (xe), `drm-resident-<region>: N KiB`.
fn parse_fdinfo(text: &str) -> Option<DrmClient> {
    let mut client = DrmClient::default();
    let mut id = None;
    let (mut resident, mut shared) = (0u64, 0u64);
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        let mut words = value.split_whitespace();
        let (first, unit) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
        let number = first.parse::<u64>().ok();
        match key {
            "drm-client-id" => id = number,
            "drm-pdev" => client.pdev = Some(first.to_string()),
            "drm-driver" => client.driver = Some(first.to_string()),
            _ => {}
        }
        let Some(n) = number else { continue };
        if let Some(name) = key.strip_prefix("drm-engine-capacity-") {
            engine(&mut client, name).capacity = n.max(1);
        } else if let Some(name) = key.strip_prefix("drm-engine-") {
            engine(&mut client, name).busy = n;
        } else if let Some(name) = key.strip_prefix("drm-total-cycles-") {
            engine(&mut client, name).total = Some(n);
        } else if let Some(name) = key.strip_prefix("drm-cycles-") {
            engine(&mut client, name).busy = n;
        } else if let Some((kind, region)) = key.strip_prefix("drm-").and_then(|k| k.split_once('-'))
            && (kind == "resident" || kind == "shared")
            && system_region(region)
        {
            let bytes = match unit {
                "" => n,
                "KiB" => n << 10,
                "MiB" => n << 20,
                "GiB" => n << 30,
                _ => 0,
            };
            if kind == "resident" { resident += bytes } else { shared += bytes }
        }
    }
    client.id = id?;
    client.memory = resident - shared.min(resident) / 2;
    Some(client)
}

fn engine<'a>(client: &'a mut DrmClient, name: &str) -> &'a mut Engine {
    client.engines.entry(name.to_string()).or_insert(Engine { capacity: 1, ..Engine::default() })
}

/// Regions in system RAM (xe's system and gtt, i915's system0, amdgpu's cpu and gtt), not VRAM
/// or stolen memory.
fn system_region(region: &str) -> bool {
    region == "gtt" || region == "cpu" || region.strip_prefix("system").is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EngineClass {
    Render,
    Video,
}

fn engine_class(name: &str) -> Option<EngineClass> {
    match name {
        "rcs" | "render" | "gfx" | "ccs" | "compute" => Some(EngineClass::Render),
        "vcs" | "vecs" | "video" | "video-enhance" | "video_enhance" | "dec" | "enc" | "jpeg" => Some(EngineClass::Video),
        _ => None,
    }
}

/// An engine's busy share between two readings, `wall_ns` apart.
fn engine_share(before: &Engine, now: &Engine, wall_ns: u64) -> Option<f64> {
    let busy = now.busy.checked_sub(before.busy)?;
    let span = match (before.total, now.total) {
        (Some(a), Some(b)) => b.checked_sub(a)?,
        (None, None) => wall_ns,
        _ => return None,
    };
    (span > 0).then(|| (busy as f64 / span as f64 / now.capacity.max(1) as f64).clamp(0.0, 1.0))
}

/// The DRM clients a process holds (`/proc/<pid>/fd` links into /dev/dri).
fn drm_clients(proc_dir: &Path) -> io::Result<Vec<DrmClient>> {
    let mut clients = Vec::new();
    for entry in fs::read_dir(proc_dir.join("fd"))?.flatten() {
        let Ok(target) = fs::read_link(entry.path()) else { continue };
        if !target.starts_with("/dev/dri/") {
            continue;
        }
        let info = fs::read_to_string(proc_dir.join("fdinfo").join(entry.file_name())).unwrap_or_default();
        clients.extend(parse_fdinfo(&info));
    }
    Ok(clients)
}

/// A process's smaps_rollup figures, in bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Smaps {
    pss: u64,
    swap: u64,
    uss: u64,
    rss: u64,
}

fn parse_smaps_rollup(text: &str) -> Smaps {
    let mut smaps = Smaps::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        let Some(kib) = value.trim().strip_suffix("kB").and_then(|v| v.trim().parse::<u64>().ok()) else { continue };
        let bytes = kib << 10;
        match key {
            "Pss" => smaps.pss = bytes,
            "SwapPss" => smaps.swap = bytes,
            "Private_Clean" | "Private_Dirty" => smaps.uss += bytes,
            "Rss" => smaps.rss = bytes,
            _ => {}
        }
    }
    smaps
}

/// Total, idle and interrupt jiffies from /proc/stat's `cpu` line, and the number of CPUs.
fn cpu_times(stat: &str) -> Option<(u64, u64, u64, usize)> {
    let (total, idle) = crate::ui::sysinfo::parse_proc_stat(stat)?;
    let line = stat.lines().find(|l| l.starts_with("cpu "))?;
    let fields: Vec<u64> = line.split_whitespace().skip(1).filter_map(|f| f.parse().ok()).collect();
    let irq = fields.get(5).copied().unwrap_or(0) + fields.get(6).copied().unwrap_or(0);
    let cores = stat.lines().filter(|l| l.strip_prefix("cpu").is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()))).count();
    Some((total, idle, irq, cores))
}

/// The load averages and the runnable and all tasks from /proc/loadavg.
fn parse_loadavg(text: &str) -> Option<([f64; 3], u32, u32)> {
    let mut fields = text.split_whitespace();
    let mut load = [0.0; 3];
    for l in &mut load {
        *l = fields.next()?.parse().ok()?;
    }
    let (running, tasks) = fields.next()?.split_once('/')?;
    Some((load, running.parse().ok()?, tasks.parse().ok()?))
}

/// The swap devices in /proc/swaps (sizes in KiB there), zram ones with what their pages take.
fn read_swaps(swaps: &str, sys_block: &Path) -> Vec<SwapDevice> {
    swaps
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let (path, size, used, priority) = (fields.first()?, fields.get(2)?.parse::<u64>().ok()?, fields.get(3)?.parse::<u64>().ok()?, fields.get(4)?.parse().ok()?);
            let path = path.replace("\\040", " ");
            let name = path.rsplit('/').next().unwrap_or(&path).to_string();
            let zram = name.starts_with("zram").then(|| read_zram(&sys_block.join(&name))).flatten();
            Some(SwapDevice { name, size: size << 10, used: used << 10, priority, zram })
        })
        .collect()
}

/// A zram device's mm_stat (and what it wrote back to disk, from bd_stat).
fn read_zram(dir: &Path) -> Option<Zram> {
    let read = |name: &str| fs::read_to_string(dir.join(name)).ok();
    let mm: Vec<u64> = read("mm_stat")?.split_whitespace().filter_map(|f| f.parse().ok()).collect();
    let (orig, compressed, ram) = (*mm.first()?, *mm.get(1)?, *mm.get(2)?);
    let backed = read("backing_dev").is_some_and(|b| b.trim() != "none");
    let on_disk = if backed { read("bd_stat").and_then(|b| b.split_whitespace().next()?.parse::<u64>().ok()).unwrap_or(0) * 4096 } else { 0 };
    let ratio = orig.saturating_sub(on_disk) as f64 / compressed.max(1) as f64;
    Some(Zram { compressed, ram, ratio, on_disk })
}

/// A row for each tmpfs mount holding files (bind mounts once), but /dev/shm: its segments are
/// mapped by the processes using them, so their PSS has them already.
fn tmpfs_rows(mounts: &str) -> Vec<Group> {
    let mut devices = HashSet::new();
    let mut rows = Vec::new();
    for line in mounts.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let (Some(target), Some(&"tmpfs")) = (fields.get(1), fields.get(2)) else { continue };
        let target = target.replace("\\040", " ");
        if target == "/dev/shm" {
            continue;
        }
        let (Ok(vfs), Ok(stat)) = (rustix::fs::statvfs(target.as_str()), rustix::fs::stat(target.as_str())) else { continue };
        let used = vfs.f_blocks.saturating_sub(vfs.f_bfree) * vfs.f_frsize;
        if used > 0 && devices.insert(stat.st_dev) {
            rows.push(Group { name: format!("tmpfs {target}"), total: used, tmpfs: true, ..Group::default() });
        }
    }
    rows
}

/// The GPU's driver and its current and highest frequency (MHz), from the first card that
/// tells them: xe, i915 or amdgpu.
fn gpu_freq(drm: &Path) -> (Option<String>, Option<(u32, u32)>) {
    let mut cards: Vec<PathBuf> = fs::read_dir(drm)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("card") && !n.contains('-')))
        .collect();
    cards.sort();
    let read = |path: PathBuf| -> Option<u32> { fs::read_to_string(path).ok()?.trim().parse().ok() };
    for card in cards {
        let Some(driver) = fs::read_link(card.join("device/driver")).ok().and_then(|l| l.file_name()?.to_str().map(str::to_string)) else {
            continue;
        };
        let xe = card.join("device/tile0/gt0/freq0");
        let freq = read(xe.join("act_freq"))
            .zip(read(xe.join("max_freq")))
            .or_else(|| read(card.join("gt_act_freq_mhz")).zip(read(card.join("gt_max_freq_mhz"))))
            .or_else(|| {
                // amdgpu: "1: 2000Mhz *", the current level starred.
                let levels = fs::read_to_string(card.join("device/pp_dpm_sclk")).ok()?;
                let mhz = |l: &str| l.split_whitespace().nth(1)?.trim_end_matches("Mhz").trim_end_matches("MHz").parse::<u32>().ok();
                let current = levels.lines().find(|l| l.trim_end().ends_with('*')).and_then(mhz)?;
                Some((current, levels.lines().filter_map(mhz).max()?))
            });
        return (Some(driver), freq);
    }
    (None, None)
}

/// What a sampler gives: the view's figures, or `None` while it needs a second reading.
pub trait Sample {
    fn sample(&mut self, view: ProcView) -> Option<Procs>;
    /// Forgets the last readings (another view).
    fn reset(&mut self);
}

/// The last CPU reading: jiffies of all CPUs, and each process's ticks by (pid, start).
struct CpuBase {
    total: u64,
    idle: u64,
    irq: u64,
    ticks: HashMap<(u32, u64), u64>,
}

/// Reads /proc (and /sys for the GPU's frequency and zram).
pub struct Sampler {
    proc: PathBuf,
    sys: PathBuf,
    page: u64,
    /// Command lines by (pid, start): they rarely change, so each is read once.
    argv: HashMap<(u32, u64), Vec<String>>,
    cpu: Option<CpuBase>,
    /// Each GPU client's engines at its last reading.
    gpu: HashMap<(String, u64), (Instant, HashMap<String, Engine>)>,
}

impl Sampler {
    pub fn new() -> Sampler {
        Sampler::at(Path::new("/proc"), Path::new("/sys"))
    }

    fn at(proc: &Path, sys: &Path) -> Sampler {
        // SAFETY: sysconf only reads a constant.
        let page = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok().filter(|p| *p > 0).unwrap_or(4096);
        Sampler { proc: proc.to_path_buf(), sys: sys.to_path_buf(), page, argv: HashMap::new(), cpu: None, gpu: HashMap::new() }
    }

    /// Every process, by pid.
    fn processes(&mut self) -> HashMap<u32, Proc> {
        let mut procs = HashMap::new();
        let mut seen = HashSet::new();
        for entry in fs::read_dir(&self.proc).into_iter().flatten().flatten() {
            let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
            let Some(stat) = fs::read_to_string(entry.path().join("stat")).ok().as_deref().and_then(stat_fields) else { continue };
            let key = (pid, stat.start);
            seen.insert(key);
            let argv = self.argv.entry(key).or_insert_with(|| parse_cmdline(&fs::read(entry.path().join("cmdline")).unwrap_or_default())).clone();
            procs.insert(pid, Proc { stat, argv });
        }
        self.argv.retain(|key, _| seen.contains(key));
        procs
    }

    fn sample_cpu(&mut self) -> Option<Procs> {
        let stat = fs::read_to_string(self.proc.join("stat")).ok()?;
        let (total, idle, irq, cores) = cpu_times(&stat)?;
        let procs = self.processes();
        let ticks: HashMap<(u32, u64), u64> = procs.iter().map(|(pid, p)| ((*pid, p.stat.start), p.stat.utime + p.stat.stime)).collect();
        let last = self.cpu.replace(CpuBase { total, idle, irq, ticks });
        let last = last?;
        let span = total.checked_sub(last.total).filter(|d| *d > 0)? as f64;
        let mut labels = Labels::new(&procs);
        let mut groups: HashMap<String, Group> = HashMap::new();
        let mut pids: Vec<&u32> = procs.keys().collect();
        pids.sort_unstable();
        for pid in pids {
            let proc = &procs[pid];
            let now = proc.stat.utime + proc.stat.stime;
            // Started since the last reading: all its time is in this interval.
            let before = last.ticks.get(&(*pid, proc.stat.start)).copied().unwrap_or(0);
            let name = labels.of(*pid);
            let group = groups.entry(name.clone()).or_insert_with(|| Group::named(&name));
            group.count(*pid);
            group.threads += proc.stat.threads;
            group.cpu += now.saturating_sub(before) as f64 / span;
            group.rss += proc.stat.rss * self.page;
        }
        let (top, other, other_groups, all) = rank(groups.into_values().collect(), |g| (g.cpu, g.rss));
        let loadavg = fs::read_to_string(self.proc.join("loadavg")).ok().as_deref().and_then(parse_loadavg);
        let uptime = fs::read_to_string(self.proc.join("uptime"))
            .ok()
            .and_then(|u| u.split_whitespace().next()?.parse::<f64>().ok())
            .map(Duration::from_secs_f64);
        let header = CpuHeader {
            load: (1.0 - idle.saturating_sub(last.idle) as f64 / span).clamp(0.0, 1.0),
            irq: (irq.saturating_sub(last.irq) as f64 / span).clamp(0.0, 1.0),
            loadavg: loadavg.map(|(l, _, _)| l),
            running: loadavg.map_or(0, |(_, r, _)| r),
            tasks: loadavg.map_or(0, |(_, _, t)| t),
            cores,
            uptime,
        };
        Some(Procs { view: Some(ProcView::Cpu), header: Header::Cpu(header), groups: top, other, other_groups, all, unreadable: 0 })
    }

    /// Each process's DRM clients, each client once (an fd inherited across fork is still one
    /// client: it goes to the lowest pid), and how many processes' fds can't be read.
    fn clients(&self, procs: &HashMap<u32, Proc>) -> (Vec<(u32, DrmClient)>, usize) {
        let mut pids: Vec<&u32> = procs.keys().collect();
        pids.sort_unstable();
        let mut seen = HashSet::new();
        let mut clients = Vec::new();
        let mut unreadable = 0;
        for pid in pids {
            // Kernel threads hold no files (and their fds can't be listed).
            if *pid == 2 || procs[pid].stat.ppid == 2 {
                continue;
            }
            match drm_clients(&self.proc.join(pid.to_string())) {
                Ok(found) => clients.extend(found.into_iter().filter(|c| seen.insert(c.key())).map(|c| (*pid, c))),
                Err(err) if err.kind() == io::ErrorKind::PermissionDenied => unreadable += 1,
                Err(_) => {}
            }
        }
        (clients, unreadable)
    }

    fn sample_gpu(&mut self) -> Option<Procs> {
        let procs = self.processes();
        let (clients, unreadable) = self.clients(&procs);
        let now = Instant::now();
        let first = self.gpu.is_empty();
        let mut readings = HashMap::new();
        let mut labels = Labels::new(&procs);
        let mut groups: HashMap<String, Group> = HashMap::new();
        let mut header = GpuHeader::default();
        let mut members: HashMap<String, HashSet<u32>> = HashMap::new();
        for (pid, client) in &clients {
            let name = labels.of(*pid);
            let group = groups.entry(name.clone()).or_insert_with(|| Group::named(&name));
            if members.entry(name).or_default().insert(*pid) {
                group.count(*pid);
            }
            group.gpu += client.memory;
            group.total += client.memory;
            if let Some((then, engines)) = self.gpu.get(&client.key()) {
                let wall = u64::try_from(now.duration_since(*then).as_nanos()).unwrap_or(u64::MAX);
                for (engine, reading) in &client.engines {
                    let Some(share) = engines.get(engine).and_then(|before| engine_share(before, reading, wall)) else { continue };
                    match engine_class(engine) {
                        Some(EngineClass::Render) => group.render += share,
                        Some(EngineClass::Video) => group.video += share,
                        None => {}
                    }
                }
            }
            header.driver = header.driver.or_else(|| client.driver.clone());
            readings.insert(client.key(), (now, client.engines.clone()));
        }
        self.gpu = readings;
        // Shares need a second reading (no client at all: nothing to wait for).
        if first && !clients.is_empty() {
            return None;
        }
        for group in groups.values_mut() {
            group.render = group.render.min(1.0);
            group.video = group.video.min(1.0);
        }
        let (top, other, other_groups, all) = rank(groups.into_values().collect(), |g| (g.render + g.video, g.gpu));
        let (driver, freq) = gpu_freq(&self.sys.join("class/drm"));
        header.driver = driver.or(header.driver);
        header.freq = freq;
        header.clients = clients.len();
        header.render = all.render.min(1.0);
        header.video = all.video.min(1.0);
        header.memory = all.gpu;
        Some(Procs { view: Some(ProcView::Gpu), header: Header::Gpu(header), groups: top, other, other_groups, all, unreadable })
    }

    fn sample_memory(&mut self) -> Option<Procs> {
        let procs = self.processes();
        let (clients, _) = self.clients(&procs);
        let mut gpu: HashMap<u32, u64> = HashMap::new();
        for (pid, client) in &clients {
            *gpu.entry(*pid).or_default() += client.memory;
        }
        let mut labels = Labels::new(&procs);
        let mut groups: HashMap<String, Group> = HashMap::new();
        let mut unreadable = 0;
        let mut pids: Vec<&u32> = procs.keys().collect();
        pids.sort_unstable();
        for pid in pids {
            let text = match fs::read_to_string(self.proc.join(pid.to_string()).join("smaps_rollup")) {
                Ok(text) => text,
                Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                    unreadable += 1;
                    continue;
                }
                Err(_) => continue,
            };
            // Kernel threads and zombies: no address space.
            if text.trim().is_empty() {
                continue;
            }
            let smaps = parse_smaps_rollup(&text);
            let gpu = gpu.get(pid).copied().unwrap_or(0);
            let name = labels.of(*pid);
            let group = groups.entry(name.clone()).or_insert_with(|| Group::named(&name));
            group.count(*pid);
            group.pss += smaps.pss;
            group.swap += smaps.swap;
            group.uss += smaps.uss;
            group.rss += smaps.rss;
            group.gpu += gpu;
            group.total += smaps.pss + smaps.swap + gpu;
        }
        let mut groups: Vec<Group> = groups.into_values().collect();
        groups.extend(tmpfs_rows(&fs::read_to_string(self.proc.join("mounts")).unwrap_or_default()));
        let (top, other, other_groups, all) = rank(groups, |g| (g.total as f64, 0));
        let meminfo = fs::read_to_string(self.proc.join("meminfo")).unwrap_or_default();
        let field = |name: &str| crate::ui::sysinfo::meminfo_field(&meminfo, name).unwrap_or(0);
        let header = MemHeader {
            total: field("MemTotal:"),
            available: field("MemAvailable:"),
            swaps: read_swaps(&fs::read_to_string(self.proc.join("swaps")).unwrap_or_default(), &self.sys.join("block")),
        };
        Some(Procs { view: Some(ProcView::Memory), header: Header::Memory(header), groups: top, other, other_groups, all, unreadable })
    }
}

impl Sample for Sampler {
    fn sample(&mut self, view: ProcView) -> Option<Procs> {
        match view {
            ProcView::Cpu => self.sample_cpu(),
            ProcView::Gpu => self.sample_gpu(),
            ProcView::Memory => self.sample_memory(),
        }
    }

    fn reset(&mut self) {
        self.cpu = None;
        self.gpu.clear();
    }
}

/// How long to wait for a second reading, and between readings.
struct Pace {
    first: Duration,
    every: fn(ProcView) -> Duration,
}

/// Reads `view` until the commands' sender is dropped, switching views as told; each reading
/// goes to `send` (false: nobody listens any more).
fn run(mut view: ProcView, commands: &mpsc::Receiver<ProcView>, sampler: &mut impl Sample, pace: &Pace, mut send: impl FnMut(Procs) -> bool) {
    loop {
        let wait = match sampler.sample(view) {
            Some(procs) => {
                if !send(procs) {
                    return;
                }
                (pace.every)(view)
            }
            None => pace.first,
        };
        let deadline = Instant::now() + wait;
        loop {
            match commands.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(next) => {
                    let next = commands.try_iter().last().unwrap_or(next);
                    if next != view {
                        view = next;
                        sampler.reset();
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

/// Starts a thread reading `view`; its readings reach `procs_read` with `generation`. It ends
/// when the returned sender is dropped.
fn start(loop_handle: &LoopHandle<'static, crate::state::State>, view: ProcView, generation: u64) -> Option<mpsc::Sender<ProcView>> {
    let (results, receiver) = channel::channel::<Procs>();
    let inserted = loop_handle.insert_source(receiver, move |event, _, state| {
        if let channel::Event::Msg(procs) = event {
            state.rini.procs_read(generation, procs);
        }
    });
    if let Err(err) = inserted {
        tracing::warn!("no process list: {err}");
        return None;
    }
    let (commands, queue) = mpsc::channel();
    let spawned = std::thread::Builder::new().name("rini-procs".into()).spawn(move || {
        crate::priority::background();
        let pace = Pace { first: Duration::from_secs(1), every: ProcView::every };
        run(view, &queue, &mut Sampler::new(), &pace, |procs| results.send(procs).is_ok());
    });
    if let Err(err) = spawned {
        tracing::warn!("no process list thread: {err}");
        return None;
    }
    Some(commands)
}

impl crate::state::Rini {
    /// Reads the processes for `view` while it is `Some` (a flyout shows them); `None` ends
    /// the thread reading them.
    pub fn watch_procs(&mut self, view: Option<ProcView>) {
        match view {
            Some(view) => {
                if self.procs_worker.as_ref().is_some_and(|worker| worker.send(view).is_ok()) {
                    return;
                }
                self.procs_generation += 1;
                self.procs = Procs::default();
                self.procs_worker = start(&self.loop_handle, view, self.procs_generation);
            }
            None => {
                if self.procs_worker.take().is_some() {
                    self.procs_generation += 1;
                }
                self.procs = Procs::default();
            }
        }
    }

    /// A reading from the thread started as `generation` (an older one's are dropped).
    fn procs_read(&mut self, generation: u64, procs: Procs) {
        if generation != self.procs_generation {
            return;
        }
        // The hub closed some way that didn't say so, or had no room for the flyout: nothing
        // shows them.
        if !self.rinimenu.panel.is_open() || !self.rinimenu.panel.flyout_open() {
            self.watch_procs(None);
            return;
        }
        self.procs = procs;
        self.refresh_panel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(comm: &str, ppid: u32, argv: &[&str]) -> Proc {
        Proc {
            stat: Stat { comm: comm.into(), ppid, utime: 0, stime: 0, threads: 1, start: 0, rss: 0 },
            argv: argv.iter().map(|a| a.to_string()).collect(),
        }
    }

    #[test]
    fn stat_names_may_hold_spaces_and_parentheses() {
        let text = "1234 (Web Content (x)) S 1000 1234 1234 0 -1 4194560 100 0 0 0 250 50 0 0 20 0 31 0 98765 1000000 2048 18446744073709551615";
        let stat = stat_fields(text).unwrap();
        assert_eq!(stat.comm, "Web Content (x)");
        assert_eq!((stat.ppid, stat.utime, stat.stime, stat.threads, stat.start, stat.rss), (1000, 250, 50, 31, 98765, 2048));
        assert_eq!(stat_fields("1 (init) S 0"), None);
    }

    #[test]
    fn command_lines_split_as_meminfo_splits_them() {
        assert_eq!(parse_cmdline(b"/usr/bin/python3\0-m\0http.server\0"), vec!["/usr/bin/python3", "-m", "http.server"]);
        // Retitled: one string with spaces.
        assert_eq!(parse_cmdline(b"/opt/chromium/chrome --type=renderer --lang=en\0"), vec!["/opt/chromium/chrome", "--type=renderer", "--lang=en"]);
        assert!(parse_cmdline(b"").is_empty());
    }

    #[test]
    fn groups_are_labelled_as_meminfo_labels_them() {
        let procs: HashMap<u32, Proc> = [
            (2, proc("kthreadd", 0, &[])),
            (10, proc("kworker/u32:1", 2, &[])),
            (100, proc("electron", 1, &["/usr/lib/electron39/electron", "/usr/lib/slack/resources/app.asar"])),
            (101, proc("electron", 100, &["/usr/lib/electron39/electron", "--type=renderer"])),
            (200, proc("java", 1, &["java", "-Xmx2g", "-jar", "/opt/tools/build-server.jar"])),
            (201, proc("java", 1, &["java", "-cp", "x.jar", "org.gradle.launcher.daemon.bootstrap.GradleDaemon"])),
            (300, proc("python3", 1, &["/usr/bin/python3", "-m", "http.server"])),
            (301, proc("python3", 1, &["/usr/bin/python3", "/home/me/bin/backup/main.py"])),
            (400, proc("gnome-keyring-d", 1, &["/usr/bin/gnome-keyring-daemon", "--start"])),
            (500, proc("node", 1, &["node"])),
        ]
        .into_iter()
        .collect();
        let mut labels = Labels::new(&procs);
        assert_eq!(labels.of(10), "kernel threads");
        assert_eq!(labels.of(2), "kernel threads");
        assert_eq!(labels.of(100), "electron (slack)");
        assert_eq!(labels.of(101), "electron (slack)", "a renderer is named like its tree's root");
        assert_eq!(labels.of(200), "java (build-server)");
        assert_eq!(labels.of(201), "java (GradleDaemon)");
        assert_eq!(labels.of(300), "python3 (http.server)");
        assert_eq!(labels.of(301), "python3 (backup)", "generic path parts are skipped");
        assert_eq!(labels.of(400), "gnome-keyring-daemon", "a cut name is made whole");
        assert_eq!(labels.of(500), "node");
    }

    #[test]
    fn ranking_keeps_the_top_and_sums_the_rest() {
        let groups: Vec<Group> = (0..25).map(|i| Group { name: format!("g{i}"), procs: 1, total: i, ..Group::default() }).collect();
        let (top, other, n, all) = rank(groups, |g| (g.total as f64, 0));
        assert_eq!(top.len(), TOP);
        assert_eq!(top[0].name, "g24");
        assert_eq!(n, 5);
        assert_eq!(other.total, 10);
        assert_eq!(all.total, (0..25).sum::<u64>());
        assert_eq!(all.procs, 25);
    }

    #[test]
    fn fdinfo_tells_engines_and_memory() {
        let xe = "pos:\t0\nflags:\t02100002\ndrm-driver:\txe\ndrm-client-id:\t5605\ndrm-pdev:\t0000:00:02.0\n\
                  drm-total-system:\t0\ndrm-shared-system:\t0\ndrm-resident-gtt:\t61960 KiB\ndrm-shared-gtt:\t24 MiB\n\
                  drm-resident-vram0:\t4 GiB\ndrm-cycles-rcs:\t1456080\ndrm-total-cycles-rcs:\t46416911657477\n\
                  drm-cycles-vcs:\t0\ndrm-total-cycles-vcs:\t46416911657477\n";
        let client = parse_fdinfo(xe).unwrap();
        assert_eq!(client.key(), ("0000:00:02.0".to_string(), 5605));
        assert_eq!(client.driver.as_deref(), Some("xe"));
        // 61960 KiB resident in GTT, 24 MiB of it shared (counted half); VRAM left out.
        assert_eq!(client.memory, (61960 << 10) - (24 << 20) / 2);
        assert_eq!(client.engines["rcs"], Engine { busy: 1456080, total: Some(46416911657477), capacity: 1 });

        let i915 = "drm-driver:\ti915\ndrm-client-id:\t7\ndrm-engine-render:\t2000000 ns\ndrm-engine-video:\t0 ns\n\
                    drm-engine-capacity-video:\t2\ndrm-resident-system0:\t1048576\n";
        let client = parse_fdinfo(i915).unwrap();
        assert_eq!(client.engines["video"].capacity, 2);
        assert_eq!(client.memory, 1 << 20, "no unit: bytes");
        assert_eq!(parse_fdinfo("drm-driver:\txe\n"), None, "no client id");
    }

    #[test]
    fn engine_shares_come_from_cycles_or_time() {
        let cycles = |busy, total| Engine { busy, total: Some(total), capacity: 1 };
        assert_eq!(engine_share(&cycles(100, 1000), &cycles(350, 2000), 0), Some(0.25));
        let ns = |busy, capacity| Engine { busy, total: None, capacity };
        assert_eq!(engine_share(&ns(0, 1), &ns(500_000_000, 1), 2_000_000_000), Some(0.25));
        // Two video engines: a full one is half the class.
        assert_eq!(engine_share(&ns(0, 2), &ns(1_000_000_000, 2), 1_000_000_000), Some(0.5));
        assert_eq!(engine_share(&ns(10, 1), &ns(5, 1), 100), None, "a counter going back");
        assert_eq!(engine_class("rcs"), Some(EngineClass::Render));
        assert_eq!(engine_class("vecs"), Some(EngineClass::Video));
        assert_eq!(engine_class("bcs"), None);
    }

    #[test]
    fn smaps_rollup_and_system_figures() {
        let smaps = "00400000-7fff [rollup]\nRss:  2048 kB\nPss:  1024 kB\nPrivate_Clean:  100 kB\nPrivate_Dirty:  400 kB\nSwapPss:  8 kB\n";
        assert_eq!(parse_smaps_rollup(smaps), Smaps { pss: 1024 << 10, swap: 8 << 10, uss: 500 << 10, rss: 2048 << 10 });
        let stat = "cpu  100 0 50 800 20 5 5 0 0 0\ncpu0 50 0 25 400 10 3 2 0 0 0\ncpu1 50 0 25 400 10 2 3 0 0 0\nintr 1\n";
        assert_eq!(cpu_times(stat), Some((980, 820, 10, 2)));
        assert_eq!(parse_loadavg("0.52 0.58 0.59 2/1234 5678\n"), Some(([0.52, 0.58, 0.59], 2, 1234)));
    }

    #[test]
    fn swaps_with_zram() {
        let dir = std::env::temp_dir().join(format!("rini-procs-{}", std::process::id()));
        let zram = dir.join("zram0");
        fs::create_dir_all(&zram).unwrap();
        // 300 MiB of pages in 100 MiB, taking 110 MiB of RAM; nothing written back.
        fs::write(zram.join("mm_stat"), format!("{} {} {} 0 0 0 0 0 0", 300 << 20, 100 << 20, 110 << 20)).unwrap();
        fs::write(zram.join("backing_dev"), "none\n").unwrap();
        let swaps = "Filename\tType\tSize\tUsed\tPriority\n/dev/zram0 partition 16777212 307200 100\n/swap/swap\\040file file 33554428 0 50\n";
        let devices = read_swaps(swaps, &dir);
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].name, "zram0");
        assert_eq!(devices[0].used, 307200 << 10);
        let z = devices[0].zram.as_ref().unwrap();
        assert_eq!((z.compressed, z.ram, z.on_disk), (100 << 20, 110 << 20, 0));
        assert!((z.ratio - 3.0).abs() < 1e-9);
        assert_eq!(devices[1].name, "swap file");
        assert_eq!(devices[1].priority, 50);
        assert!(devices[1].zram.is_none());
    }

    #[test]
    fn cpu_shares_from_two_readings_in_a_fake_proc() {
        let root = std::env::temp_dir().join(format!("rini-procs-cpu-{}", std::process::id()));
        let write_proc = |pid: u32, comm: &str, ticks: u64, start: u64| {
            let dir = root.join(pid.to_string());
            fs::create_dir_all(&dir).unwrap();
            let stat = format!("{pid} ({comm}) S 1 {pid} {pid} 0 -1 0 0 0 0 0 {ticks} 0 0 0 20 0 3 0 {start} 0 10");
            fs::write(dir.join("stat"), stat).unwrap();
            fs::write(dir.join("cmdline"), format!("/usr/bin/{comm}\0")).unwrap();
        };
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("stat"), "cpu  1000 0 0 1000 0 0 0 0\ncpu0 1000 0 0 1000 0 0 0 0\n").unwrap();
        write_proc(10, "busy", 100, 5);
        write_proc(11, "idle", 7, 5);
        write_proc(12, "reused", 500, 5);
        let mut sampler = Sampler::at(&root, &root);
        assert_eq!(sampler.sample(ProcView::Cpu), None, "the first reading is the baseline");
        // 400 jiffies later: busy ran 100 of them; pid 12 was reused by a new process that ran 40.
        fs::write(root.join("stat"), "cpu  1300 0 0 1100 0 0 0 0\ncpu0 1300 0 0 1100 0 0 0 0\n").unwrap();
        write_proc(10, "busy", 200, 5);
        write_proc(12, "reused", 40, 9);
        let procs = sampler.sample(ProcView::Cpu).unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(procs.view, Some(ProcView::Cpu));
        let share = |name: &str| procs.groups.iter().find(|g| g.name == name).unwrap().cpu;
        assert_eq!(share("busy"), 0.25);
        assert_eq!(share("idle"), 0.0);
        assert_eq!(share("reused"), 0.1, "a reused pid is a new process, not a counter going back");
        assert_eq!(procs.groups[0].name, "busy");
        assert_eq!(procs.groups[0].pid, Some(10));
        assert_eq!(procs.groups[0].threads, 3);
        let Header::Cpu(header) = &procs.header else { panic!() };
        assert_eq!(header.load, 0.75);
        assert_eq!(header.cores, 1);
    }

    /// Counts its readings; the first of each view is a baseline.
    struct Fake {
        readings: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        baseline: bool,
    }

    impl Sample for Fake {
        fn sample(&mut self, view: ProcView) -> Option<Procs> {
            self.readings.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if std::mem::replace(&mut self.baseline, false) {
                return None;
            }
            Some(Procs { view: Some(view), ..Procs::default() })
        }

        fn reset(&mut self) {
            self.baseline = true;
        }
    }

    #[test]
    fn the_thread_reads_until_dropped_and_switches_views() {
        use std::sync::atomic::Ordering;
        let readings = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (commands, queue) = mpsc::channel();
        let (results, received) = mpsc::channel();
        let counter = readings.clone();
        let thread = std::thread::spawn(move || {
            let pace = Pace { first: Duration::from_millis(5), every: |_| Duration::from_millis(20) };
            run(ProcView::Cpu, &queue, &mut Fake { readings: counter, baseline: true }, &pace, |p| results.send(p.view).is_ok());
        });
        assert_eq!(received.recv_timeout(Duration::from_secs(2)).unwrap(), Some(ProcView::Cpu));
        // Another view: a new baseline, then its readings.
        commands.send(ProcView::Memory).unwrap();
        let next = (0..10).map(|_| received.recv_timeout(Duration::from_secs(2)).unwrap()).find(|v| *v == Some(ProcView::Memory));
        assert_eq!(next, Some(Some(ProcView::Memory)));
        // Dropping the sender ends the thread at once, with no reading after.
        drop(commands);
        thread.join().unwrap();
        let after = readings.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(readings.load(Ordering::SeqCst), after);
    }
}
