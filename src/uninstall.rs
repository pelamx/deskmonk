//! Uninstaller: an app and the files it left in the user's folders (settings, caches, saved state) go to the Trash.
//! Leftovers are matched by exact name only (bundle id or app name on macOS; launcher id, name or program on Linux),
//! never by prefix: com.google.Chrome must not take com.google.Chrome.canary's files.

use crate::scan::{Category, Item};
use std::path::{Path, PathBuf};

/// What removes the app itself, as shown to the user and as run.
pub type Remover = Option<(String, Vec<String>)>;

/// What uninstalling an app takes.
pub struct Found {
    /// Files and folders that go to the Trash, all ticked: the app's own files first, then its leftovers.
    pub parts: Vec<Item>,
    /// What removes the app itself, as shown and as run: Flatpak, Snap, or the uninstaller registered with Windows.
    /// Runs before any file goes.
    pub command: Remover,
    /// Another installed copy of the app (same bundle id or name) that uses the same settings, so they stay.
    pub shared: Option<PathBuf>,
    /// Only something else can remove the app (a Linux system package, a Windows program with no uninstaller
    /// in a folder that needs admin rights), so only the leftovers are offered.
    pub system: bool,
}

/// Whether the app can be removed at all: macOS's own apps live on the sealed system volume, and the ones that show
/// in /Applications (Safari) are links into it that the system protects (the "restricted" flag).
pub fn removable(app: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        const SF_RESTRICTED: u32 = 0x0008_0000;
        !app.starts_with("/System") && app.symlink_metadata().is_ok_and(|m| m.st_flags() & SF_RESTRICTED == 0)
    }
    #[cfg(windows)]
    {
        static ROOTS: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();
        app.symlink_metadata().is_ok() && !windows_own(app, ROOTS.get_or_init(crate::applock::app_dirs))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    app.symlink_metadata().is_ok()
}

/// Windows' own programs in Program Files (Defender, Media Player, Mail) and the parts other apps need (WebView2,
/// Edge's updater): Windows keeps them, and nothing deskMonk could do would remove them.
#[cfg(any(windows, test))]
fn windows_own(app: &Path, roots: &[PathBuf]) -> bool {
    const OWN: [&str; 17] = [
        "internet explorer", "windows defender", "windows defender advanced threat protection", "windows mail",
        "windows media player", "windows photo viewer", "windows nt", "windows portable devices", "windows security",
        "windows sidebar", "windowspowershell", "windowsapps", "modifiablewindowsapps", "common files",
        "microsoft\\edgeupdate", "microsoft\\edgewebview", "microsoft\\edgecore",
    ];
    let Some(rel) = roots.iter().find_map(|r| app.strip_prefix(r).ok()) else { return false };
    let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect();
    let first = parts.first().cloned().unwrap_or_default();
    let two = parts.get(..2).map(|p| p.join("\\")).unwrap_or_default();
    OWN.contains(&first.as_str()) || OWN.contains(&two.as_str())
}

/// Looks up the app's files and their sizes; walks folders, so call it off the UI thread.
pub fn find(app: &Path) -> Found {
    let (own, command, system) = own_files(app);
    let shared = shared_with(app);
    let mut leftovers = if shared.is_some() { Vec::new() } else { leftovers(app) };
    leftovers.retain(|p| !own.contains(p));
    leftovers.dedup();
    let item = |path: PathBuf| Item { size: size(&path), path, category: Category::Junk, group: 0, selected: true };
    let mut parts: Vec<Item> = own.into_iter().map(item).collect();
    let mut rest: Vec<Item> = leftovers.into_iter().map(item).collect();
    rest.sort_by_key(|p| std::cmp::Reverse(p.size));
    parts.extend(rest);
    Found { parts, command, shared, system }
}

