//! System load: CPU (with memory and swap in a second bar), memory and temperature widgets, and
//! a page with the last few minutes of CPU, GPU and memory load as graphs. A click on a graph
//! opens a flyout beside the hub with the apps behind it (grouped as `meminfo` groups them),
//! read only while it shows.

use std::collections::VecDeque;
use std::time::Duration;

use crate::rinimenu::plugin::{Cx, Effect, Ink, Plugin, PluginInfo, WidgetSpec, WidgetView};
use crate::theme::Role;
use crate::ui::node::{Align, Node, Num, TableColumn, TableRow, TextStyle, UiEvent, Variant};
use crate::ui::procs::{Group, Header, ProcView, Procs};
use crate::ui::sysinfo::HISTORY;

/// How often the page redraws while it shows (the samples come every two seconds).
const REFRESH: Duration = Duration::from_secs(2);

const CPU: &str = "\u{f4bc}";
const MEMORY: &str = "\u{f035b}";
const TEMPERATURE: &str = "\u{f050f}";
const FAN: &str = "\u{f0210}";
const CLOSE: &str = "\u{f0156}";

pub struct System {
    info: PluginInfo,
    visible: bool,
    /// The flyout showing the apps behind a graph.
    flyout: Option<ProcView>,
}

impl System {
    pub fn new() -> System {
        System {
            info: PluginInfo {
                id: "system".into(),
                title: "System".into(),
                glyph: CPU.into(),
                page: true,
                widgets: vec![
                    WidgetSpec::new("cpu", "CPU load"),
                    WidgetSpec::new("memory", "Memory"),
                    WidgetSpec::new("temperature", "CPU temperature"),
                    WidgetSpec::new("fans", "Fan speed"),
                ],
            },
            visible: false,
            flyout: None,
        }
    }

    /// Shows the flyout for `view` (none: closes it), reading the processes only while it shows.
    fn show(&mut self, view: Option<ProcView>, out: &mut Vec<Effect>) {
        let was = std::mem::replace(&mut self.flyout, view);
        if was != view {
            out.push(Effect::WatchProcs(view));
        }
        out.push(Effect::Changed);
    }
}

/// The memory bar under the CPU's: used and free RAM, then the swap in use, each as long as its
/// share of all of them (in MiB), so the RAM is twice as long as the swap when half as much swap
/// as RAM is in use. Used RAM turns red past 90%.
fn memory_segments((used, total): (u64, u64), (swap_used, _): (u64, u64)) -> Vec<(u32, Ink)> {
    let mib = |bytes: u64| u32::try_from(bytes >> 20).unwrap_or(u32::MAX);
    let used_ink = if used * 10 >= total * 9 { Ink::Role(Role::Error) } else { Ink::Bar };
    vec![
        (mib(used), used_ink),
        (mib(total.saturating_sub(used)), Ink::Track),
        // Swap in use is worth a look: a red from the theme's error colour, stronger than it, so
        // it stands out from the RAM even where the accent is reddish too.
        (mib(swap_used), Ink::Strong(Role::Error)),
    ]
}

/// The fans' card: the fastest one's rpm over its graph (scaled to the fastest seen, 3000 rpm
/// at least, so an idle fan's few turns don't look like a storm), then each fan.
fn fans_card(fans: &[crate::ui::sysinfo::Fan], history: &std::collections::VecDeque<f32>) -> Node {
    let fastest = fans.iter().map(|f| f.rpm).max().unwrap_or(0);
    let top = history.iter().copied().fold(3000.0f32, f32::max);
    let scaled: std::collections::VecDeque<f32> = history.iter().map(|rpm| rpm / top).collect();
    let figures = if fastest == 0 { "Stopped".to_string() } else { format!("{fastest} rpm") };
    let Node::Card { child, .. } = load_card("Fans", figures, &scaled, "secondary", None, None) else { unreachable!() };
    let Node::Column { gap, align, mut children } = *child else { unreachable!() };
    // Each fan on its own line: its name, and how fast it turns at the end.
    for fan in fans {
        let speed = if fan.rpm == 0 { "Stopped".to_string() } else { format!("{} rpm", fan.rpm) };
        children.push(Node::row(vec![Node::styled(fan.label.clone(), TextStyle::Small), Node::spacer(), Node::styled(speed, TextStyle::Small)]));
    }
    Node::card(Node::Column { gap, align, children })
}

