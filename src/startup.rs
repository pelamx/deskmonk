//! Programs that start at login, and switching them off or on the way the system's own settings do, so the
//! change can also be undone there: Linux autostart entries (Hidden=true in the user's copy), macOS launch agents
//! (launchctl disable), Windows Run entries and Startup folder shortcuts (StartupApproved, as Task Manager does).
//! A program already running keeps running: the change counts from the next login.

use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub name: String,
    /// What it starts.
    pub command: String,
    pub enabled: bool,
    /// False for system-wide entries that need an administrator to change.
    pub can_change: bool,
    /// Platform id: the .desktop file name, the launchd label, or "Run"/"StartupFolder" + value name.
    key: String,
    /// Where it is defined.
    source: PathBuf,
}

// ---------------------------------------------------------------- Linux

#[cfg(target_os = "linux")]
fn user_dir() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("autostart"))
}

#[cfg(target_os = "linux")]
pub fn list() -> Vec<Item> {
    let mut files: std::collections::BTreeMap<String, PathBuf> = Default::default();
    // System entries first, so the user's copy of the same file wins.
    for dir in [Some(PathBuf::from("/etc/xdg/autostart")), user_dir()].into_iter().flatten() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".desktop") {
                files.insert(name, entry.path());
            }
        }
    }
    files
        .into_iter()
        .filter_map(|(key, source)| {
            let text = std::fs::read_to_string(&source).ok()?;
            let (name, command, enabled) = parse_desktop(&text);
            Some(Item { name: name.unwrap_or_else(|| key.trim_end_matches(".desktop").into()), command, enabled, can_change: true, key, source })
        })
        .collect()
}

/// Name, Exec and whether it starts, from a .desktop file's [Desktop Entry] group.
#[allow(dead_code)]
fn parse_desktop(text: &str) -> (Option<String>, String, bool) {
    let (mut name, mut exec, mut enabled, mut in_entry) = (None, String::new(), true, false);
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        let Some((key, value)) = line.split_once('=').filter(|_| in_entry) else { continue };
        match key.trim() {
            "Name" if name.is_none() => name = Some(value.trim().to_string()),
            "Exec" => exec = value.trim().to_string(),
            "Hidden" if value.trim() == "true" => enabled = false,
            "X-GNOME-Autostart-enabled" if value.trim() == "false" => enabled = false,
            _ => {}
        }
    }
    (name, exec, enabled)
}

/// The entry's text with its on/off lines replaced: `Hidden=true` right under [Desktop Entry] when off.
#[allow(dead_code)]
fn switched(text: &str, on: bool) -> String {
    let mut out = String::new();
    for line in text.lines().filter(|l| !l.trim_start().starts_with("Hidden=") && !l.trim_start().starts_with("X-GNOME-Autostart-enabled=")) {
        out.push_str(line);
        out.push('\n');
        if !on && line.trim() == "[Desktop Entry]" {
            out.push_str("Hidden=true\n");
        }
    }
    out
}

#[cfg(target_os = "linux")]
pub fn set(item: &Item, on: bool) -> Result<(), String> {
    let dir = user_dir().ok_or("no config folder")?;
    let text = std::fs::read_to_string(&item.source).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(&item.key), switched(&text, on)).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- macOS

#[cfg(target_os = "macos")]
fn domain() -> String {
    format!("gui/{}", unsafe { libc::getuid() })
}

#[cfg(target_os = "macos")]
fn plist_value(path: &std::path::Path, key: &str) -> Option<String> {
    let out = std::process::Command::new("plutil").args(["-extract", key, "raw", "-o", "-"]).arg(path).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(target_os = "macos")]
pub fn list() -> Vec<Item> {
    let disabled = parse_disabled(&crate::hardware::run("launchctl", &["print-disabled", &domain()]));
    let home = dirs::home_dir().unwrap_or_default();
    let mut items = Vec::new();
    // launchctl's per-user switch works for the system-wide agents too, without an administrator.
    for dir in [home.join("Library/LaunchAgents"), PathBuf::from("/Library/LaunchAgents")] {
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "plist")).collect();
        files.sort();
        for source in files {
            let Some(label) = plist_value(&source, "Label") else { continue };
            // Apple's own, and deskMonk's App Lock guard, which must not be switched off from here.
            if label.starts_with("com.apple.") || label.to_lowercase().contains("deskmonk") {
                continue;
            }
            let command = plist_value(&source, "Program").or_else(|| plist_value(&source, "ProgramArguments.0")).unwrap_or_default();
            let enabled = match disabled.get(&label) {
                Some(&off) => !off,
                None => plist_value(&source, "Disabled").as_deref() != Some("true"),
            };
            let name = app_name(&command).unwrap_or_else(|| label.clone());
            items.push(Item { name, command, enabled, can_change: true, key: label, source });
        }
    }
    items
}

/// "Google Chrome" for a program inside /Applications/Google Chrome.app/.
#[allow(dead_code)]
fn app_name(command: &str) -> Option<String> {
    let i = command.find(".app/")?;
    Some(command[..i].rsplit('/').next()?.to_string())
}