/// Runs the package tool, then moves the ticked parts to the Trash. Returns how many went, the bytes freed and the
/// first error. If the package tool fails (or its password prompt is cancelled) nothing is touched.
pub fn remove(found: &Found) -> (usize, u64, Option<String>) {
    if let Some((_, cmd)) = &found.command {
        let mut run = std::process::Command::new(&cmd[0]);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut run, NO_WINDOW);
        match run.args(&cmd[1..]).output() {
            Ok(out) if out.status.success() => {}
            Ok(out) => return (0, 0, Some(format!("{}: {}", cmd.join(" "), String::from_utf8_lossy(&out.stderr).trim()))),
            Err(e) => return (0, 0, Some(format!("{}: {e}", cmd[0]))),
        }
    }
    let (mut n, mut freed, mut first_error) = (0, 0, None);
    // Gone meanwhile (the user, the app's own updater): nothing left to do for it.
    for part in found.parts.iter().filter(|p| p.selected && p.path.symlink_metadata().is_ok()) {
        match crate::to_trash(&part.path) {
            Ok(_) => {
                n += 1;
                freed += part.size;
            }
            Err(e) => {
                first_error.get_or_insert_with(|| format!("{}: {e}", part.name()));
            }
        }
    }
    (n, freed, first_error)
}

fn size(path: &Path) -> u64 {
    walkdir::WalkDir::new(path).into_iter().flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum()
}

fn existing(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    paths.into_iter().filter(|p| p.symlink_metadata().is_ok()).collect()
}

/// The app's own files, the package tool that removes it instead, and whether only a system package manager can.
#[cfg(target_os = "macos")]
fn own_files(app: &Path) -> (Vec<PathBuf>, Remover, bool) {
    // The list may be older than the app: another program can delete it while the page is open.
    (existing([app.to_path_buf()]), None, false)
}

#[cfg(target_os = "macos")]
fn bundle_id(app: &Path) -> Option<String> {
    use objc2_foundation::{NSBundle, NSString};
    let id = objc2::rc::autoreleasepool(|_| NSBundle::bundleWithPath(&NSString::from_str(&app.to_string_lossy()))?.bundleIdentifier().map(|s| s.to_string()))?;
    // Joined to folder paths below: one that could climb out of them is not a bundle id.
    (!id.is_empty() && !id.contains('/') && id != "." && id != "..").then_some(id)
}

/// Another copy of the app with the same bundle id (found by Spotlight, or among the installed apps) or the same
/// name in another app folder: test builds, "X Try.app", /Applications and ~/Applications. Its settings and data are
/// the same files, so taking them as this copy's leftovers would wipe the other copy's.
#[cfg(target_os = "macos")]
fn shared_with(app: &Path) -> Option<PathBuf> {
    let me = app.canonicalize().ok()?;
    let id = bundle_id(app);
    let mut copies: Vec<PathBuf> = crate::applock::app_dirs().iter().filter_map(|d| Some(d.join(app.file_name()?))).collect();
    copies.extend(crate::applock::installed_apps());
    if let Some(id) = id.as_deref().filter(|id| id.chars().all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c))) {
        let query = format!("kMDItemCFBundleIdentifier == '{id}'");
        if let Ok(out) = std::process::Command::new("mdfind").arg(query).output() {
            copies.extend(String::from_utf8_lossy(&out.stdout).lines().map(PathBuf::from));
        }
    }
    copies.into_iter().find(|c| {
        c.canonicalize().is_ok_and(|c| c != me) && (c.file_name() == app.file_name() || (id.is_some() && bundle_id(c) == id))
    })
}

// shortcut: Linux and Windows don't look for a second copy; they rarely keep two installs of one app side by side.
#[cfg(not(target_os = "macos"))]
fn shared_with(_: &Path) -> Option<PathBuf> {
    None
}

/// The usual places in ~/Library, by bundle id and by app name. Nothing for an app that is gone: macOS may still
/// answer its bundle id from a cache, and the files could belong to another copy.
#[cfg(target_os = "macos")]
fn leftovers(app: &Path) -> Vec<PathBuf> {
    let Some(lib) = dirs::home_dir().map(|h| h.join("Library")) else { return Vec::new() };
    if app.symlink_metadata().is_err() {
        return Vec::new();
    }
    let mut paths = Vec::new();
    if let Some(id) = bundle_id(app) {
        for rel in [
            format!("Application Support/{id}"),
            format!("Caches/{id}"),
            format!("Containers/{id}"),
            format!("Application Scripts/{id}"),
            format!("HTTPStorages/{id}"),
            format!("HTTPStorages/{id}.binarycookies"),
            format!("WebKit/{id}"),
            format!("Cookies/{id}.binarycookies"),
            format!("Preferences/{id}.plist"),
            format!("Saved Application State/{id}.savedState"),
            format!("Logs/{id}"),
            format!("LaunchAgents/{id}.plist"),
        ] {
            paths.push(lib.join(rel));
        }
    }
    if let Some(name) = app.file_stem().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty()) {
        for dir in ["Application Support", "Caches", "Logs"] {
            paths.push(lib.join(dir).join(&name));
        }
    }
    existing(paths)
}