/// Each fan in a line, for the widget's hint.
fn fans_hint(fans: &[crate::ui::sysinfo::Fan]) -> String {
    if fans.iter().all(|f| f.rpm == 0) {
        return "The fans are stopped".into();
    }
    fans.iter().map(|f| if f.rpm == 0 { format!("{}: off", f.label) } else { format!("{}: {} rpm", f.label, f.rpm) }).collect::<Vec<_>>().join(" · ")
}

/// A fan speed as the menu island shows it: "2.1k", or "850" below a thousand.
fn rpm_label(rpm: u32) -> String {
    if rpm >= 1000 { format!("{:.1}k", f64::from(rpm) / 1000.0) } else { rpm.to_string() }
}

fn gib(bytes: u64) -> f64 {
    bytes as f64 / (1u64 << 30) as f64
}

/// A load's card: its name and figures over its graph; `click`: the graph's id, and whether
/// what it opens shows.
fn load_card(title: &str, figures: String, values: &VecDeque<f32>, color: &str, note: Option<String>, click: Option<(&str, bool)>) -> Node {
    let mut children = vec![
        Node::row(vec![Node::styled(title, TextStyle::Title), Node::spacer(), Node::styled(figures, TextStyle::Body)]),
        Node::Graph {
            values: values.iter().map(|v| Num::from(*v)).collect(),
            color: Some(color.into()),
            height: Some(Num(72.0)),
            span: Some(HISTORY as u32),
            id: click.map(|(id, _)| id.to_string()),
            active: click.is_some_and(|(_, active)| active),
        },
    ];
    children.extend(note.map(|n| Node::styled(n, TextStyle::Small)));
    Node::card(Node::Column { gap: Some(Num(8.0)), align: Align::Default, children })
}

fn percent(load: Option<f64>) -> String {
    load.map_or_else(|| "–".into(), |l| format!("{:.0}%", l * 100.0))
}

/// A share in a table: "–" for nothing, a decimal below 10%.
fn share(value: f64) -> String {
    let p = value * 100.0;
    if p < 0.05 {
        "–".into()
    } else if p < 10.0 {
        format!("{p:.1}%")
    } else {
        format!("{p:.0}%")
    }
}

/// A size in a table, as `meminfo` writes it: 1.7G, 395M, 7.3M, –.
fn size(bytes: u64) -> String {
    let mib = bytes as f64 / f64::from(1u32 << 20);
    if mib >= 1024.0 {
        format!("{:.1}G", mib / 1024.0)
    } else if mib >= 10.0 {
        format!("{mib:.0}M")
    } else if bytes >= 1024 {
        format!("{mib:.1}M")
    } else {
        "–".into()
    }
}

/// "3 d 4 h", "5 h 12 min", "8 min".
fn uptime(time: Duration) -> String {
    let minutes = time.as_secs() / 60;
    let (days, hours, minutes) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    if days > 0 {
        format!("{days} d {hours} h")
    } else if hours > 0 {
        format!("{hours} h {minutes} min")
    } else {
        format!("{minutes} min")
    }
}

impl ProcView {
    fn title(self) -> &'static str {
        match self {
            ProcView::Cpu => "CPU",
            ProcView::Gpu => "GPU",
            ProcView::Memory => "Memory",
        }
    }

    /// Its graph's colour.
    fn color(self) -> &'static str {
        match self {
            ProcView::Cpu => "primary",
            ProcView::Gpu => "tertiary",
            ProcView::Memory => "secondary",
        }
    }

    fn graph(self) -> String {
        format!("graph-{}", self.name())
    }
}

