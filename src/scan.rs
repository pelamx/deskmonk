use crate::i18n::t;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};
use walkdir::WalkDir;

pub const LARGE_FILE: u64 = 500 * 1024 * 1024;
pub const OLD_DOWNLOAD: Duration = Duration::from_secs(90 * 24 * 3600);
/// Smaller duplicates free almost nothing and are mostly app internals.
const DUP_MIN: u64 = 32 * 1024;
/// Never descended into: deleting anything inside breaks repos / projects, and they are huge to walk.
const SKIP_DIRS: &[&str] = &[".git", "node_modules"];

/// Folders Chromium and Electron apps (VS Code, Slack, Discord, Claude, Obsidian…) keep their caches in, inside
/// their own settings folder rather than the OS cache folder; often hundreds of MB each.
const APP_CACHE_DIRS: &[&str] = &["Cache", "Code Cache", "GPUCache", "DawnCache", "DawnGraphiteCache", "GrShaderCache", "ShaderCache", "CachedData"];

const JUNK_NAMES: &[&str] = &[".DS_Store", "Thumbs.db", "desktop.ini"];
const JUNK_EXT: &[&str] = &[
    "tmp",
    "temp",
    "bak",
    "old",
    "log",
    "crdownload",
    "part",
    "dmp",
];

/// Disk images and installer packages: once the app is installed, nothing needs them.
const INSTALLER_EXT: &[&str] = if cfg!(target_os = "macos") {
    &["dmg", "pkg", "mpkg", "iso", "xip"]
} else if cfg!(windows) {
    &["msi", "iso"]
} else {
    &["deb", "rpm", "iso"]
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Category {
    Duplicate,
    Junk,
    Installer,
    OldDownload,
    Large,
}

impl Category {
    pub const ALL: [Category; 5] = [Self::Duplicate, Self::Junk, Self::Installer, Self::OldDownload, Self::Large];

    pub fn label(self) -> &'static str {
        match self {
            Self::Duplicate => t("Kopyalar", "Duplicates", "Duplicados"),
            Self::Junk => t("Gereksiz dosyalar", "Junk files", "Archivos basura"),
            Self::Installer => t("Kurulum dosyaları", "Installers", "Instaladores"),
            Self::OldDownload => t("Eski indirmeler", "Old downloads", "Descargas antiguas"),
            Self::Large => t("Büyük dosyalar", "Large files", "Archivos grandes"),
        }
    }
}

#[derive(Clone)]
pub struct Item {
    pub path: PathBuf,
    pub size: u64,
    pub category: Category,
    /// Duplicate group number; 0 for other categories.
    pub group: usize,
    pub selected: bool,
}

