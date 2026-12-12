//! The detection rules, shared with the PowerShell version through rules.json.

use serde_json::Value;
use std::path::Path;

const RULES_JSON: &str = include_str!("../../rules.json");

pub struct Rule {
    pub id: String,
    pub label: String,
    pub verdict: String,
    /// clean, cleanold, remove, bin or none.
    pub act: String,
    /// recycle or delete: what the Delete dialog suggests first.
    pub mode: String,
    pub why: String,
    pub paths: Vec<String>,
    pub names: Vec<String>,
    /// Folder name -> files, one of which must sit next to the folder for the name rule to apply.
    pub markers: Vec<(String, Vec<String>)>,
}

/// The folders the rule paths are written against.
pub struct Env {
    pub drive: String,
    pub user: String,
    pub local: String,
    pub roaming: String,
    pub windows: String,
    pub browser_caches: Vec<String>,
    pub browser_sites: Vec<String>,
}

fn var(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_default()
        .trim_end_matches('\\')
        .to_string()
}

impl Env {
    pub fn detect(drive: &str) -> Self {
        let user = var("USERPROFILE");
        let local = var("LOCALAPPDATA");
        let mut windows = var("SystemRoot");
        if windows.is_empty() {
            windows = var("windir");
        }
        let mut caches = Vec::new();
        let mut sites = Vec::new();
        for base in [
            "Google\\Chrome\\User Data",
            "Microsoft\\Edge\\User Data",
            "BraveSoftware\\Brave-Browser\\User Data",
        ] {
            for profile in subdirs(&format!("{local}\\{base}")) {
                let name = Path::new(&profile)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if name == "Default" || name.starts_with("Profile ") {
                    caches.push(format!("{profile}\\Cache"));
                    caches.push(format!("{profile}\\Code Cache"));
                    sites.push(format!("{profile}\\Service Worker\\CacheStorage"));
                }
            }
        }
        caches.extend(
            subdirs(&format!("{local}\\Mozilla\\Firefox\\Profiles"))
                .into_iter()
                .map(|p| format!("{p}\\cache2")),
        );
        Env {
            drive: drive.to_string(),
            user,
            local,
            roaming: var("APPDATA"),
            windows,
            browser_caches: caches,
            browser_sites: sites,
        }
    }

    fn expand(&self, p: &str) -> Vec<String> {
        match p {
            "{browserCaches}" => self.browser_caches.clone(),
            "{browserSites}" => self.browser_sites.clone(),
            _ => vec![p
                .replace("{drive}", &self.drive)
                .replace("{user}", &self.user)
                .replace("{local}", &self.local)
                .replace("{roaming}", &self.roaming)
                .replace("{windows}", &self.windows)],
        }
    }
}

fn subdirs(dir: &str) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| format!("{dir}\\{}", e.file_name().to_string_lossy()))
        .collect()
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn text(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

pub fn load(env: &Env) -> Result<Vec<Rule>, String> {
    let list: Vec<Value> =
        serde_json::from_str(RULES_JSON).map_err(|e| format!("rules.json is not valid: {e}"))?;
    Ok(list
        .iter()
        .map(|r| {
            let verdict = text(r, "verdict");
            let mut act = text(r, "act");
            if act.is_empty() {
                act = match verdict.as_str() {
                    "Safe" => "clean",
                    "Review" => "remove",
                    _ => "none",
                }
                .into();
            }
            let mode = Some(text(r, "mode"))
                .filter(|m| !m.is_empty())
                .unwrap_or_else(|| "recycle".into());
            let markers = r
                .get("markers")
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .map(|(k, v)| (k.to_lowercase(), strings(v)))
                        .collect()
                })
                .unwrap_or_default();
            Rule {
                id: text(r, "id"),
                label: text(r, "label"),
                verdict,
                act,
                mode,
                why: text(r, "why"),
                paths: strings(&r["paths"])
                    .iter()
                    .flat_map(|p| env.expand(p))
                    .collect(),
                names: strings(&r["names"]),
                markers,
            }
        })
        .collect())
}