/// A figure in the flyout's summary: its name, and the value at the end.
fn fact(label: &str, value: String) -> Node {
    Node::row(vec![Node::styled(label, TextStyle::Small), Node::spacer(), Node::label(value)])
}

/// The summary over the table: what `meminfo` prints over its list, and the like for the CPU
/// and the GPU. Short figures two a line, the swap devices on lines of their own.
fn summary(procs: &Procs, cx: &Cx<'_>) -> Vec<Node> {
    let mut facts = Vec::new();
    let mut lines = Vec::new();
    match &procs.header {
        Header::Cpu(h) => {
            facts.push(fact("Load", format!("{:.0}%", h.load * 100.0)));
            facts.push(fact("Interrupts", share(h.irq)));
            if let Some(t) = cx.sysinfo.temperature {
                facts.push(fact("Temperature", format!("{t:.0} °C")));
            }
            facts.push(fact("Cores", h.cores.to_string()));
            if let Some([one, five, fifteen]) = h.loadavg {
                facts.push(fact("Load average", format!("{one:.2} {five:.2} {fifteen:.2}")));
            }
            if h.tasks > 0 {
                facts.push(fact("Threads", format!("{} running of {}", h.running, h.tasks)));
            }
            if let Some(time) = h.uptime {
                facts.push(fact("Up", uptime(time)));
            }
        }
        Header::Gpu(h) => {
            facts.push(fact("Load", percent(cx.sysinfo.gpu)));
            if let Some(driver) = &h.driver {
                facts.push(fact("Driver", driver.clone()));
            }
            match h.freq {
                Some((0, max)) => facts.push(fact("Clock", format!("asleep (to {max} MHz)"))),
                Some((now, max)) => facts.push(fact("Clock", format!("{now} of {max} MHz"))),
                None => {}
            }
            facts.push(fact("Clients", h.clients.to_string()));
            facts.push(fact("Render", share(h.render)));
            facts.push(fact("Video", share(h.video)));
            facts.push(fact("Buffers", size(h.memory)));
        }
        Header::Memory(h) => {
            let used = h.total.saturating_sub(h.available);
            facts.push(fact("RAM", format!("{:.1} of {:.1} GB", gib(used), gib(h.total))));
            facts.push(fact("Available", format!("{:.1} GB", gib(h.available))));
            let (swap_used, swap_size) = h.swaps.iter().fold((0, 0), |(u, s), d| (u + d.used, s + d.size));
            if swap_size > 0 {
                facts.push(fact("Swap", format!("{:.1} of {:.1} GB", gib(swap_used), gib(swap_size))));
            }
            for d in &h.swaps {
                let mut value = format!("{:.1} of {:.1} GB", gib(d.used), gib(d.size));
                if let Some(z) = &d.zram {
                    value.push_str(&format!(" · {:.1}× in {:.2} GB of RAM", z.ratio, gib(z.ram)));
                    if z.on_disk > 0 {
                        value.push_str(&format!(", {:.1} GB on disk", gib(z.on_disk)));
                    }
                }
                lines.push(fact(&d.name, value));
            }
        }
        Header::None => {}
    }
    // Two figures a line, apart from each other.
    let pairs = facts.chunks(2).map(|pair| {
        let mut halves: Vec<Node> = pair.iter().map(|f| Node::column(vec![f.clone()])).collect();
        halves.resize_with(2, || Node::column(Vec::new()));
        Node::Row { gap: Some(Num(28.0)), align: Align::Default, children: halves }
    });
    let mut out = vec![Node::Column { gap: Some(Num(4.0)), align: Align::Default, children: pairs.collect() }];
    if !lines.is_empty() {
        out.push(Node::Column { gap: Some(Num(4.0)), align: Align::Default, children: lines });
    }
    out
}