impl Item {
    /// Name to show: the file or folder name, "Trash" for the OS trash.
    pub fn name(&self) -> String {
        if trash_dir().as_ref() == Some(&self.path) {
            return t("Çöp Kutusu", "Trash", "Papelera").into();
        }
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

/// Junk by name (logs, .old, .tmp, …), but never in app data: hidden folders (~/.config, …) and the OS ones in
/// `app_data` hold live databases (LevelDB logs) that apps need and recreate at once, so Clean seems to do nothing.
fn is_junk(path: &Path, app_data: &[PathBuf]) -> bool {
    let hidden = path.parent().is_some_and(|p| {
        p.components().any(|c| matches!(c, Component::Normal(n) if n.to_string_lossy().starts_with('.')))
    });
    if hidden || app_data.iter().any(|a| path.starts_with(a)) {
        return false;
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    JUNK_NAMES.contains(&name) || name.ends_with('~') || JUNK_EXT.contains(&ext.as_str())
}

/// A disk image or installer package outside app data, hidden folders and the mounted images.
fn is_installer(path: &Path, app_data: &[PathBuf], mounted: &HashSet<PathBuf>) -> bool {
    let hidden = path.parent().is_some_and(|p| {
        p.components().any(|c| matches!(c, Component::Normal(n) if n.to_string_lossy().starts_with('.')))
    });
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    INSTALLER_EXT.contains(&ext.as_str()) && !hidden && !app_data.iter().any(|a| path.starts_with(a)) && !mounted.contains(path)
}

/// Disk images in use right now (mounted), which are not offered.
fn mounted_images() -> HashSet<PathBuf> {
    if cfg!(target_os = "macos") {
        let out = std::process::Command::new("hdiutil").arg("info").output().map(|o| o.stdout).unwrap_or_default();
        String::from_utf8_lossy(&out)
            .lines()
            .filter_map(|l| l.strip_prefix("image-path"))
            .filter_map(|l| l.split_once(':'))
            .map(|(_, p)| PathBuf::from(p.trim()))
            .collect()
    } else {
        // Linux loop devices (a mounted .iso); Windows has no file to read this from.
        fs::read_dir("/sys/block")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| fs::read_to_string(e.path().join("loop/backing_file")).ok())
            .map(|p| PathBuf::from(p.trim()))
            .collect()
    }
}

/// Folders whose whole content is safe to delete: caches regenerate, the trash is already "deleted".
/// Each first-level entry inside one becomes a single Junk item (e.g. ~/.cache/google-chrome).
pub fn junk_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let home = dirs::home_dir();
    if cfg!(windows) {
        // dirs::cache_dir() is all of %LOCALAPPDATA% on Windows (real app data), so only %TEMP%.
        roots.push(std::env::temp_dir());
    } else {
        roots.extend(dirs::cache_dir()); // ~/.cache, ~/Library/Caches
    }
    roots.extend(trash_dir());
    // Flatpak apps keep their cache in their own sandbox folder, not in ~/.cache.
    if let Some(h) = &home {
        roots.extend(fs::read_dir(h.join(".var/app")).into_iter().flatten().flatten().map(|e| e.path().join("cache")).filter(|c| c.is_dir()));
    }
    #[cfg(target_os = "macos")]
    if let Some(h) = &home {
        // Sandboxed apps (Teams, App Store apps) cache inside their container, not in ~/Library/Caches.
        roots.extend(fs::read_dir(h.join("Library/Containers")).into_iter().flatten().flatten().map(|e| e.path().join("Data/Library/Caches")).filter(|c| c.is_dir()));
        roots.push(h.join("Library/Developer/Xcode/DerivedData"));
        roots.extend(system_cache_dir());
    }
    roots.extend(dirs::config_dir().map(|c| app_cache_dirs(&c)).unwrap_or_default());
    roots.extend(home.map(|h| h.join(".npm").join("_cacache")));
    roots
}

/// The cache folders of Chromium and Electron apps in `base` (Application Support, ~/.config, AppData\Roaming):
/// <app>/Cache, <app>/Default/GPUCache, <app>/Partitions/<name>/Code Cache.
fn app_cache_dirs(base: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut walk = WalkDir::new(base).min_depth(2).max_depth(4).into_iter();
    while let Some(entry) = walk.next() {
        let Ok(entry) = entry else { continue };
        if entry.file_type().is_dir() && APP_CACHE_DIRS.contains(&entry.file_name().to_str().unwrap_or("")) {
            found.push(entry.into_path());
            walk.skip_current_dir();
        }
    }
    found
}

/// macOS's per-user cache folder (/var/folders/…/C): the clang module cache, browser helpers, games and other apps
/// cache there, outside the home folder. Only for the account's own home: a test that points HOME at a throwaway
/// folder must not reach the real one.
#[cfg(target_os = "macos")]
pub fn system_cache_dir() -> Option<PathBuf> {
    let pw = unsafe { libc::getpwuid(libc::getuid()) };
    if pw.is_null() {
        return None;
    }
    let account_home = PathBuf::from(unsafe { std::ffi::CStr::from_ptr((*pw).pw_dir) }.to_str().ok()?);
    if dirs::home_dir()? != account_home {
        return None;
    }
    let mut buf = [0u8; 1024];
    let n = unsafe { libc::confstr(libc::_CS_DARWIN_USER_CACHE_DIR, buf.as_mut_ptr().cast(), buf.len()) };
    if n == 0 || n > buf.len() {
        return None;
    }
    let dir = std::ffi::CStr::from_bytes_until_nul(&buf).ok()?.to_str().ok()?.trim_end_matches('/');
    Some(PathBuf::from(dir)).filter(|d| d.is_dir())
}

/// Caches of macOS's own services in that folder (Dock and app icons, fonts, Launch Services, WebKit): they are in
/// use all the time, and deleting them leaves blank icons or a font rebuild until the next restart.
fn is_system_cache(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
        let dir = DIR.get_or_init(system_cache_dir);
        dir.is_some() && path.parent() == dir.as_deref() && path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("com.apple."))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        false
    }
}

