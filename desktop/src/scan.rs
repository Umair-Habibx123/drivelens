//! A port of SMScan and Invoke-Build in DriveLens.ps1: a parallel folder scan, then the report
//! JSON the dashboard reads. Field names and rounding match the PowerShell version.

use std::collections::HashMap;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use serde_json::{json, Map, Value};

use crate::rules::{Env, Rule};
use crate::safety::Protection;
use crate::win::{self, GIB};

const MAX_DEPTH: usize = 6;
const MIN_NODE_GIB: f64 = 0.03;
const DIR: u32 = 0x10;
const REPARSE: u32 = 0x400;
/// Cloud files that aren't on this PC: FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS and OFFLINE.
const NOT_LOCAL: u32 = 0x40_0000 | 0x1000;

/// Dependency folders inside installed apps and tool folders aren't yours to clear.
const SKIP_NAMES: [&str; 18] = [
    r"\appdata\",
    r"\windows\",
    r"\program files\",
    r"\program files (x86)\",
    r"\programdata\",
    r"\.vscode\",
    r"\.cursor\",
    r"\.local\",
    r"\.cache\",
    r"\.npm\",
    r"\.nvm\",
    r"\.bun\",
    r"\.codex\",
    r"\.claude\",
    r"\.cargo\",
    r"\.rustup\",
    r"\go\pkg\",
    r"\$recycle.bin\",
];

#[derive(Default)]
pub struct Progress {
    pub files: AtomicU64,
    pub bytes: AtomicU64,
}

/// Sizes in bytes, keyed by lowercase path, keeping the path as Windows spells it.
type Sizes = HashMap<String, (String, u64)>;

#[derive(Default)]
struct Totals {
    tree: Sizes,
    rule_sizes: HashMap<usize, u64>,
    path_sizes: Sizes,
    path_rule: HashMap<String, (String, usize)>,
    root_files: Vec<(String, u64)>,
    total: u64,
    files: u64,
    unreadable: u64,
}

fn add(map: &mut Sizes, path: &str, bytes: u64) {
    map.entry(path.to_lowercase())
        .or_insert_with(|| (path.to_string(), 0))
        .1 += bytes;
}

impl Totals {
    fn merge(&mut self, o: Totals) {
        for (k, (p, v)) in o.tree {
            self.tree.entry(k).or_insert((p, 0)).1 += v;
        }
        for (k, v) in o.rule_sizes {
            *self.rule_sizes.entry(k).or_default() += v;
        }
        for (k, (p, v)) in o.path_sizes {
            self.path_sizes.entry(k).or_insert((p, 0)).1 += v;
        }
        self.path_rule.extend(o.path_rule);
        self.root_files.extend(o.root_files);
        self.total += o.total;
        self.files += o.files;
        self.unreadable += o.unreadable;
    }
}

struct Item {
    path: String,
    rule: Option<(usize, String)>,
}

struct Matcher<'a> {
    exact: HashMap<String, usize>,
    names: HashMap<String, usize>,
    markers: HashMap<String, &'a [String]>,
}

impl Matcher<'_> {
    fn rule_for(&self, parent: &str, name: &str, full: &str) -> Option<usize> {
        if let Some(&r) = self.exact.get(&full.to_lowercase()) {
            return Some(r);
        }
        let lname = name.to_lowercase();
        let &r = self.names.get(&lname)?;
        let lfull = full.to_lowercase();
        if SKIP_NAMES.iter().any(|s| lfull.contains(s)) {
            return None;
        }
        // A name rule can need a file next to the folder, such as Cargo.toml beside "target".
        match self.markers.get(&lname) {
            Some(need) => need
                .iter()
                .any(|m| Path::new(&format!(r"{parent}\{m}")).is_file())
                .then_some(r),
            None => Some(r),
        }
    }
}

