//! The one place that decides what may be deleted, and how. A port of ActionFor in DriveLens.ps1:
//! the same lists and the same order of checks, so both versions refuse the same paths.

use std::collections::HashMap;
use std::os::windows::fs::MetadataExt;

use windows_sys::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Favorites, FOLDERID_Music,
    FOLDERID_Pictures, FOLDERID_StartMenu, FOLDERID_Templates, FOLDERID_Videos,
};

use crate::rules::{Env, Rule};
use crate::win;

pub struct Protection {
    /// Never these, nor any folder that contains them.
    exact: Vec<String>,
    /// Nothing inside these, except flagged folders.
    trees: Vec<String>,
    /// Never a folder with this name, nor anything inside one.
    names: Vec<String>,
}

fn norm(p: &str) -> String {
    p.trim_end_matches('\\').to_lowercase()
}

/// True when `p` is strictly inside `parent`. Both are lowercase without a trailing backslash.
fn under(p: &str, parent: &str) -> bool {
    p.len() > parent.len() + 1 && p.starts_with(parent) && p.as_bytes()[parent.len()] == b'\\'
}

impl Protection {
    /// `extra` holds this program's own folders, which are never deletable either.
    pub fn new(env: &Env, rules: &[Rule], extra: &[String]) -> Self {
        let d = &env.drive;
        let (u, la, ra, win) = (&env.user, &env.local, &env.roaming, &env.windows);
        let known = [
            &FOLDERID_Desktop,
            &FOLDERID_Documents,
            &FOLDERID_Pictures,
            &FOLDERID_Videos,
            &FOLDERID_Music,
            &FOLDERID_Favorites,
            &FOLDERID_Templates,
            &FOLDERID_StartMenu,
            &FOLDERID_Downloads,
        ]
        .into_iter()
        .filter_map(win::known_folder);
        let mut exact: Vec<String> = [
            win.clone(),
            format!(r"{d}\Program Files"),
            format!(r"{d}\Program Files (x86)"),
            format!(r"{d}\ProgramData"),
            format!(r"{d}\Users"),
            u.clone(),
            std::env::var("PUBLIC").unwrap_or_default(),
            format!(r"{u}\AppData"),
            la.clone(),
            ra.clone(),
            format!(r"{u}\AppData\LocalLow"),
            format!(r"{u}\Downloads"),
            format!(r"{u}\Documents"),
            format!(r"{u}\Desktop"),
            format!(r"{u}\Pictures"),
            format!(r"{u}\Videos"),
            format!(r"{u}\Music"),
            format!(r"{u}\Saved Games"),
            format!(r"{u}\Contacts"),
            format!(r"{u}\Links"),
            format!(r"{u}\Searches"),
            format!(r"{u}\.ssh"),
            format!(r"{u}\.gnupg"),
            format!(r"{u}\.aws"),
            format!(r"{u}\.azure"),
            format!(r"{u}\.kube"),
            format!(r"{u}\.docker"),
            std::env::var("OneDrive").unwrap_or_default(),
            std::env::var("OneDriveConsumer").unwrap_or_default(),
            std::env::var("OneDriveCommercial").unwrap_or_default(),
            format!(r"{d}\Recovery"),
            format!(r"{d}\Boot"),
            format!(r"{d}\EFI"),
            format!(r"{d}\System Volume Information"),
            format!(r"{d}\$Recycle.Bin"),
            format!(r"{d}\$SysReset"),
            format!(r"{d}\Config.Msi"),
            format!(r"{d}\Documents and Settings"),
            format!(r"{d}\bootmgr"),
            format!(r"{d}\BOOTNXT"),
            format!(r"{d}\pagefile.sys"),
            format!(r"{d}\hiberfil.sys"),
            format!(r"{d}\swapfile.sys"),
            format!(r"{d}\DumpStack.log.tmp"),
        ]
        .into_iter()
        .chain(known)
        .chain(extra.iter().cloned())
        .collect();
        // Rules without an action: never delete them nor what holds them.
        exact.extend(
            rules
                .iter()
                .filter(|r| r.act == "none")
                .flat_map(|r| r.paths.iter().cloned()),
        );

        let mut trees: Vec<String> = [
            win.clone(),
            format!(r"{d}\Program Files"),
            format!(r"{d}\Program Files (x86)"),
            format!(r"{d}\ProgramData"),
            format!(r"{u}\AppData"),
            format!(r"{d}\System Volume Information"),
            format!(r"{d}\$Recycle.Bin"),
            format!(r"{d}\Recovery"),
            format!(r"{d}\Boot"),
            format!(r"{d}\EFI"),
            format!(r"{d}\Windows.old"),
            format!(r"{d}\$WinREAgent"),
            format!(r"{d}\$Windows.~BT"),
            format!(r"{d}\$Windows.~WS"),
            format!(r"{u}\.ssh"),
            format!(r"{u}\.gnupg"),
        ]
        .into();
        // Nothing inside this program's own folders either.
        trees.extend(extra.iter().cloned());
        // Other people's profiles on this PC.
        if let Ok(rd) = std::fs::read_dir(format!(r"{d}\Users")) {
            trees.extend(
                rd.flatten()
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                    .map(|e| format!(r"{d}\Users\{}", e.file_name().to_string_lossy()))
                    .filter(|p| !p.eq_ignore_ascii_case(u)),
            );
        }
        let clean = |v: Vec<String>| {
            v.iter()
                .filter(|s| !s.is_empty())
                .map(|s| norm(s))
                .collect()
        };
        Protection {
            exact: clean(exact),
            trees: clean(trees),
            names: [".git", ".svn", ".hg", "winsxs", "user data"]
                .map(String::from)
                .into(),
        }
    }