/// Well-known folders the classification depends on.
pub struct Places {
    pub downloads: Option<PathBuf>,
    /// See [`junk_roots`].
    pub junk: Vec<PathBuf>,
    /// The user's own document/media folders.
    pub user: Vec<PathBuf>,
    /// Listed as one item instead of per entry. See [`trash_dir`].
    pub trash: Option<PathBuf>,
    /// Where apps keep their data besides hidden folders (~/Library, %USERPROFILE%\AppData). See [`is_junk`].
    pub app_data: Vec<PathBuf>,
}

impl Places {
    pub fn system() -> Self {
        let user = [
            dirs::download_dir(),
            dirs::document_dir(),
            dirs::desktop_dir(),
            dirs::picture_dir(),
            dirs::audio_dir(),
            dirs::video_dir(),
        ];
        Self {
            downloads: dirs::download_dir(),
            junk: junk_roots(),
            user: user.into_iter().flatten().collect(),
            trash: trash_dir(),
            app_data: dirs::home_dir()
                .into_iter()
                .filter_map(|h| {
                    let dir = if cfg!(windows) { "AppData" } else if cfg!(target_os = "macos") { "Library" } else { return None };
                    Some(h.join(dir))
                })
                .collect(),
        }
    }
}

/// The OS trash folder. None on Windows, whose Recycle Bin is not a plain folder.
pub fn trash_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        dirs::home_dir().map(|h| h.join(".Trash"))
    } else if cfg!(windows) {
        None
    } else {
        dirs::data_dir().map(|d| d.join("Trash"))
    }
}

/// Items in the OS trash must be removed for good, moving them "to the trash" again is meaningless.
pub fn is_in_trash(path: &Path) -> bool {
    trash_dir().is_some_and(|t| path.starts_with(t))
}

/// Which step a partial scan result comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    /// Still listing files; more results will come.
    Walking,
    /// Listing done; only duplicates are still missing.
    Comparing,
}

/// Hash of the whole file, or only its first `limit` bytes.
fn hash_file(path: &Path, limit: Option<u64>) -> io::Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    io::copy(
        &mut io::Read::take(File::open(path)?, limit.unwrap_or(u64::MAX)),
        &mut hasher,
    )?;
    Ok(hasher.finalize().into())
}

/// Splits `paths` into groups with equal hash, dropping singletons.
fn same_hash(paths: Vec<PathBuf>, limit: Option<u64>) -> Vec<Vec<PathBuf>> {
    let mut by_hash: HashMap<[u8; 32], Vec<PathBuf>> = HashMap::new();
    for path in paths {
        if let Ok(h) = hash_file(&path, limit) {
            by_hash.entry(h).or_default().push(path);
        }
    }
    by_hash.into_values().filter(|g| g.len() > 1).collect()
}