/// `launchctl print-disabled` lines: `"label" => disabled` (or `=> true` on older macOS).
#[allow(dead_code)]
fn parse_disabled(text: &str) -> std::collections::HashMap<String, bool> {
    text.lines()
        .filter_map(|l| {
            let (label, state) = l.split_once("=>")?;
            let state = state.trim().trim_end_matches(',');
            Some((label.trim().trim_matches('"').to_string(), matches!(state, "disabled" | "true")))
        })
        .collect()
}

#[cfg(target_os = "macos")]
pub fn set(item: &Item, on: bool) -> Result<(), String> {
    let target = format!("{}/{}", domain(), item.key);
    let out = std::process::Command::new("launchctl").args([if on { "enable" } else { "disable" }, &target]).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    // Start or stop it now too; fails harmlessly when it already is.
    let now = if on { vec!["bootstrap".to_string(), domain(), item.source.display().to_string()] } else { vec!["bootout".to_string(), target] };
    let _ = std::process::Command::new("launchctl").args(now).output();
    Ok(())
}

// ---------------------------------------------------------------- Windows

#[cfg(windows)]
const LIST_SCRIPT: &str = r#"
$o = @()
foreach ($h in 'HKCU','HKLM') {
  $k = "$($h):\Software\Microsoft\Windows\CurrentVersion\Run"
  if (Test-Path $k) { (Get-ItemProperty $k).PSObject.Properties | Where-Object { $_.Name -notlike 'PS*' } | ForEach-Object { $o += [pscustomobject]@{ hive = $h; kind = 'Run'; name = $_.Name; cmd = [string]$_.Value } } }
}
Get-ChildItem ([Environment]::GetFolderPath('Startup')) -File -ErrorAction SilentlyContinue | Where-Object { $_.Name -ne 'desktop.ini' } | ForEach-Object { $o += [pscustomobject]@{ hive = 'HKCU'; kind = 'StartupFolder'; name = $_.Name; cmd = $_.FullName } }
foreach ($i in $o) {
  $a = "$($i.hive):\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\$($i.kind)"
  $v = (Get-ItemProperty $a -Name $i.name -ErrorAction SilentlyContinue).($i.name)
  $i | Add-Member enabled (-not ($v -and ($v[0] -band 1)))
}
ConvertTo-Json -Compress -InputObject @($o)
"#;

#[cfg(windows)]
pub fn list() -> Vec<Item> {
    parse_windows(&crate::hardware::run("powershell", &["-NoProfile", "-NonInteractive", "-Command", LIST_SCRIPT]))
}

#[allow(dead_code)]
fn parse_windows(text: &str) -> Vec<Item> {
    let v: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let name = e["name"].as_str()?.to_string();
            let kind = e["kind"].as_str()?;
            Some(Item {
                name: name.trim_end_matches(".lnk").to_string(),
                command: e["cmd"].as_str().unwrap_or("").to_string(),
                enabled: e["enabled"].as_bool().unwrap_or(true),
                // Entries for all users (HKLM) need an administrator.
                can_change: e["hive"].as_str() == Some("HKCU"),
                key: format!("{kind}\\{name}"),
                source: PathBuf::new(),
            })
        })
        .collect()
}

#[cfg(windows)]
pub fn set(item: &Item, on: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let (kind, name) = item.key.split_once('\\').ok_or("bad entry")?;
    // The first byte says on (2) or off (3); Task Manager writes the rest as zeros (or the time it was switched off).
    let data = if on { "020000000000000000000000" } else { "030000000000000000000000" };
    let key = format!("HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\{kind}");
    let out = std::process::Command::new("reg")
        .args(["add", &key, "/v", name, "/t", "REG_BINARY", "/d", data, "/f"])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| e.to_string())?;
    out.status.success().then_some(()).ok_or_else(|| String::from_utf8_lossy(&out.stderr).trim().to_string())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub fn list() -> Vec<Item> {
    Vec::new()
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub fn set(_: &Item, _: bool) -> Result<(), String> {
    Err("not supported".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_switches_desktop_entries() {
        let text = "[Desktop Entry]\nName=Dropbox\nName[tr]=Dropbox TR\nExec=dropbox start\nX-GNOME-Autostart-enabled=true\n[Desktop Action x]\nName=Other\n";
        assert_eq!(parse_desktop(text), (Some("Dropbox".into()), "dropbox start".into(), true));
        let off = switched(text, false);
        assert!(!parse_desktop(&off).2);
        assert!(!off.contains("X-GNOME-Autostart-enabled"));
        assert!(parse_desktop(&switched(&off, true)).2);
    }

    #[test]
    fn reads_launchd_and_windows_state() {
        let d = parse_disabled("disabled services = {\n\t\"com.a\" => disabled\n\t\"com.b\" => enabled\n\t\"com.c\" => true\n}\n");
        assert_eq!((d["com.a"], d["com.b"], d["com.c"]), (true, false, true));
        assert_eq!(app_name("/Applications/Google Chrome.app/Contents/MacOS/x").as_deref(), Some("Google Chrome"));
        let w = parse_windows(r#"[{"hive":"HKCU","kind":"Run","name":"Spotify","cmd":"spotify.exe","enabled":false},{"hive":"HKLM","kind":"Run","name":"Driver","cmd":"d.exe","enabled":true}]"#);
        assert_eq!((w[0].enabled, w[0].can_change, w[1].can_change), (false, true, false));
    }
}