fn visit(
    item: Item,
    m: &Matcher,
    t: &mut Totals,
    progress: &Progress,
    push: &mut impl FnMut(Item),
) {
    let is_root = item.path.len() == 2;
    let Ok(rd) = std::fs::read_dir(format!(r"{}\", item.path)) else {
        t.unreadable += 1;
        return;
    };
    let (mut sum, mut total, mut files) = (0u64, 0u64, 0u64);
    for entry in rd.flatten() {
        // On Windows this comes from the directory listing itself: no extra call per file.
        let Ok(md) = entry.metadata() else { continue };
        let attrs = md.file_attributes();
        let name = entry.file_name().to_string_lossy().into_owned();
        if attrs & DIR != 0 {
            if attrs & REPARSE != 0 {
                continue;
            }
            let full = format!(r"{}\{name}", item.path);
            let rule = match &item.rule {
                Some(r) => Some(r.clone()),
                None => m.rule_for(&item.path, &name, &full).map(|r| {
                    t.path_rule.insert(full.to_lowercase(), (full.clone(), r));
                    (r, full.clone())
                }),
            };
            push(Item { path: full, rule });
        } else {
            if attrs & NOT_LOCAL != 0 {
                continue;
            }
            let len = md.file_size();
            files += 1;
            total += len;
            if is_root {
                t.root_files.push((name, len));
            } else {
                sum += len;
            }
        }
    }
    progress.files.fetch_add(files, Relaxed);
    progress.bytes.fetch_add(total, Relaxed);
    t.files += files;
    t.total += total;
    match &item.rule {
        Some((r, rule_path)) => {
            *t.rule_sizes.entry(*r).or_default() += sum;
            add(&mut t.path_sizes, rule_path, sum);
        }
        None if !is_root => {
            let parts: Vec<&str> = item.path.split('\\').collect();
            let mut key = parts[0].to_string();
            for part in &parts[1..=MAX_DEPTH.min(parts.len() - 1)] {
                key.push('\\');
                key.push_str(part);
                add(&mut t.tree, &key, sum);
            }
        }
        None => {}
    }
}

/// Scans the drive with several threads that share one stack of folders.
fn scan(drive: &str, m: &Matcher, progress: &Progress) -> Totals {
    let stack = Mutex::new(vec![Item {
        path: drive.to_string(),
        rule: None,
    }]);
    let pending = AtomicUsize::new(1);
    let workers = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .clamp(2, 8);
    let results = Mutex::new(Totals::default());
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                let mut mine = Totals::default();
                while pending.load(Relaxed) > 0 {
                    let next = stack.lock().unwrap_or_else(PoisonError::into_inner).pop();
                    let Some(item) = next else {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                        continue;
                    };
                    let mut found = Vec::new();
                    visit(item, m, &mut mine, progress, &mut |i| found.push(i));
                    if !found.is_empty() {
                        pending.fetch_add(found.len(), Relaxed);
                        stack
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .extend(found);
                    }
                    pending.fetch_sub(1, Relaxed);
                }
                results
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .merge(mine);
            });
        }
    });
    results.into_inner().unwrap_or_else(PoisonError::into_inner)
}

/// Adds flagged folders back into the folder tree and returns the folders worth showing.
fn keep_folders(t: &mut Totals, threshold: u64) -> Vec<String> {
    for (path, v) in t.path_sizes.values() {
        let parts: Vec<&str> = path.split('\\').collect();
        let mut key = parts[0].to_string();
        for part in parts
            .iter()
            .skip(1)
            .take(MAX_DEPTH.min(parts.len().saturating_sub(2)))
        {
            key.push('\\');
            key.push_str(part);
            add(&mut t.tree, &key, *v);
        }
        t.tree.insert(path.to_lowercase(), (path.clone(), *v));
    }
    let mut keep: Vec<String> = t
        .tree
        .values()
        .filter(|(_, v)| *v >= threshold)
        .map(|(p, _)| p.clone())
        .collect();
    keep.sort_by_key(String::len);
    keep
}

/// Rounds like PowerShell's [math]::Round, which rounds halves to even.
fn round(x: f64, places: i32) -> f64 {
    let f = 10f64.powi(places);
    (x * f).round_ties_even() / f
}