/// A launcher in the user's own folder goes with its program when that is in the home folder too (an AppImage);
/// Flatpak and Snap apps go through their tool, which asks for the password when needed.
#[cfg(target_os = "linux")]
fn own_files(app: &Path) -> (Vec<PathBuf>, Remover, bool) {
    use crate::applock::{desktop_key, exe_of};
    let text = std::fs::read_to_string(app).unwrap_or_default();
    let shown = |cmd: Vec<String>| Some((cmd.join(" "), cmd));
    if let Some(id) = desktop_key(&text, "X-Flatpak") {
        return (Vec::new(), shown(["flatpak", "uninstall", "-y", "--noninteractive", id].map(String::from).into()), false);
    }
    if let Some(name) = desktop_key(&text, "X-SnapInstanceName") {
        return (Vec::new(), shown(["snap", "remove", name].map(String::from).into()), false);
    }
    let Some(home) = dirs::home_dir() else { return (Vec::new(), None, true) };
    if !app.starts_with(&home) {
        // shortcut: system packages (apt, dnf, pacman) are left to the package manager; dpkg -S / rpm -qf + pkexec would do it here.
        return (Vec::new(), None, true);
    }
    // A copy that renames or hides a system launcher (Omarchy keeps many) stands for the system package's app.
    let name = app.file_name().unwrap_or_default();
    if crate::applock::app_dirs().iter().any(|d| !d.starts_with(&home) && d.join(name).exists()) {
        return (Vec::new(), None, true);
    }
    let mut own = vec![app.to_path_buf()];
    own.extend(exe_of(&text).filter(|exe| exe.starts_with(&home)));
    (own, None, false)
}

/// Folders and files named after the launcher id, its Name or its program in ~/.config, ~/.cache, ~/.local/share
/// and ~/.local/state (any case: VS Code's "code" keeps ~/.config/Code), and a Flatpak app's ~/.var/app folder.
#[cfg(target_os = "linux")]
fn leftovers(app: &Path) -> Vec<PathBuf> {
    use crate::applock::{desktop_key, exe_of};
    // Shared by many apps or the desktop itself; a launcher named "Fonts" must not take the user's fonts.
    const SHARED: [&str; 22] = [
        "applications", "autostart", "backgrounds", "dconf", "desktop-directories", "flatpak", "fonts", "gtk-3.0", "gtk-4.0",
        "icons", "keyrings", "menus", "mime", "pulse", "recently-used.xbel", "sounds", "systemd", "themes", "trash",
        "user-dirs.dirs", "user-dirs.locale", "deskmonk",
    ];
    let text = std::fs::read_to_string(app).unwrap_or_default();
    let mut names: Vec<String> = app.file_stem().into_iter().map(|s| s.to_string_lossy().into_owned()).collect();
    names.extend(desktop_key(&text, "Name").map(String::from));
    names.extend(exe_of(&text).and_then(|e| e.file_name().map(|n| n.to_string_lossy().into_owned())));
    let names: Vec<String> = names.into_iter().map(|n| n.to_lowercase()).filter(|n| !n.is_empty() && !SHARED.contains(&n.as_str())).collect();
    let mut paths = Vec::new();
    for base in [dirs::config_dir(), dirs::cache_dir(), dirs::data_dir(), dirs::state_dir()].into_iter().flatten() {
        for entry in std::fs::read_dir(&base).into_iter().flatten().flatten() {
            if names.contains(&entry.file_name().to_string_lossy().to_lowercase()) {
                paths.push(entry.path());
            }
        }
    }
    if let (Some(id), Some(home)) = (desktop_key(&text, "X-Flatpak"), dirs::home_dir()) {
        paths.push(home.join(".var/app").join(id));
    }
    paths.sort();
    existing(paths)
}