/// The view's columns after the name: their titles and widths.
fn columns(view: ProcView) -> Vec<(&'static str, f32)> {
    match view {
        ProcView::Cpu => vec![("Procs", 40.0), ("Threads", 54.0), ("CPU", 50.0), ("RSS", 50.0)],
        ProcView::Gpu => vec![("Procs", 40.0), ("Render", 54.0), ("Video", 50.0), ("Buffers", 54.0)],
        ProcView::Memory => vec![("Procs", 40.0), ("Total", 46.0), ("PSS", 46.0), ("Swap", 46.0), ("GPU", 46.0), ("USS", 46.0), ("RSS", 46.0)],
    }
}

/// A group's cells in those columns (a tmpfs mount has only its total).
fn figures(view: ProcView, g: &Group) -> Vec<String> {
    let procs = if g.tmpfs { String::new() } else { g.procs.to_string() };
    let kept = |bytes: u64| if g.tmpfs { String::new() } else { size(bytes) };
    match view {
        ProcView::Cpu => vec![procs, g.threads.to_string(), share(g.cpu), size(g.rss)],
        ProcView::Gpu => vec![procs, share(g.render), share(g.video), size(g.gpu)],
        ProcView::Memory => vec![procs, size(g.total), kept(g.pss), kept(g.swap), kept(g.gpu), kept(g.uss), kept(g.rss)],
    }
}

/// What a view ranks by, and draws as the bar behind each row.
fn measure(view: ProcView, g: &Group) -> f64 {
    match view {
        ProcView::Cpu => g.cpu,
        ProcView::Gpu => g.render + g.video,
        ProcView::Memory => g.total as f64,
    }
}

/// The table of the top groups, then the rest and everything summed.
fn table(view: ProcView, procs: &Procs) -> Node {
    let mut cols = vec![TableColumn { title: "App".into(), width: None, align: Align::Start }];
    cols.extend(columns(view).into_iter().map(|(title, width)| TableColumn { title: title.into(), width: Some(Num(width)), align: Align::End }));
    // What fills a bar: the top row for memory, at least a tenth of the CPU or the GPU (a few
    // percent mustn't look full).
    let top = procs.groups.iter().map(|g| measure(view, g)).fold(0.0, f64::max);
    let full = if view == ProcView::Memory { top } else { top.max(0.1) };
    let mut rows: Vec<TableRow> = procs
        .groups
        .iter()
        .map(|g| {
            let name = match g.pid {
                Some(pid) => format!("{} · {pid}", g.name),
                None => g.name.clone(),
            };
            let mut cells = vec![name];
            cells.extend(figures(view, g));
            TableRow { cells, bar: (full > 0.0).then(|| Num((measure(view, g) / full) as f32)), dim: false }
        })
        .collect();
    let total = |name: String, g: &Group| {
        let mut cells = vec![name];
        cells.extend(figures(view, g));
        TableRow { cells, bar: None, dim: true }
    };
    if procs.other_groups > 0 {
        let groups = if procs.other_groups == 1 { "group" } else { "groups" };
        rows.push(total(format!("other ({} {groups})", procs.other_groups), &procs.other));
    }
    rows.push(total("all".into(), &procs.all));
    Node::Table { columns: cols, rows, color: Some(view.color().into()) }
}

/// The flyout: the view's title and a close button, its summary, the table and a note.
fn flyout(view: ProcView, procs: &Procs, cx: &Cx<'_>) -> Node {
    let close = Node::Button {
        id: "flyout-close".into(),
        label: None,
        glyph: Some(CLOSE.into()),
        variant: Variant::Ghost,
        vertical: false,
        enabled: true,
        countdown: None,
        submit: None,
        color: None,
        text_color: None,
    };
    let title = Node::row(vec![Node::styled(format!("{} · top apps", view.title()), TextStyle::Title), Node::spacer(), close]);
    if procs.view != Some(view) {
        return Node::Column { gap: Some(Num(12.0)), align: Align::Default, children: vec![title, Node::styled("Measuring…", TextStyle::Dim)] };
    }
    let mut children = vec![title];
    children.extend(summary(procs, cx));
    children.push(table(view, procs));
    let mut note = match view {
        ProcView::Cpu => "Share of all cores over the last 2 s".to_string(),
        ProcView::Gpu => "From each client's engine counters, every 2 s".to_string(),
        ProcView::Memory => "Total is PSS, swap and GPU buffers; every 4 s".to_string(),
    };
    if procs.unreadable > 0 {
        note.push_str(&format!(" · {} processes of other users can't be read", procs.unreadable));
    }
    children.push(Node::Label { text: note, style: TextStyle::Small, color: None, wrap: true });
    Node::Column { gap: Some(Num(12.0)), align: Align::Default, children }
}