fn gib(bytes: u64, places: i32) -> f64 {
    round(bytes as f64 / GIB, places)
}

struct Node {
    n: String,
    p: String,
    s: f64,
    v: Option<String>,
    w: Option<String>,
    f: u8,
    d: String,
    g: u8,
    o: u8,
    c: Vec<usize>,
}

impl Node {
    fn new(n: &str, p: &str, s: f64) -> Self {
        Node {
            n: n.into(),
            p: p.into(),
            s,
            v: None,
            w: None,
            f: 0,
            d: String::new(),
            g: 0,
            o: 0,
            c: Vec::new(),
        }
    }
}

fn to_json(nodes: &[Node], i: usize) -> Value {
    let n = &nodes[i];
    json!({
        "n": n.n, "p": n.p, "s": n.s, "v": n.v, "w": n.w, "f": n.f, "d": n.d, "g": n.g, "o": n.o,
        "c": n.c.iter().map(|&k| to_json(nodes, k)).collect::<Vec<_>>(),
    })
}

/// What the app keeps from a scan: the report, and what the page may act on.
pub struct Report {
    pub json: String,
    /// Lowercase path -> (path, bytes) for every location the page shows.
    pub allowed: HashMap<String, (String, u64)>,
    /// Lowercase flagged folder -> its rule's action.
    pub rule_acts: HashMap<String, String>,
}

pub struct Context<'a> {
    pub drive: &'a str,
    pub env: &'a Env,
    pub rules: &'a [Rule],
    pub protection: &'a Protection,
    pub log_file: &'a str,
}