#[cfg(windows)]
const NO_WINDOW: u32 = 0x0800_0000; // CREATE_NO_WINDOW: PowerShell must not flash a console over the GUI

/// One entry of Windows' installed programs list (Settings > Apps), from the registry's Uninstall keys.
#[cfg(any(windows, test))]
#[derive(Debug, Default)]
struct Program {
    location: String,
    icon: String,
    uninstall: String,
}

/// Read through PowerShell: its JSON is UTF-8, where reg.exe answers in the console code page and would garble
/// a Turkish user name in a per-user install path. Runs once per app opened in the uninstaller.
#[cfg(windows)]
fn programs() -> Vec<Program> {
    use std::os::windows::process::CommandExt;
    let keys = ["HKLM:\\Software", "HKLM:\\Software\\WOW6432Node", "HKCU:\\Software"]
        .map(|k| format!("'{k}\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*'"))
        .join(",");
    let script = format!(
        "[Console]::OutputEncoding=[Text.Encoding]::UTF8; ConvertTo-Json -Compress -InputObject @(Get-ItemProperty {keys} -ErrorAction SilentlyContinue | Where-Object {{ $_.UninstallString -and $_.SystemComponent -ne 1 }} | Select-Object InstallLocation,DisplayIcon,UninstallString)"
    );
    match std::process::Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", &script]).creation_flags(NO_WINDOW).output() {
        Ok(out) => parse_programs(&String::from_utf8_lossy(&out.stdout)),
        Err(_) => Vec::new(),
    }
}

#[cfg(any(windows, test))]
fn parse_programs(json: &str) -> Vec<Program> {
    let list: Vec<serde_json::Value> = serde_json::from_str(json.trim()).unwrap_or_default();
    let field = |v: &serde_json::Value, k: &str| v[k].as_str().unwrap_or("").trim().to_string();
    list.iter().map(|v| Program { location: field(v, "InstallLocation"), icon: field(v, "DisplayIcon"), uninstall: field(v, "UninstallString") }).collect()
}

/// A Windows path for comparing: lowercase, backslashes, no quotes or trailing backslash.
#[cfg(any(windows, test))]
fn key(path: &str) -> String {
    path.trim().trim_matches('"').replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// A command line split into the program and the rest: `"C:\x\unins000.exe" /S`, `MsiExec.exe /X{…}`.
#[cfg(any(windows, test))]
fn split_command(line: &str) -> (String, String) {
    let line = line.trim();
    if let Some((program, rest)) = line.strip_prefix('"').and_then(|l| l.split_once('"')) {
        return (program.into(), rest.trim().into());
    }
    // ASCII lowercase keeps every byte offset where it was.
    match line.to_ascii_lowercase().find(".exe") {
        Some(i) => (line[..i + 4].into(), line[i + 4..].trim().into()),
        None => (line.into(), String::new()),
    }
}

/// The folder of the file an entry's value names; an icon value may end in ",0" (its index in the file).
#[cfg(any(windows, test))]
fn folder_of(value: &str) -> String {
    let value = value.trim();
    let value = match value.rsplit_once(',') {
        Some((file, index)) if index.trim().parse::<i32>().is_ok() => file,
        _ => value,
    };
    key(&split_command(value).0).rsplit_once('\\').map(|(dir, _)| dir.to_string()).unwrap_or_default()
}

/// The entry whose folder holds `exe`, the closest one if several: its install location when it names one, otherwise
/// its icon's or uninstaller's folder. An entry with a location elsewhere never matches by its uninstaller: Visual
/// Studio Build Tools' uninstaller is the Visual Studio Installer's setup.exe, and must not be taken for it.
/// `roots` (Program Files, Windows) never count as an app's folder: an uninstaller sitting right in one would match every app.
#[cfg(any(windows, test))]
fn program_for<'a>(exe: &str, programs: &'a [Program], roots: &[String]) -> Option<&'a Program> {
    let exe = key(exe);
    programs
        .iter()
        .filter_map(|p| {
            let dirs = if p.location.is_empty() { vec![folder_of(&p.icon), folder_of(&p.uninstall)] } else { vec![key(&p.location)] };
            dirs.into_iter()
                .filter(|dir| !dir.is_empty() && !roots.contains(dir) && exe.starts_with(&format!("{dir}\\")))
                .map(|dir| dir.len())
                .max()
                .map(|len| (len, p))
        })
        .max_by_key(|(len, _)| *len)
        .map(|(_, p)| p)
}