impl Plugin for System {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    /// CPU, GPU and memory over the last three minutes.
    fn page(&self, cx: &Cx<'_>) -> Option<Node> {
        let info = cx.sysinfo;
        let h = &info.history;
        let mut cpu = percent(info.cpu);
        if let Some(t) = info.temperature {
            cpu.push_str(&format!(" · {t:.0} °C"));
        }
        let ids = [ProcView::Cpu, ProcView::Gpu, ProcView::Memory].map(|view| (view.graph(), self.flyout == Some(view)));
        let [(cpu_id, cpu_on), (gpu_id, gpu_on), (mem_id, mem_on)] = &ids;
        let mut children = vec![load_card("CPU", cpu, &h.cpu, ProcView::Cpu.color(), None, Some((cpu_id, *cpu_on)))];
        if info.gpu.is_some() || !h.gpu.is_empty() {
            children.push(load_card("GPU", percent(info.gpu), &h.gpu, ProcView::Gpu.color(), None, Some((gpu_id, *gpu_on))));
        }
        if let Some((used, total)) = info.memory {
            let swap = info.swap.filter(|(_, total)| *total > 0).map(|(used, total)| format!("Swap {:.1} of {:.1} GB", gib(used), gib(total)));
            let figures = format!("{:.1} of {:.1} GB", gib(used), gib(total));
            children.push(load_card("Memory", figures, &h.memory, ProcView::Memory.color(), swap, Some((mem_id, *mem_on))));
        }
        if !info.fans.is_empty() {
            children.push(fans_card(&info.fans, &h.fans));
        }
        let note = "The last three minutes, every two seconds. A click on a graph lists the apps behind it.";
        children.push(Node::Label { text: note.into(), style: TextStyle::Small, color: None, wrap: true });
        Some(Node::Column { gap: Some(Num(12.0)), align: Align::Default, children })
    }

    fn flyout(&self, cx: &Cx<'_>) -> Option<Node> {
        Some(flyout(self.flyout?, cx.procs, cx))
    }

    fn close_flyout(&mut self, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        self.show(None, out);
    }

    fn event(&mut self, event: UiEvent, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        let UiEvent::Click { id } = event else { return };
        if id == "flyout-close" {
            return self.show(None, out);
        }
        // A graph: its apps, or (clicked again) none.
        let Some(view) = id.strip_prefix("graph-").and_then(ProcView::parse) else { return };
        self.show(if self.flyout == Some(view) { None } else { Some(view) }, out);
    }

    /// `menu open system cpu|gpu|memory`: the page with that flyout.
    fn open_at(&mut self, arg: &str, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        if let Some(view) = ProcView::parse(arg) {
            self.show(Some(view), out);
        }
    }

    fn page_visible(&mut self, visible: bool, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        self.visible = visible;
        if visible {
            out.push(Effect::WakeIn(REFRESH));
        } else if self.flyout.take().is_some() {
            // Gone with the page: stop reading the processes.
            out.push(Effect::WatchProcs(None));
        }
    }

    fn tick(&mut self, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        if self.visible {
            out.push(Effect::Changed);
            out.push(Effect::WakeIn(REFRESH));
        }
    }