pub fn run(cx: &Context, progress: &Progress) -> Result<Report, String> {
    let drive = cx.drive;
    let (disk_total, _) = win::space(drive)
        .ok_or_else(|| format!("Drive {drive} wasn't found, or it isn't ready."))?;
    let started = Instant::now();
    let mut matcher = Matcher {
        exact: HashMap::new(),
        names: HashMap::new(),
        markers: HashMap::new(),
    };
    for (i, r) in cx.rules.iter().enumerate() {
        for p in &r.paths {
            if p.len() > 3 && p[..3].eq_ignore_ascii_case(&format!(r"{drive}\")) {
                matcher.exact.insert(p.to_lowercase(), i);
            }
        }
        for n in &r.names {
            matcher.names.insert(n.to_lowercase(), i);
        }
        for (k, v) in &r.markers {
            matcher.markers.insert(k.clone(), v.as_slice());
        }
    }
    let mut t = scan(drive, &matcher, progress);
    let seconds = started.elapsed().as_secs();
    let rule_index = |id: &str| cx.rules.iter().position(|r| r.id == id);

    // Without admin rights the scan can't read other accounts' parts of the Recycle Bin;
    // Windows itself reports the true size.
    if let (Some(bin_bytes), Some(ri)) = (win::bin_size(drive), rule_index("recycle")) {
        if bin_bytes > t.rule_sizes.get(&ri).copied().unwrap_or(0) {
            let bin = format!(r"{drive}\$Recycle.Bin");
            t.rule_sizes.insert(ri, bin_bytes);
            t.path_rule.insert(bin.to_lowercase(), (bin.clone(), ri));
            t.path_sizes.insert(bin.to_lowercase(), (bin, bin_bytes));
        }
    }
    let rule_acts: HashMap<String, String> = t
        .path_rule
        .iter()
        .map(|(k, (_, r))| (k.clone(), cx.rules[*r].act.clone()))
        .collect();
    let act = |p: &str| cx.protection.action_for(p, &rule_acts);
    let one_drives: Vec<String> = ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"]
        .iter()
        .filter_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()))
        .map(|s| format!("{}\\", s.to_lowercase()))
        .collect();
    let is_system = std::env::var("SystemDrive").is_ok_and(|s| s.eq_ignore_ascii_case(drive));
    let mut notes: HashMap<String, &str> = HashMap::new();
    if is_system {
        notes.insert(cx.env.windows.to_lowercase(), "Windows system files. Don't delete anything here by hand, apart from the cleanup guide's steps.");
        notes.insert(
            format!(r"{drive}\program files").to_lowercase(),
            "Installed apps. Remove them through Settings > Apps.",
        );
        notes.insert(
            format!(r"{drive}\program files (x86)").to_lowercase(),
            "Installed apps. Remove them through Settings > Apps.",
        );
        notes.insert(
            format!(r"{drive}\programdata").to_lowercase(),
            "Shared app data. Leave it unless you know what a folder is.",
        );
    }

    let mut allowed: HashMap<String, (String, u64)> = HashMap::new();
    allowed.insert(drive.to_lowercase(), (drive.to_string(), t.total));
    let mut nodes = vec![Node::new(drive, drive, gib(t.total, 2))];
    let mut index: HashMap<String, usize> = HashMap::from([(drive.to_lowercase(), 0)]);
    let set_act = |node: &mut Node| {
        node.d = act(&node.p);
        if node.d == "remove" {
            if node.f == 0 && Path::new(&format!(r"{}\.git", node.p)).exists() {
                node.g = 1;
            }
            let lp = node.p.to_lowercase();
            if one_drives.iter().any(|o| lp.starts_with(o)) {
                node.o = 1;
            }
        }
    };

    for path in keep_folders(&mut t, (MIN_NODE_GIB * GIB) as u64) {
        let lp = path.to_lowercase();
        let bytes = t.tree[&lp].1;
        let leaf = path.rsplit('\\').next().unwrap_or(&path);
        let mut node = Node::new(leaf, &path, gib(bytes, 2));
        allowed.insert(lp.clone(), (path.clone(), bytes));
        if let Some((_, r)) = t.path_rule.get(&lp) {
            let r = &cx.rules[*r];
            node.v = Some(r.verdict.clone());
            node.w = Some(r.why.clone());
            if r.paths.len() == 1 {
                node.n = r.label.clone();
            }
        } else if let Some(note) = notes.get(&lp) {
            node.w = Some((*note).into());
        }
        set_act(&mut node);
        let mut parent = lp.as_str();
        let pi = loop {
            match parent.rfind('\\') {
                Some(cut) => {
                    parent = &parent[..cut];
                    if let Some(&pi) = index.get(parent) {
                        break pi;
                    }
                }
                None => break 0,
            }
        };
        nodes.push(node);
        let id = nodes.len() - 1;
        nodes[pi].c.push(id);
        index.insert(lp, id);
    }
    for (name, len) in &t.root_files {
        let size = gib(*len, 2);
        if size < MIN_NODE_GIB {
            continue;
        }
        let path = format!(r"{drive}\{name}");
        let mut node = Node::new(name, &path, size);
        node.f = 1;
        allowed.insert(path.to_lowercase(), (path.clone(), *len));
        match name.to_lowercase().as_str() {
            "hiberfil.sys" => {
                node.v = Some("Review".into());
                node.w = Some("Hibernation file. Run powercfg /h off as administrator to remove it, which also turns off Hibernate and Fast Startup.".into());
            }
            "pagefile.sys" => {
                node.v = Some("Keep".into());
                node.w = Some("Windows virtual memory. Leave it alone.".into());
            }
            "swapfile.sys" => {
                node.v = Some("Keep".into());
                node.w = Some("Windows memory file. Leave it alone.".into());
            }
            _ => {}
        }
        set_act(&mut node);
        nodes.push(node);
        let id = nodes.len() - 1;
        nodes[0].c.push(id);
    }
    // Space in a folder that isn't in any child shown on its own.
    for i in 0..nodes.len() {
        if nodes[i].f == 1 || nodes[i].c.is_empty() {
            continue;
        }
        let rest = round(
            nodes[i].s - nodes[i].c.iter().map(|&k| nodes[k].s).sum::<f64>(),
            2,
        );
        if rest >= MIN_NODE_GIB {
            let other = Node::new("Other files", &nodes[i].p.clone(), rest);
            nodes.push(other);
            let id = nodes.len() - 1;
            nodes[i].c.push(id);
        }
    }

    let mut items = Vec::new();
    let mut sizes = Map::new();
    for (ri, r) in cx.rules.iter().enumerate() {
        let size = gib(t.rule_sizes.get(&ri).copied().unwrap_or(0), 2);
        sizes.insert(r.id.clone(), json!(size));
        if size < 0.01 || r.verdict == "Keep" {
            continue;
        }
        let mut all: Vec<(&String, u64)> = t
            .path_rule
            .iter()
            .filter(|(_, (_, x))| *x == ri)
            .filter_map(|(k, (p, _))| t.path_sizes.get(k).map(|(_, v)| (p, *v)))
            .filter(|(_, v)| *v > 0)
            .collect();
        all.sort_by_key(|a| std::cmp::Reverse(a.1));
        let locs: Vec<Value> = all
            .iter()
            .take(40)
            .map(|(p, v)| {
                allowed.insert(p.to_lowercase(), ((*p).clone(), *v));
                json!({"p": p, "gb": gib(*v, 2), "f": 0, "d": act(p), "g": 0})
            })
            .collect();
        items.push(
            json!({"id": r.id, "label": r.label, "gb": size, "verdict": r.verdict, "why": r.why,
            "act": r.act, "mode": r.mode, "count": all.len(), "paths": locs}),
        );
    }
    if let Some((name, len)) = t
        .root_files
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("hiberfil.sys"))
    {
        let gb = gib(*len, 2);
        items.push(json!({"id": "hiberfil", "label": "Hibernation file", "gb": gb, "verdict": "Review",
            "why": "Run powercfg /h off as administrator to remove it. This also turns off Hibernate and Fast Startup.",
            "act": "none", "mode": "recycle", "count": 1, "paths": [{"p": format!(r"{drive}\{name}"), "gb": gb, "f": 1, "d": "", "g": 0}]}));
    }

    let remove_command = |ids: &[&str], limit: usize| -> String {
        let wanted: Vec<usize> = ids.iter().filter_map(|id| rule_index(id)).collect();
        let mut found: Vec<(&String, u64)> = t
            .path_rule
            .iter()
            .filter(|(_, (_, r))| wanted.contains(r))
            .filter_map(|(k, (p, _))| t.path_sizes.get(k).map(|(_, v)| (p, *v)))
            .collect();
        if found.is_empty() {
            return String::new();
        }
        found.sort_by_key(|a| std::cmp::Reverse(a.1));
        let quoted: Vec<String> = found
            .iter()
            .take(limit)
            .map(|(p, _)| format!("'{}'", p.replace('\'', "''")))
            .collect();
        format!(
            "Remove-Item -LiteralPath {} -Recurse -Force",
            quoted.join(",\r\n  ")
        )
    };

    let free = win::free_bytes(drive);
    let room = win::bin_room(drive);
    let (_, file_system) = win::volume_info(drive);
    let data = json!({
        "drive": drive, "isSystem": is_system, "isAdmin": win::is_admin(),
        "health": {"diskName": "", "mediaType": "", "diskHealth": "", "volumeHealth": "", "fileSystem": file_system, "wearPct": null, "tempC": null},
        "scannedAt": win::scanned_at(), "seconds": seconds,
        "totalGb": gib(disk_total, 1), "freeGb": gib(free, 1), "usedGb": gib(disk_total - free, 1),
        "countedGb": gib(t.total, 1), "files": t.files, "unreadable": t.unreadable, "sizes": sizes,
        "shadowGb": null, "binRoomGb": if room >= 0 { json!(gib(room as u64, 2)) } else { json!(room) },
        "logFile": cx.log_file, "items": items, "tree": to_json(&nodes, 0),
        "buildCommand": remove_command(&["build", "target"], 40),
        "appCommand": remove_command(&["vsix", "appcache"], 10),
    });
    Ok(Report {
        json: data.to_string(),
        allowed,
        rule_acts,
    })
}