/// Runs an UninstallString through Start-Process, which shows the UAC prompt an uninstaller usually needs (a plain
/// CreateProcess fails with "requires elevation") and waits for it and the copy it often starts of itself.
/// MsiExec's /I opens the repair screen; /X uninstalls.
#[cfg(any(windows, test))]
fn uninstall_command(line: &str) -> Vec<String> {
    let (program, mut args) = split_command(line);
    if key(&program).ends_with("msiexec.exe") && args.to_ascii_lowercase().starts_with("/i") {
        args = format!("/X{}", &args[2..]);
    }
    let quote = |s: &str| format!("'{}'", s.replace('\'', "''"));
    let mut script = format!("$p = Start-Process -FilePath {} -Wait -PassThru", quote(&program));
    if !args.is_empty() {
        script += &format!(" -ArgumentList {}", quote(&args));
    }
    script += "; exit $p.ExitCode";
    ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", &script].map(String::from).into()
}

/// Program Files and the other app folders, and the Windows folder, as `key`s.
#[cfg(windows)]
fn roots() -> Vec<String> {
    let mut roots: Vec<String> = crate::applock::app_dirs().iter().map(|d| key(&d.to_string_lossy())).collect();
    roots.extend(std::env::var("SystemRoot").ok().map(|s| key(&s)));
    roots
}

/// The program's own uninstaller when Windows knows one; otherwise a per-user program folder goes to the Recycle Bin
/// (one in Program Files needs admin rights, which deskMonk does not ask for).
#[cfg(windows)]
fn own_files(app: &Path) -> (Vec<PathBuf>, Remover, bool) {
    let roots = roots();
    if let Some(p) = program_for(&app.to_string_lossy(), &programs(), &roots) {
        return (Vec::new(), Some((p.uninstall.clone(), uninstall_command(&p.uninstall))), false);
    }
    match (app.parent(), dirs::home_dir()) {
        (Some(dir), Some(home)) if dir.starts_with(&home) && dir.parent().is_some_and(|r| roots.contains(&key(&r.to_string_lossy()))) => {
            (vec![dir.to_path_buf()], None, false)
        }
        _ => (Vec::new(), None, true),
    }
}

/// Folders in AppData (Roaming, Local, LocalLow) named after the program's folder or file: Notepad++ for
/// Program Files\Notepad++\notepad++.exe, and Google\Chrome (two levels, the vendor's folder only with the app's
/// name under it) for Program Files\Google\Chrome\Application\chrome.exe.
#[cfg(windows)]
fn leftovers(app: &Path) -> Vec<PathBuf> {
    let local = dirs::data_local_dir();
    let low = local.as_ref().and_then(|l| l.parent().map(|p| p.join("LocalLow")));
    let bases: Vec<PathBuf> = [dirs::config_dir(), local, low].into_iter().flatten().collect();
    leftovers_in(app, &crate::applock::app_dirs(), &bases)
}