/// Scans `roots` (symlinks not followed). Each file lands in at most one category so sizes are never double-counted.
/// Content of `places.junk` folders found under a root is reported per first-level entry instead of per file.
/// `on_partial` gets everything found so far except duplicates about once a second while walking and once
/// when the walk is done, because comparing contents for duplicates is the slowest step.
/// The returned list is the final one and replaces the partial ones.
pub fn scan(
    roots: &[&Path],
    places: &Places,
    progress: &AtomicUsize,
    mut on_partial: impl FnMut(Vec<Item>, Phase),
) -> Vec<Item> {
    let now = SystemTime::now();
    // Duplicate candidates by size: only user files (not hidden, not in a git repo) big enough to matter.
    let mut by_size: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    let mut flagged: Vec<Item> = Vec::new(); // junk by name, old downloads, large files
    let mut junk_dirs: HashMap<PathBuf, u64> = HashMap::new();
    let mut repos: HashSet<PathBuf> = HashSet::new();
    let mut read_only: HashSet<PathBuf> = HashSet::new(); // folders this user may not write to right now
    let mut locked: HashSet<PathBuf> = HashSet::new(); // the same and not ours: their content cannot be deleted at all
    let mut stuck: HashSet<PathBuf> = HashSet::new(); // junk items with such a folder inside
    let mut last_report = Instant::now();
    let mounted = mounted_images();
    let desktop = dirs::desktop_dir();
    #[cfg(unix)]
    let mut inodes: HashSet<(u64, u64)> = HashSet::new(); // files with more than one name (hard links) seen so far
    // The whole trash is one item; caches are one item per app folder.
    let junk_key = |path: &Path| {
        let (jroot, rel) = places.junk.iter().find_map(|j| Some((j, path.strip_prefix(j).ok()?)))?;
        // A Chromium cache folder is one item, not one per data file in it.
        if places.trash.as_ref() == Some(jroot) || jroot.file_name().is_some_and(|n| APP_CACHE_DIRS.contains(&n.to_str().unwrap_or(""))) {
            Some(jroot.clone())
        } else {
            Some(jroot.join(rel.components().next()?))
        }
    };

    // A root inside another root would be walked twice and its files would look like duplicates of themselves.
    let roots: Vec<&Path> = roots
        .iter()
        .enumerate()
        .filter(|&(i, r)| {
            !roots
                .iter()
                .enumerate()
                .any(|(j, o)| j != i && r.starts_with(o) && (r != o || j < i))
        })
        .map(|(_, r)| *r)
        .collect();
    for root in roots {
        let walk = WalkDir::new(root)
            .into_iter()
            .filter_entry(|e| !SKIP_DIRS.contains(&e.file_name().to_str().unwrap_or("")) && !is_system_cache(e.path()));
        for entry in walk.filter_map(Result::ok) {
            if last_report.elapsed() > Duration::from_secs(1) {
                on_partial(snapshot(&junk_dirs, &flagged), Phase::Walking);
                last_report = Instant::now();
            }
            // Directories come before their content, so a repo is known before its files.
            if entry.file_type().is_dir() && entry.path().join(".git").exists() {
                repos.insert(entry.path().to_path_buf());
            }
            if entry.file_type().is_dir() && is_read_only(&entry) {
                read_only.insert(entry.path().to_path_buf());
                if !is_mine(&entry) {
                    locked.insert(entry.path().to_path_buf());
                }
            }
            // Clean could never delete this, so it is not offered.
            // shortcut: a cache with one locked subfolder is left out whole; list the deletable rest if that gets common.
            if entry.path().parent().is_some_and(|p| locked.contains(p)) {
                if let Some(key) = junk_key(entry.path()) {
                    junk_dirs.remove(&key);
                    stuck.insert(key);
                }
                continue;
            }
            if !entry.file_type().is_file() {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            progress.fetch_add(1, Ordering::Relaxed);
            // Another name (hard link) of a file already seen: deleting it frees nothing, and its size was counted.
            // shortcut: Unix only, std has no stable file id on Windows, where hard links in user folders are rare.
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.nlink() > 1 && !inodes.insert((meta.dev(), meta.ino())) {
                    continue;
                }
            }
            let path = entry.into_path();
            let size = meta.len();
            if let Some(key) = junk_key(&path) {
                if !stuck.contains(&key) {
                    *junk_dirs.entry(key).or_default() += size;
                }
                continue;
            }
            // Files cannot leave a read-only folder, and it is usually read-only on purpose: Go's module cache
            // (~/go/pkg/mod) and the like break when files go missing. Whole caches are junk roots, handled above.
            if path.parent().is_some_and(|p| read_only.contains(p)) {
                continue;
            }
            let modified = meta.modified().unwrap_or(now);
            let old = now.duration_since(modified).unwrap_or_default() > OLD_DOWNLOAD;
            let rel = path.strip_prefix(root).unwrap_or(&path);
            let in_repo = path.ancestors().any(|a| repos.contains(a));
            let packaged = cfg!(target_os = "macos") && in_package(rel);
            let class = if is_junk(&path, &places.app_data) {
                Some((Category::Junk, true))
            } else if !in_repo && !packaged && is_installer(&path, &places.app_data, &mounted) {
                // Elsewhere it may be kept on purpose (a virtual machine's .iso, an archive of releases).
                let ticked = places.downloads.iter().chain(&desktop).any(|d| path.starts_with(d));
                Some((Category::Installer, ticked))
            } else if old
                && places
                    .downloads
                    .as_ref()
                    .is_some_and(|d| path.starts_with(d))
            {
                Some((Category::OldDownload, false))
            } else if size >= LARGE_FILE {
                Some((Category::Large, false))
            } else {
                None
            };
            if let Some((category, selected)) = class {
                flagged.push(Item {
                    path: path.clone(),
                    size,
                    category,
                    group: 0,
                    selected,
                });
            }
            let hidden = rel.parent().is_some_and(|p| {
                p.components()
                    .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
            });
            if size >= DUP_MIN && !hidden && !packaged && !in_repo {
                by_size.entry(size).or_default().push(path);
            }
        }
    }
    on_partial(snapshot(&junk_dirs, &flagged), Phase::Comparing);

    // Duplicates: same size, then same first 64 KB, then same full content.
    let mut groups: Vec<Vec<PathBuf>> = Vec::new();
    for paths in by_size.into_values().filter(|p| p.len() > 1) {
        for candidates in same_hash(paths, Some(64 * 1024)) {
            groups.extend(same_hash(candidates, None));
        }
    }
    // Sort members first so each group's kept copy and the group order are deterministic.
    groups.iter_mut().for_each(|g| g.sort());
    groups.sort();

    let mut items = snapshot(&junk_dirs, &[]);
    let sizes: HashMap<&PathBuf, u64> = flagged.iter().map(|i| (&i.path, i.size)).collect();
    let mut dup_items = Vec::new();
    for (i, group) in groups.into_iter().enumerate() {
        let size = sizes
            .get(&group[0])
            .copied()
            .unwrap_or_else(|| fs::metadata(&group[0]).map_or(0, |m| m.len()));
        for (j, path) in group.into_iter().enumerate() {
            // The first copy is always kept. Extra copies are pre-selected only in the user's own folders;
            // elsewhere they may be files an installed app needs.
            let selected = j > 0 && places.user.iter().any(|u| path.starts_with(u));
            dup_items.push(Item {
                path,
                size,
                category: Category::Duplicate,
                group: i + 1,
                selected,
            });
        }
    }
    // A duplicate is listed only as a duplicate.
    let dup_paths: HashSet<&PathBuf> = dup_items.iter().map(|i| &i.path).collect();
    flagged.retain(|i| !dup_paths.contains(&i.path));
    items.extend(dup_items);
    flagged.sort_by_key(|i| std::cmp::Reverse(i.size));
    items.extend(flagged);
    items
}