    fn widget(&self, id: &str, cx: &Cx<'_>) -> Option<WidgetView> {
        let info = cx.sysinfo;
        match id {
            "cpu" => {
                let load = (info.cpu? * 100.0).round().clamp(0.0, 100.0) as u8;
                let mut view = WidgetView::glyph(CPU).with_progress(load).with_percent(load);
                if load >= 90 {
                    view.bar = Some(Role::Error.into());
                }
                if let Some(memory) = info.memory {
                    view.segments = memory_segments(memory, info.swap.unwrap_or_default());
                }
                Some(view)
            }
            "memory" => {
                let (used, total) = info.memory?;
                let percent = (used as f64 / total.max(1) as f64 * 100.0).round() as u8;
                let gib = used as f64 / (1u64 << 30) as f64;
                let view = WidgetView { reserve: Some("00.0G".into()), ..WidgetView::glyph(MEMORY).with_progress(percent).with_text(format!("{gib:.1}G")) };
                Some(if percent >= 90 { WidgetView { bar: Some(Role::Error.into()), ..view } } else { view })
            }
            "temperature" => {
                let celsius = info.temperature?;
                let view = WidgetView { reserve: Some("100°".into()), ..WidgetView::glyph(TEMPERATURE).with_text(format!("{celsius:.0}°")) };
                Some(if celsius >= 90.0 { view.with_color(Role::Error) } else { view })
            }
            // The fastest fan (the glyph alone while they're all stopped); nothing without fans.
            "fans" => {
                let fastest = info.fans.iter().map(|f| f.rpm).max()?;
                let view = WidgetView { hint: Some(fans_hint(&info.fans)), ..WidgetView::glyph(FAN) };
                Some(if fastest == 0 { view } else { view.with_text(rpm_label(fastest)) })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_segments_follow_the_gigabytes() {
        const GIB: u64 = 1 << 30;
        // 6 of 16 GiB used, 8 GiB of swap in use: the RAM is twice as long as the swap.
        let segments = memory_segments((6 * GIB, 16 * GIB), (8 * GIB, 16 * GIB));
        assert_eq!(segments, vec![(6144, Ink::Bar), (10240, Ink::Track), (8192, Ink::Strong(Role::Error))]);
        // No swap in use: the RAM fills the bar; nearly full RAM shows in the error colour.
        let segments = memory_segments((15 * GIB, 16 * GIB), (0, 0));
        assert_eq!(segments[0].1, Ink::Role(Role::Error));
        assert_eq!(segments[2].0, 0);
    }

    fn with_cx(procs: &Procs, f: impl FnOnce(&Cx<'_>)) {
        let config = crate::config::Config::default();
        let sysinfo = Default::default();
        let levels = Default::default();
        let services = Default::default();
        let cx = Cx {
            now: chrono::Local::now(),
            config: &config,
            sysinfo: &sysinfo,
            procs,
            levels: &levels,
            services: &services,
            keep_awake: Default::default(),
            awake_hold: None,
            output: None,
            widgets: &[],
            tools: &[],
            notification_images: &Default::default(),
            clipboard: &Default::default(),
            monitors: &Default::default(),
            night: &Default::default(),
            plugins: &[],
            kb_layout: &(0, Vec::new()),
            input_devices: &[],
        };
        f(&cx);
    }

    fn watched(out: &[Effect]) -> Vec<Option<ProcView>> {
        out.iter().filter_map(|e| if let Effect::WatchProcs(v) = e { Some(*v) } else { None }).collect()
    }

    #[test]
    fn a_graph_opens_its_flyout_and_reads_processes_only_while_it_shows() {
        with_cx(&Procs::default(), |cx| {
            let mut system = System::new();
            let mut out = Vec::new();
            system.page_visible(true, cx, &mut out);
            assert!(watched(&out).is_empty(), "showing the page reads no processes");
            assert!(system.flyout(cx).is_none());
            out.clear();
            system.event(UiEvent::Click { id: "graph-cpu".into() }, cx, &mut out);
            assert_eq!(watched(&out), vec![Some(ProcView::Cpu)]);
            // Nothing read for it yet.
            let tree = format!("{:?}", system.flyout(cx).unwrap());
            assert!(tree.contains("Measuring") && tree.contains("flyout-close"));
            // The page rings the graph whose apps show.
            let page = format!("{:?}", system.page(cx).unwrap());
            assert!(page.contains("id: Some(\"graph-cpu\"), active: true"), "{page}");
            out.clear();
            system.event(UiEvent::Click { id: "graph-memory".into() }, cx, &mut out);
            assert_eq!(watched(&out), vec![Some(ProcView::Memory)], "another graph switches");
            out.clear();
            system.event(UiEvent::Click { id: "graph-memory".into() }, cx, &mut out);
            assert_eq!(watched(&out), vec![None], "the same graph again closes it");
            assert!(system.flyout(cx).is_none());
            out.clear();
            system.page_visible(false, cx, &mut out);
            assert!(watched(&out).is_empty(), "nothing to stop");
            system.open_at("gpu", cx, &mut out);
            assert_eq!(watched(&out), vec![Some(ProcView::Gpu)]);
            out.clear();
            system.page_visible(false, cx, &mut out);
            assert_eq!(watched(&out), vec![None], "leaving the page stops reading them");
            system.open_at("memory", cx, &mut out);
            out.clear();
            system.close_flyout(cx, &mut out);
            assert_eq!(watched(&out), vec![None], "Escape stops it too");
        });
    }

    #[test]
    fn the_flyout_lists_the_top_apps_like_meminfo() {
        const MIB: u64 = 1 << 20;
        let group = |name: &str, procs: u32, total: u64| Group { name: name.into(), procs, pid: (procs == 1).then_some(42), total: total * MIB, pss: total * MIB, ..Group::default() };
        let procs = Procs {
            view: Some(ProcView::Memory),
            header: Header::Memory(crate::ui::procs::MemHeader { total: 32 << 30, available: 20 << 30, swaps: Vec::new() }),
            groups: vec![group("chromium", 19, 1700), group("kitty", 1, 85)],
            other: group("rest", 30, 56),
            other_groups: 24,
            all: group("all", 50, 1841),
            unreadable: 3,
        };
        with_cx(&procs, |cx| {
            let Node::Column { children, .. } = flyout(ProcView::Memory, &procs, cx) else { panic!() };
            let Some(Node::Table { columns, rows, .. }) = children.iter().find(|c| matches!(c, Node::Table { .. })) else { panic!() };
            assert_eq!(columns.len(), 8);
            assert_eq!(rows[0].cells[..3], ["chromium".to_string(), "19".into(), "1.7G".into()]);
            assert_eq!(rows[0].bar, Some(Num(1.0)), "the top row fills its bar");
            assert_eq!(rows[1].cells[0], "kitty · 42", "a lone process shows its pid");
            assert_eq!(rows[2].cells[0], "other (24 groups)");
            assert!(rows[2].dim && rows[3].dim);
            assert_eq!(rows[3].cells[0], "all");
            assert!(format!("{children:?}").contains("3 processes of other users"));
        });
    }

    #[test]
    fn sizes_and_shares_read_as_meminfo_writes_them() {
        assert_eq!(size(0), "–");
        assert_eq!(size(7 * (1 << 20) + (1 << 19)), "7.5M");
        assert_eq!(size(395 << 20), "395M");
        assert_eq!(size(1740 << 20), "1.7G");
        assert_eq!(share(0.0), "–");
        assert_eq!(share(0.023), "2.3%");
        assert_eq!(share(0.42), "42%");
        assert_eq!(uptime(Duration::from_secs(3 * 86400 + 4 * 3600 + 5)), "3 d 4 h");
        assert_eq!(uptime(Duration::from_secs(5 * 3600 + 12 * 60)), "5 h 12 min");
    }
}