    /// clean, cleanold, remove or bin; "" when DriveLens may not delete it.
    /// `rule_acts` maps each flagged folder (lowercase) to its rule's action.
    pub fn action_for(&self, p: &str, rule_acts: &HashMap<String, String>) -> String {
        let b = p.as_bytes();
        if p.len() < 4 || b[1] != b':' || b[2] != b'\\' || p.contains("\\..") {
            return String::new();
        }
        let lp = norm(p);
        if let Some(act) = rule_acts.get(&lp) {
            return if act == "none" {
                String::new()
            } else {
                act.clone()
            };
        }
        let named =
            |n: &String| lp.ends_with(&format!("\\{n}")) || lp.contains(&format!("\\{n}\\"));
        if self.names.iter().any(named)
            || self.exact.iter().any(|e| *e == lp || under(e, &lp))
            || self.trees.iter().any(|t| *t == lp || under(&lp, t))
            || rule_acts.keys().any(|k| under(&lp, k))
        {
            return String::new();
        }
        match std::fs::symlink_metadata(p) {
            // System files and links (junctions, symbolic links) are never offered.
            Ok(m) if m.file_attributes() & (0x4 | 0x400) == 0 => "remove".into(),
            _ => String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (Protection, HashMap<String, String>) {
        let env = Env::detect("C:");
        (Protection::new(&env, &[], &[]), HashMap::new())
    }

    #[test]
    fn refuses_system_and_personal_folders() {
        let (p, acts) = setup();
        let env = Env::detect("C:");
        for path in [
            "C:\\".to_string(),
            "C:".into(),
            env.windows.clone(),
            format!("{}\\System32", env.windows),
            r"C:\Program Files".into(),
            r"C:\ProgramData\Microsoft".into(),
            env.user.clone(),
            env.local.clone(),
            format!(r"{}\Google", env.local),
            format!(r"{}\Documents", env.user),
            r"C:\Users".into(),
            r"C:\pagefile.sys".into(),
            r"C:\Users\..\Windows".into(),
        ] {
            assert_eq!(p.action_for(&path, &acts), "", "{path}");
        }
    }

    #[test]
    fn git_folders_and_links_are_refused_but_plain_folders_are_not() {
        let (p, mut acts) = setup();
        let base = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("safety-test");
        let base_s = base.to_string_lossy().to_string();
        std::fs::create_dir_all(base.join("project").join(".git").join("objects")).unwrap();
        std::fs::create_dir_all(base.join("project").join("src")).unwrap();
        assert_eq!(p.action_for(&format!(r"{base_s}\project\.git"), &acts), "");
        assert_eq!(
            p.action_for(&format!(r"{base_s}\project\.git\objects"), &acts),
            ""
        );
        assert_eq!(
            p.action_for(&format!(r"{base_s}\project\src"), &acts),
            "remove"
        );
        assert_eq!(p.action_for(&format!(r"{base_s}\missing"), &acts), "");
        acts.insert(norm(&format!(r"{base_s}\project\src")), "clean".into());
        acts.insert(norm(&format!(r"{base_s}\project")), "none".into());
        assert_eq!(
            p.action_for(&format!(r"{base_s}\project\src"), &acts),
            "clean"
        );
        assert_eq!(p.action_for(&format!(r"{base_s}\project"), &acts), "");
        std::fs::remove_dir_all(&base).unwrap();
    }
}