/// Whether `rel` lies inside a folder macOS shows as one file (a package: Logic or GarageBand project, iMovie or
/// Photos library, app), so a copy there is part of that document. A name ending in digits ("Trip 2024.05") is no package.
fn in_package(rel: &Path) -> bool {
    rel.parent().is_some_and(|p| {
        p.components().any(|c| {
            Path::new(c.as_os_str()).extension().and_then(|e| e.to_str()).is_some_and(|e| e.bytes().all(|b| b.is_ascii_alphabetic()))
        })
    })
}

/// Whether this user may not create or remove entries in the folder right now.
#[cfg(unix)]
fn is_read_only(dir: &walkdir::DirEntry) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(dir.path().as_os_str().as_bytes()) else { return false };
    unsafe { libc::access(path.as_ptr(), libc::W_OK | libc::X_OK) != 0 }
}

/// Whether this user owns it, and so can make it writable. A root-owned folder in ~/.cache is not.
#[cfg(unix)]
fn is_mine(dir: &walkdir::DirEntry) -> bool {
    use std::os::unix::fs::MetadataExt;
    dir.metadata().is_ok_and(|m| m.uid() == unsafe { libc::geteuid() })
}

#[cfg(not(unix))]
fn is_read_only(_: &walkdir::DirEntry) -> bool {
    false
}

#[cfg(not(unix))]
fn is_mine(_: &walkdir::DirEntry) -> bool {
    true
}