/// `leftovers` with the program folders (`roots`) and the AppData folders (`bases`) given, for the tests.
#[cfg(any(windows, test))]
fn leftovers_in(app: &Path, roots: &[PathBuf], bases: &[PathBuf]) -> Vec<PathBuf> {
    // Shared by many programs or by Windows; never taken on a name match alone.
    const SHARED: [&str; 27] = [
        "microsoft", "packages", "programs", "temp", "google", "apple", "adobe", "intel", "nvidia", "nvidia corporation", "amd",
        "mozilla", "deskmonk", "crashdumps", "d3dscache", "windows", "history", "virtualstore", "publishers", "comms",
        "connecteddevicesplatform", "package cache", "app", "bin", "launcher", "setup", "update",
    ];
    let rel: Vec<String> = roots
        .iter()
        .find_map(|root| app.parent()?.strip_prefix(root).ok())
        .map(|r| r.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    let mut names: Vec<String> = app.file_stem().map(|s| s.to_string_lossy().to_lowercase()).into_iter().collect();
    names.extend(rel.first().map(|r| r.to_lowercase()));
    names.retain(|n| !n.is_empty() && !SHARED.contains(&n.as_str()));
    let mut paths = Vec::new();
    for base in bases {
        if let [vendor, product, ..] = rel.as_slice() {
            paths.push(base.join(vendor).join(product));
        }
        for entry in std::fs::read_dir(&base).into_iter().flatten().flatten() {
            if names.contains(&entry.file_name().to_string_lossy().to_lowercase()) {
                paths.push(entry.path());
            }
        }
    }
    paths.sort();
    existing(paths)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn own_files(_: &Path) -> (Vec<PathBuf>, Remover, bool) {
    (Vec::new(), None, true)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn leftovers(_: &Path) -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_gone_meanwhile_is_not_an_error() {
        let gone = std::env::temp_dir().join(format!("deskmonk-gone-{}.app", std::process::id()));
        let found = Found { parts: vec![Item { path: gone.clone(), size: 5, category: Category::Junk, group: 0, selected: true }], command: None, shared: None, system: false };
        assert_eq!(remove(&found), (0, 0, None));
        assert!(find(&gone).parts.is_empty(), "a vanished app has nothing to remove");
        assert!(!removable(&gone));
        if cfg!(target_os = "macos") && Path::new("/Applications/Safari.app").exists() {
            assert!(!removable(Path::new("/Applications/Safari.app")), "the system's own Safari");
        }
    }

    #[test]
    fn windows_finds_the_programs_uninstaller() {
        let json = r#"[{"InstallLocation":"C:\\Program Files\\Notepad++\\","DisplayIcon":null,"UninstallString":"\"C:\\Program Files\\Notepad++\\uninstall.exe\""},
            {"InstallLocation":"","DisplayIcon":"C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe,0","UninstallString":"\"C:\\Program Files\\Google\\Chrome\\Application\\120.0\\Installer\\setup.exe\" --uninstall"},
            {"InstallLocation":null,"DisplayIcon":"","UninstallString":"MsiExec.exe /I{1234-ABCD}"},
            {"InstallLocation":"C:\\Program Files","DisplayIcon":"","UninstallString":"C:\\Program Files\\unins000.exe"},
            {"InstallLocation":"C:\\Users\\Çağrı\\AppData\\Local\\Programs\\Foo","DisplayIcon":"","UninstallString":"C:\\Users\\Çağrı\\AppData\\Local\\Programs\\Foo\\Uninstall Foo.exe /currentuser"}]"#;
        let programs = parse_programs(json);
        assert_eq!(programs.len(), 5);
        assert!(parse_programs("").is_empty() && parse_programs("garbage").is_empty());
        let roots = [key("C:\\Program Files"), key("C:\\Windows")];
        let find = |exe: &str| program_for(exe, &programs, &roots).map(|p| p.uninstall.clone());
        assert_eq!(find("C:\\PROGRAM FILES\\Notepad++\\notepad++.exe").as_deref(), Some("\"C:\\Program Files\\Notepad++\\uninstall.exe\""), "by install location, any case");
        assert!(find("C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe").unwrap().contains("setup.exe"), "by the icon's folder");
        assert!(find("C:\\Program Files\\Notepad++ Extra\\x.exe").is_none(), "a folder is not a prefix of a longer name");
        assert!(find("C:\\Program Files\\Other\\other.exe").is_none(), "an entry pointing at Program Files itself matches nothing");
        assert!(find("C:\\Users\\çağrı\\AppData\\Local\\Programs\\Foo\\Foo.exe").is_some(), "non-ASCII user folders");

        // Build Tools' uninstaller is the Installer's setup.exe; the Installer must get its own entry, never that one.
        let vs = parse_programs(
            r#"[{"InstallLocation":"C:\\VS\\2022\\BuildTools","DisplayIcon":"C:\\VS\\2022\\BuildTools\\devenv.ico","UninstallString":"\"C:\\VS\\Installer\\setup.exe\" uninstall --installPath \"C:\\VS\\2022\\BuildTools\""},
                {"InstallLocation":"\"C:\\VS\\Installer\"","DisplayIcon":"\"C:\\VS\\Installer\\setup.exe\"","UninstallString":"\"C:\\VS\\Installer\\setup.exe\" /uninstall"}]"#,
        );
        for order in [vs.iter().collect::<Vec<_>>(), vs.iter().rev().collect()] {
            let programs: Vec<Program> = order.iter().map(|p| Program { location: p.location.clone(), icon: p.icon.clone(), uninstall: p.uninstall.clone() }).collect();
            assert_eq!(program_for("C:\\VS\\Installer\\setup.exe", &programs, &roots).map(|p| p.uninstall.as_str()), Some("\"C:\\VS\\Installer\\setup.exe\" /uninstall"));
        }
        let build_tools_only = &parse_programs(r#"[{"InstallLocation":"C:\\VS\\2022\\BuildTools","UninstallString":"C:\\VS\\Installer\\setup.exe uninstall"}]"#);
        assert!(program_for("C:\\VS\\Installer\\setup.exe", build_tools_only, &roots).is_none(), "not by another program's uninstaller");

        assert_eq!(split_command("\"C:\\a b\\unins000.exe\" /S"), ("C:\\a b\\unins000.exe".into(), "/S".into()));
        assert_eq!(split_command("C:\\İz\\Uninstall Foo.exe /currentuser"), ("C:\\İz\\Uninstall Foo.exe".into(), "/currentuser".into()));
        assert_eq!(folder_of("C:\\x\\app.exe,0"), "c:\\x");
        let msi = uninstall_command("MsiExec.exe /I{1234-ABCD}");
        assert_eq!(msi.last().unwrap(), "$p = Start-Process -FilePath 'MsiExec.exe' -Wait -PassThru -ArgumentList '/X{1234-ABCD}'; exit $p.ExitCode");
        let quoted = uninstall_command("\"C:\\Bob's Apps\\unins000.exe\"");
        assert_eq!(quoted.last().unwrap(), "$p = Start-Process -FilePath 'C:\\Bob''s Apps\\unins000.exe' -Wait -PassThru; exit $p.ExitCode");
    }

    #[test]
    fn windows_keeps_its_own_programs() {
        let pf = std::env::temp_dir().join("Program Files");
        let roots = [pf.clone()];
        assert!(windows_own(&pf.join("Windows Defender/MpCmdRun.exe"), &roots));
        assert!(windows_own(&pf.join("Internet Explorer/iexplore.exe"), &roots));
        assert!(windows_own(&pf.join("Microsoft/EdgeWebView/Application/msedgewebview2.exe"), &roots), "other apps need WebView2");
        assert!(!windows_own(&pf.join("Microsoft/Edge/Application/msedge.exe"), &roots), "Edge has an uninstaller of its own");
        assert!(!windows_own(&pf.join("Windows Kits/10/x.exe"), &roots), "the SDK is a program like any other");
        assert!(!windows_own(&pf.join("Git/cmd/git-gui.exe"), &roots));
        assert!(!windows_own(Path::new("elsewhere/Windows Defender/x.exe"), &roots), "only inside the program folders");
    }

    #[test]
    fn windows_leftovers_are_the_apps_own_folders() {
        let base = std::env::temp_dir().join(format!("deskmonk-winleft-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (pf, roaming, local) = (base.join("Programs"), base.join("Roaming"), base.join("Local"));
        for dir in ["Roaming/Code/User", "Roaming/Notepad++", "Roaming/Codex", "Roaming/Microsoft", "Local/Google/Chrome/User Data", "Local/Google/Drive"] {
            std::fs::create_dir_all(base.join(dir)).unwrap();
        }
        let roots = [pf.clone()];
        let bases = [roaming.clone(), local.clone()];
        let code = leftovers_in(&pf.join("Microsoft VS Code/Code.exe"), &roots, &bases);
        assert_eq!(code, vec![roaming.join("Code")], "by the program's name, exactly");
        assert_eq!(leftovers_in(&pf.join("Notepad++/notepad++.exe"), &roots, &bases), vec![roaming.join("Notepad++")], "by its folder's name, any case");
        assert_eq!(leftovers_in(&pf.join("Google/Chrome/Application/chrome.exe"), &roots, &bases), vec![local.join("Google").join("Chrome")], "the vendor's folder only with the app's name under it");
        assert!(leftovers_in(&pf.join("Microsoft/Teams/teams.exe"), &roots, &bases).is_empty(), "never a shared folder like Microsoft");
        std::fs::remove_dir_all(&base).unwrap();
    }
}