/// Junk folders plus flagged files, biggest first within each.
fn snapshot(junk_dirs: &HashMap<PathBuf, u64>, flagged: &[Item]) -> Vec<Item> {
    let mut junk: Vec<Item> = junk_dirs
        .iter()
        .map(|(path, &size)| Item {
            path: path.clone(),
            size,
            category: Category::Junk,
            group: 0,
            selected: true,
        })
        .collect();
    junk.sort_by_key(|i| std::cmp::Reverse(i.size));
    let mut rest = flagged.to_vec();
    rest.sort_by_key(|i| std::cmp::Reverse(i.size));
    junk.extend(rest);
    junk
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn classifies_files() {
        let dir = std::env::temp_dir().join(format!("deskmonk-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for d in [
            "sub",
            ".config",
            "node_modules/pkg",
            "cache/app/deep",
            "repo/.git",
            "repo/src",
            "trash/files",
            "trash/info",
        ] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        let big = vec![7u8; 40_000];
        let mut other = big.clone();
        other[39_999] = 8; // same size and same first 64 KB check passes only on full hash
        fs::write(dir.join("a.bin"), &big).unwrap();
        fs::write(dir.join("sub/b.bin"), &big).unwrap();
        fs::write(dir.join("c.bin"), &other).unwrap();
        fs::write(dir.join(".config/d.bin"), &big).unwrap(); // hidden: not a duplicate candidate
        fs::write(dir.join("node_modules/pkg/e.bin"), &big).unwrap(); // skipped entirely
        fs::write(dir.join("repo/src/f.bin"), &big).unwrap(); // inside a git repo: not a candidate
        fs::write(dir.join("x.tmp"), "junk").unwrap();
        fs::write(dir.join(".DS_Store"), "j").unwrap();
        fs::write(dir.join(".config/000003.log"), "db").unwrap(); // an app's live database log: not junk
        fs::write(dir.join("cache/app/1"), "aaaa").unwrap();
        fs::write(dir.join("cache/app/deep/2"), "bb").unwrap();
        fs::write(dir.join("trash/files/old.txt"), vec![1u8; 100]).unwrap();
        fs::write(dir.join("trash/info/old.txt.trashinfo"), vec![1u8; 10]).unwrap();

        let progress = AtomicUsize::new(0);
        let places = Places {
            trash: Some(dir.join("trash")),
            downloads: None,
            junk: vec![dir.join("cache"), dir.join("trash")],
            user: vec![dir.join("sub")],
            app_data: vec![],
        };
        let mut partial = Vec::new();
        // Passing a root twice and a root inside another must not create self-duplicates.
        let items = scan(
            &[&dir, &dir.join("sub"), &dir],
            &places,
            &progress,
            |p, _| partial = p,
        );
        assert_eq!(
            partial
                .iter()
                .filter(|i| i.category == Category::Junk)
                .count(),
            4
        );
        assert!(partial.iter().all(|i| i.category != Category::Duplicate));
        fs::remove_dir_all(&dir).unwrap();

        let of = |c: Category| items.iter().filter(|i| i.category == c).collect::<Vec<_>>();
        let dups = of(Category::Duplicate);
        assert_eq!(dups.len(), 2);
        assert!(dups[0].path.ends_with("a.bin") && !dups[0].selected);
        assert!(dups[1].path.ends_with("sub/b.bin") && dups[1].selected);
        let junk = of(Category::Junk);
        assert_eq!(junk.len(), 4);
        assert!(junk[0].path.ends_with("trash") && junk[0].size == 110); // the whole trash is one item
        assert!(junk[1].path.ends_with("cache/app") && junk[1].size == 6); // whole cache folder as one item
        assert_eq!(progress.load(Ordering::Relaxed), 12); // node_modules and .git not walked
        assert_eq!(items.len(), 6);
        assert_eq!(human_size(1536), "1.5 KB");
    }

    #[test]
    fn finds_installers() {
        let dir = std::env::temp_dir().join(format!("deskmonk-inst-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for d in ["dl", "vm", "repo/.git", "lib", ".hidden"] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        for f in ["dl/a.iso", "dl/b.ISO", "vm/c.iso", "repo/d.iso", "lib/e.iso", ".hidden/f.iso", "dl/g.zip"] {
            fs::write(dir.join(f), f).unwrap();
        }
        let places = Places { trash: None, downloads: Some(dir.join("dl")), junk: vec![], user: vec![], app_data: vec![dir.join("lib")] };
        let mounted = HashSet::from([dir.join("dl/mounted.iso")]);
        assert!(is_installer(&dir.join("dl/a.iso"), &places.app_data, &mounted));
        assert!(!is_installer(&dir.join("dl/mounted.iso"), &places.app_data, &mounted));
        let items = scan(&[&dir], &places, &AtomicUsize::new(0), |_, _| {});
        fs::remove_dir_all(&dir).unwrap();
        let mut found: Vec<(String, bool)> = items
            .iter()
            .filter(|i| i.category == Category::Installer)
            .map(|i| (i.path.strip_prefix(&dir).unwrap().to_string_lossy().replace('\\', "/"), i.selected))
            .collect();
        found.sort();
        // Not the one in a repo, in app data, in a hidden folder, nor a .zip; ticked only in Downloads.
        assert_eq!(found, [("dl/a.iso".into(), true), ("dl/b.ISO".into(), true), ("vm/c.iso".into(), false)]);
    }

    #[test]
    fn finds_electron_app_caches() {
        let dir = std::env::temp_dir().join(format!("deskmonk-appcache-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for d in ["Code/Cache/Cache_Data", "Code/CachedData", "Code/User", "Google/Chrome/Default/GPUCache", "Claude/Partitions/x/Code Cache", "Cache/inner", "Notes/MyCache", "Deep/a/b/c/Cache"] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        fs::write(dir.join("Notes/Cache"), "a file, not a folder").unwrap();
        let mut found: Vec<String> = app_cache_dirs(&dir).iter().map(|p| p.strip_prefix(&dir).unwrap().to_string_lossy().replace('\\', "/")).collect();
        found.sort();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, ["Claude/Partitions/x/Code Cache", "Code/Cache", "Code/CachedData", "Google/Chrome/Default/GPUCache"]);
    }

    #[test]
    fn package_contents_are_not_copies() {
        assert!(in_package(Path::new("Music/Song.logicx/Media/Audio Files/take.wav")));
        assert!(in_package(Path::new("iMovie Library.imovielibrary/Event/clip.mov")));
        assert!(!in_package(Path::new("Pictures/Trip 2024.05/a.jpg")));
        assert!(!in_package(Path::new("Documents/report.pdf")));
    }

    #[cfg(unix)]
    #[test]
    fn a_hard_link_is_not_a_copy() {
        let dir = std::env::temp_dir().join(format!("deskmonk-links-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.bin"), vec![7u8; 40_000]).unwrap();
        fs::hard_link(dir.join("a.bin"), dir.join("b.bin")).unwrap();
        let places = Places { trash: None, downloads: None, junk: vec![], user: vec![dir.clone()], app_data: vec![] };
        let items = scan(&[&dir], &places, &AtomicUsize::new(0), |_, _| {});
        fs::remove_dir_all(&dir).unwrap();
        assert!(items.is_empty(), "{:?}", items.iter().map(|i| &i.path).collect::<Vec<_>>());
    }

    #[cfg(unix)]
    #[test]
    fn does_not_offer_files_in_read_only_folders() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 {
            return; // root may write anywhere
        }
        let dir = std::env::temp_dir().join(format!("deskmonk-ro-{}", std::process::id()));
        fs::create_dir_all(dir.join("mod@v1")).unwrap();
        fs::create_dir_all(dir.join("mine")).unwrap();
        let body = vec![7u8; DUP_MIN as usize];
        fs::write(dir.join("mod@v1/a.bin"), &body).unwrap();
        fs::write(dir.join("mine/a.bin"), &body).unwrap();
        fs::write(dir.join("mine/b.bin"), &body).unwrap();
        fs::set_permissions(dir.join("mod@v1"), fs::Permissions::from_mode(0o555)).unwrap();
        let places = Places { trash: None, downloads: None, junk: vec![], user: vec![], app_data: vec![] };
        let items = scan(&[&dir], &places, &AtomicUsize::new(0), |_, _| {});
        fs::set_permissions(dir.join("mod@v1"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(items.len(), 2); // the two copies in the writable folder
        assert!(items.iter().all(|i| i.path.parent().unwrap().ends_with("mine")));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn does_not_offer_what_cannot_be_deleted() {
        if unsafe { libc::geteuid() } == 0 {
            return; // root may delete anything
        }
        let etc = Path::new("/etc"); // root-owned everywhere
        let places = Places { trash: None, downloads: None, junk: vec![etc.into()], user: vec![], app_data: vec![] };
        let items = scan(&[etc], &places, &AtomicUsize::new(0), |_, _| {});
        assert!(items.is_empty());
    }
}
