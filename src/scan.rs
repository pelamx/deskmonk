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
/// node_modules is handled in the walk instead: skipped too, unless the project is stale (see [`stale_build`]).
const SKIP_DIRS: &[&str] = &[".git"];
/// A project nobody touched this long gets its rebuildable build folder (node_modules, Rust target) offered.
pub const STALE_PROJECT: Duration = Duration::from_secs(90 * 24 * 3600);
/// Screenshots older than this are offered.
pub const OLD_SCREENSHOT: Duration = Duration::from_secs(30 * 24 * 3600);
/// Photos compared for "similar": smaller ones are icons, bigger ones are slow to decode.
const PHOTO_MIN: u64 = 50 * 1024;
const PHOTO_MAX: u64 = 40 * 1024 * 1024;
// shortcut: compares at most this many photos per scan (decoding is the slow part); raise it or cache hashes if users ask.
const PHOTO_LIMIT: usize = 3000;
/// Differing bits of two 64-bit dHashes that still count as the same picture.
const SIMILAR_BITS: u32 = 5;
/// Start of a screenshot's file name in the languages macOS, Windows and GNOME/KDE name them in.
const SCREENSHOT_NAMES: &[&str] = &["screenshot", "screen shot", "ekran resmi", "ekran görüntüsü", "captura de pantalla", "bildschirmfoto", "capture d"];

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
    /// Photos that look alike (burst shots, edits, resized copies), grouped like duplicates.
    Similar,
    Junk,
    /// Developer caches and the build folders of stale projects; all rebuilt when needed.
    Dev,
    Installer,
    OldDownload,
    Screenshot,
    /// iPhone and iPad backups made by Finder / iTunes.
    Backup,
    Large,
    /// Empty folders and links pointing at nothing, in the user's folders.
    Empty,
}

impl Category {
    pub const ALL: [Category; 10] = [
        Self::Duplicate, Self::Similar, Self::Junk, Self::Dev, Self::Installer, Self::OldDownload, Self::Screenshot, Self::Backup, Self::Large, Self::Empty,
    ];

    /// Listed in groups whose first member is kept.
    pub fn grouped(self) -> bool {
        matches!(self, Self::Duplicate | Self::Similar)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Duplicate => t("Kopyalar", "Duplicates", "Duplicados"),
            Self::Junk => t("Gereksiz dosyalar", "Junk files", "Archivos basura"),
            Self::Installer => t("Kurulum dosyaları", "Installers", "Instaladores"),
            Self::OldDownload => t("Eski indirmeler", "Old downloads", "Descargas antiguas"),
            Self::Large => t("Büyük dosyalar", "Large files", "Archivos grandes"),
            Self::Similar => t("Benzer fotoğraflar", "Similar photos", "Fotos similares"),
            Self::Dev => t("Geliştirici dosyaları", "Developer files", "Archivos de desarrollo"),
            Self::Screenshot => t("Eski ekran görüntüleri", "Old screenshots", "Capturas antiguas"),
            Self::Backup => t("Telefon yedekleri", "Phone backups", "Copias del teléfono"),
            Self::Empty => t("Boş klasörler", "Empty folders", "Carpetas vacías"),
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
        if self.category == Category::Backup
            && let Some(name) = backup_name(&self.path)
        {
            return name;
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
        // Copies of attachments opened from Mail; Mail makes them again when one is opened again.
        roots.push(h.join("Library/Containers/com.apple.mail/Data/Library/Mail Downloads"));
        roots.extend(system_cache_dir());
    }
    roots.extend(dirs::config_dir().map(|c| app_cache_dirs(&c)).unwrap_or_default());
    roots.extend(home.map(|h| h.join(".npm").join("_cacache")));
    roots
}

/// Developer tool caches, rebuilt or downloaded again when needed. Each first-level entry is one Dev item.
pub fn dev_roots() -> Vec<PathBuf> {
    let Some(h) = dirs::home_dir() else { return Vec::new() };
    let mut roots: Vec<PathBuf> = [".gradle/caches", ".m2/repository", ".cargo/registry/cache", ".nuget/packages", "go/pkg/mod/cache"].iter().map(|d| h.join(d)).collect();
    if cfg!(target_os = "macos") {
        for d in ["DerivedData", "iOS DeviceSupport", "watchOS DeviceSupport", "macOS DeviceSupport"] {
            roots.push(h.join("Library/Developer/Xcode").join(d));
        }
        roots.push(h.join("Library/Developer/CoreSimulator/Caches"));
    }
    if cfg!(windows) {
        roots.extend(dirs::cache_dir().map(|l| l.join("npm-cache")));
        roots.extend(dirs::cache_dir().map(|l| l.join("pip").join("Cache")));
    }
    roots
}

/// Where Finder / iTunes keep iPhone and iPad backups; each folder inside is one device's backup.
pub fn backup_roots() -> Vec<PathBuf> {
    let Some(h) = dirs::home_dir() else { return Vec::new() };
    if cfg!(target_os = "macos") {
        vec![h.join("Library/Application Support/MobileSync/Backup")]
    } else if cfg!(windows) {
        // iTunes from apple.com, and from the Microsoft Store.
        vec![h.join("AppData/Roaming/Apple Computer/MobileSync/Backup"), h.join("Apple/MobileSync/Backup")]
    } else {
        Vec::new()
    }
}

/// "iPhone of Ayşe · 2026-03-01" from a backup's Info.plist (an XML plist).
fn backup_name(dir: &Path) -> Option<String> {
    let text = fs::read_to_string(dir.join("Info.plist")).ok()?;
    // The value is the element right after the key: <string>…</string> or <date>…</date>.
    let value = |key: &str| {
        let tag = format!("<key>{key}</key>");
        let rest = text[text.find(&tag)? + tag.len()..].trim_start();
        let body = &rest[rest.find('>')? + 1..];
        Some(body[..body.find('<')?].to_string())
    };
    let name = value("Device Name")?;
    Some(match value("Last Backup Date") {
        Some(date) => format!("{name} · {}", date.get(..10).unwrap_or(&date)),
        None => name,
    })
}

/// Total size of the files in a folder tree (symlinks not followed).
pub fn dir_size(path: &Path) -> u64 {
    WalkDir::new(path).into_iter().flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum()
}

/// The size of a rebuildable build folder (a project's node_modules, a Rust target with its CACHEDIR.TAG) whose
/// project has not changed for [`STALE_PROJECT`]; None for anything else.
fn stale_build(dir: &Path, now: SystemTime) -> Option<u64> {
    let project = dir.parent()?;
    let build = match dir.file_name()?.to_str()? {
        "node_modules" => project.join("package.json").is_file(),
        "target" => project.join("Cargo.toml").is_file() && dir.join("CACHEDIR.TAG").is_file(),
        _ => false,
    };
    if !build {
        return None;
    }
    // The project's files two levels deep, and git's index, which any git command in it touches.
    let newest = WalkDir::new(project)
        .min_depth(1)
        .max_depth(2)
        .into_iter()
        .filter_entry(|e| !matches!(e.file_name().to_str(), Some("node_modules" | "target" | ".git")))
        .flatten()
        .filter_map(|e| e.metadata().ok())
        .chain(fs::metadata(project.join(".git/index")))
        .filter_map(|m| m.modified().ok())
        .max()?;
    (now.duration_since(newest).unwrap_or_default() > STALE_PROJECT).then(|| dir_size(dir))
}

fn is_screenshot(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_lowercase();
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let in_folder = path.parent().and_then(|p| p.file_name()).is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("screenshots"));
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "heic") && (in_folder || SCREENSHOT_NAMES.iter().any(|s| name.starts_with(s)))
}

fn is_photo(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "jpg" | "jpeg" | "png")
}

/// 64-bit difference hash: each bit says whether a pixel of a 9×8 grey thumbnail is darker than its right neighbour.
/// None for what cannot be decoded, and for flat pictures (all bits the same), which would all look alike.
fn photo_hash(path: &Path) -> Option<u64> {
    let img = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.decode().ok()?;
    let small = img.thumbnail_exact(9, 8).to_luma8();
    let mut hash = 0u64;
    for y in 0..8 {
        for x in 0..8 {
            hash = hash << 1 | (small.get_pixel(x, y)[0] < small.get_pixel(x + 1, y)[0]) as u64;
        }
    }
    (hash != 0 && hash != u64::MAX).then_some(hash)
}

/// Groups of photos that look alike, biggest (best) first in each group, so the one kept is the best copy.
fn similar_photos(mut photos: Vec<(PathBuf, u64)>) -> Vec<Vec<(PathBuf, u64)>> {
    photos.sort();
    photos.truncate(PHOTO_LIMIT);
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).min(4);
    let chunk = photos.len().div_ceil(threads).max(1);
    let hashes: Vec<Option<u64>> = std::thread::scope(|s| {
        let jobs: Vec<_> = photos.chunks(chunk).map(|c| s.spawn(move || c.iter().map(|(p, _)| photo_hash(p)).collect::<Vec<_>>())).collect();
        jobs.into_iter().flat_map(|j| j.join().unwrap_or_default()).collect()
    });
    // Union-find over every pair close enough.
    let mut parent: Vec<usize> = (0..photos.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    for i in 0..photos.len() {
        let Some(a) = hashes[i] else { continue };
        for (j, b) in hashes.iter().enumerate().skip(i + 1) {
            if b.is_some_and(|b| (a ^ b).count_ones() <= SIMILAR_BITS) {
                let (ri, rj) = (root(&mut parent, i), root(&mut parent, j));
                parent[rj] = ri;
            }
        }
    }
    let mut groups: HashMap<usize, Vec<(PathBuf, u64)>> = HashMap::new();
    for (i, photo) in photos.into_iter().enumerate() {
        groups.entry(root(&mut parent, i)).or_default().push(photo);
    }
    let mut groups: Vec<_> = groups.into_values().filter(|g| g.len() > 1).collect();
    groups.iter_mut().for_each(|g| g.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0))));
    groups.sort();
    groups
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
    /// See [`dev_roots`] and [`backup_roots`]: listed like junk folders, under their own category.
    pub dev: Vec<PathBuf>,
    pub backups: Vec<PathBuf>,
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
            dev: dev_roots(),
            backups: backup_roots(),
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
    let mut junk_dirs: HashMap<PathBuf, (Category, u64)> = HashMap::new(); // junk, dev and backup folders
    let mut photos: Vec<(PathBuf, u64)> = Vec::new(); // candidates for similar photos
    let mut repos: HashSet<PathBuf> = HashSet::new();
    let mut read_only: HashSet<PathBuf> = HashSet::new(); // folders this user may not write to right now
    let mut locked: HashSet<PathBuf> = HashSet::new(); // the same and not ours: their content cannot be deleted at all
    let mut stuck: HashSet<PathBuf> = HashSet::new(); // junk items with such a folder inside
    let mut last_report = Instant::now();
    let mounted = mounted_images();
    let desktop = dirs::desktop_dir();
    #[cfg(unix)]
    let mut inodes: HashSet<(u64, u64)> = HashSet::new(); // files with more than one name (hard links) seen so far
    // The whole trash is one item; caches are one item per app folder, and so are dev caches and phone backups.
    let junk_key = |path: &Path| {
        let roots = places.junk.iter().map(|r| (r, Category::Junk))
            .chain(places.dev.iter().map(|r| (r, Category::Dev)))
            .chain(places.backups.iter().map(|r| (r, Category::Backup)));
        let (jroot, cat, rel) = roots.into_iter().find_map(|(j, c)| Some((j, c, path.strip_prefix(j).ok()?)))?;
        // A Chromium cache folder is one item, not one per data file in it.
        if places.trash.as_ref() == Some(jroot) || jroot.file_name().is_some_and(|n| APP_CACHE_DIRS.contains(&n.to_str().unwrap_or(""))) {
            Some((jroot.clone(), cat))
        } else {
            Some((jroot.join(rel.components().next()?), cat))
        }
    };
    let in_user = |path: &Path| places.user.iter().any(|u| path.starts_with(u) && path != u);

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
        let mut walk = WalkDir::new(root)
            .into_iter()
            .filter_entry(|e| !SKIP_DIRS.contains(&e.file_name().to_str().unwrap_or("")) && !is_system_cache(e.path()));
        while let Some(entry) = walk.next() {
            let Ok(entry) = entry else { continue };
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
                if let Some((key, _)) = junk_key(entry.path()) {
                    junk_dirs.remove(&key);
                    stuck.insert(key);
                }
                continue;
            }
            // The user's own things: not app data, not inside a hidden folder or a macOS package.
            let rel = entry.path().strip_prefix(root).unwrap_or(entry.path());
            let own = !rel.parent().is_some_and(|p| p.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')))
                && !places.app_data.iter().any(|a| entry.path().starts_with(a))
                && !(cfg!(target_os = "macos") && in_package(rel));
            let empty = |item_path: &Path| Item { path: item_path.to_path_buf(), size: 0, category: Category::Empty, group: 0, selected: false };
            if entry.file_type().is_dir() {
                if own && let Some(size) = stale_build(entry.path(), now) {
                    flagged.push(Item { path: entry.path().to_path_buf(), size, category: Category::Dev, group: 0, selected: true });
                    walk.skip_current_dir();
                    continue;
                }
                // Deleting anything inside breaks the project, and they are huge to walk.
                if entry.file_name() == "node_modules" {
                    walk.skip_current_dir();
                    continue;
                }
                if own && in_user(entry.path()) && fs::read_dir(entry.path()).is_ok_and(|mut d| d.next().is_none()) {
                    flagged.push(empty(entry.path()));
                }
            } else if entry.file_type().is_symlink() && own && in_user(entry.path()) && fs::metadata(entry.path()).is_err() {
                flagged.push(empty(entry.path())); // a link to something that is gone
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
            if let Some((key, cat)) = junk_key(&path) {
                if !stuck.contains(&key) {
                    junk_dirs.entry(key).or_insert((cat, 0)).1 += size;
                }
                continue;
            }
            // Files cannot leave a read-only folder, and it is usually read-only on purpose: Go's module cache
            // (~/go/pkg/mod) and the like break when files go missing. Whole caches are junk roots, handled above.
            if path.parent().is_some_and(|p| read_only.contains(p)) {
                continue;
            }
            let modified = meta.modified().unwrap_or(now);
            let age = now.duration_since(modified).unwrap_or_default();
            let old = age > OLD_DOWNLOAD;
            let rel = path.strip_prefix(root).unwrap_or(&path);
            let in_repo = path.ancestors().any(|a| repos.contains(a));
            let packaged = cfg!(target_os = "macos") && in_package(rel);
            let class = if is_junk(&path, &places.app_data) {
                Some((Category::Junk, true))
            } else if !in_repo && !packaged && is_installer(&path, &places.app_data, &mounted) {
                // Elsewhere it may be kept on purpose (a virtual machine's .iso, an archive of releases).
                let ticked = places.downloads.iter().chain(&desktop).any(|d| path.starts_with(d));
                Some((Category::Installer, ticked))
            } else if own && age > OLD_SCREENSHOT && in_user(&path) && is_screenshot(&path) {
                Some((Category::Screenshot, false))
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
            if (PHOTO_MIN..=PHOTO_MAX).contains(&size) && !hidden && !packaged && in_user(&path) && is_photo(&path) {
                photos.push((path.clone(), size));
            }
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
    // Similar photos, leaving out exact copies (those are duplicates), numbered after the duplicate groups.
    let dup_paths: HashSet<PathBuf> = dup_items.iter().map(|i| i.path.clone()).collect();
    photos.retain(|(p, _)| !dup_paths.contains(p));
    let first = dup_items.last().map_or(0, |i| i.group);
    for (i, group) in similar_photos(photos).into_iter().enumerate() {
        for (path, size) in group {
            dup_items.push(Item { path, size, category: Category::Similar, group: first + i + 1, selected: false });
        }
    }
    // A duplicate or similar photo is listed only there.
    let grouped: HashSet<&PathBuf> = dup_items.iter().map(|i| &i.path).collect();
    flagged.retain(|i| !grouped.contains(&i.path));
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
fn snapshot(junk_dirs: &HashMap<PathBuf, (Category, u64)>, flagged: &[Item]) -> Vec<Item> {
    let mut junk: Vec<Item> = junk_dirs
        .iter()
        .map(|(path, &(category, size))| Item {
            path: path.clone(),
            size,
            category,
            group: 0,
            // A phone backup may be the only one: the user picks.
            selected: category != Category::Backup,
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
            dev: vec![],
            backups: vec![],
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
    fn finds_dev_files_backups_screenshots_empty_folders_and_similar_photos() {
        use std::time::{Duration, SystemTime};
        let dir = std::env::temp_dir().join(format!("deskmonk-new-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for d in ["user/old-app/node_modules/x", "user/new-app/node_modules/x", "user/crate/target/debug", "user/.hidden/proj/node_modules", "user/empty", "devcache/gradle-x", "backups/abc123"] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        let long_ago = SystemTime::now() - Duration::from_secs(200 * 24 * 3600);
        let write = |name: &str, body: &[u8], old: bool| {
            fs::write(dir.join(name), body).unwrap();
            if old {
                fs::File::options().write(true).open(dir.join(name)).unwrap().set_modified(long_ago).unwrap();
            }
        };
        write("user/old-app/package.json", b"{}", true);
        write("user/old-app/index.js", b"x", true);
        write("user/old-app/node_modules/x/big", &[1; 1000], false);
        write("user/new-app/package.json", b"{}", false);
        write("user/new-app/node_modules/x/big", &[1; 1000], false);
        write("user/.hidden/proj/package.json", b"{}", true);
        write("user/crate/Cargo.toml", b"", true);
        write("user/crate/target/CACHEDIR.TAG", b"tag", false);
        write("user/crate/target/debug/bin", &[1; 500], false);
        write("devcache/gradle-x/f", &[1; 10], false);
        write("backups/abc123/Info.plist", b"<plist><dict><key>Device Name</key>\n<string>Test iPhone</string><key>Last Backup Date</key><date>2026-03-01T10:00:00Z</date></dict></plist>", false);
        write("user/Screenshot 2026-01-01 at 10.00.png", b"x", true);
        write("user/Screenshot today.png", b"x", false);
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("user/gone"), dir.join("user/link")).unwrap();
        // Two photos with the same picture under different noise, and a different picture; the noise keeps them over PHOTO_MIN.
        let photo = |name: &str, seed: u32, flip: bool| {
            let mut n = seed;
            let img = image::RgbImage::from_fn(256, 256, |x, y| {
                n = n.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let base = if flip { 255 - x } else { x } as i32 + (y as i32 / 64) * 20;
                let v = (base.min(255) + (n >> 16) as i32 % 9 - 4).clamp(0, 255) as u8;
                image::Rgb([v, (n >> 8) as u8, v])
            });
            img.save(dir.join(name)).unwrap();
        };
        photo("user/p1.png", 1, false);
        photo("user/p2.png", 2, false);
        photo("user/p3.png", 3, true);

        let places = Places { trash: None, downloads: None, junk: vec![], dev: vec![dir.join("devcache")], backups: vec![dir.join("backups")], user: vec![dir.join("user")], app_data: vec![] };
        let items = scan(&[&dir], &places, &AtomicUsize::new(0), |_, _| {});
        let rel = |c: Category| {
            let mut v: Vec<(String, u64, bool)> = items.iter().filter(|i| i.category == c).map(|i| (i.path.strip_prefix(&dir).unwrap().to_string_lossy().replace('\\', "/"), i.size, i.selected)).collect();
            v.sort();
            v
        };
        let backup_name = items.iter().find(|i| i.category == Category::Backup).map(Item::name);
        let similar = rel(Category::Similar);
        let (dev, backups, shots, empty) = (rel(Category::Dev), rel(Category::Backup), rel(Category::Screenshot), rel(Category::Empty));
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(dev, [("devcache/gradle-x".into(), 10, true), ("user/crate/target".into(), 503, true), ("user/old-app/node_modules".into(), 1000, true)], "not a fresh or hidden project");
        assert_eq!(backups.len(), 1);
        assert!(!backups[0].2, "a phone backup is never ticked by itself");
        assert_eq!(backup_name.as_deref(), Some("Test iPhone · 2026-03-01"));
        assert_eq!(shots, [("user/Screenshot 2026-01-01 at 10.00.png".into(), 1, false)]);
        let mut want_empty = vec!["user/empty".to_string()];
        if cfg!(unix) {
            want_empty.push("user/link".into());
        }
        assert_eq!(empty.iter().map(|e| e.0.clone()).collect::<Vec<_>>(), want_empty);
        assert_eq!(similar.iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["user/p1.png", "user/p2.png"], "{similar:?}");
        assert!(similar.iter().all(|s| !s.2), "similar photos are never ticked by themselves");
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
        let places = Places { trash: None, downloads: Some(dir.join("dl")), junk: vec![], dev: vec![], backups: vec![], user: vec![], app_data: vec![dir.join("lib")] };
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
        let places = Places { trash: None, downloads: None, junk: vec![], dev: vec![], backups: vec![], user: vec![dir.clone()], app_data: vec![] };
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
        let places = Places { trash: None, downloads: None, junk: vec![], dev: vec![], backups: vec![], user: vec![], app_data: vec![] };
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
        let places = Places { trash: None, downloads: None, junk: vec![etc.into()], dev: vec![], backups: vec![], user: vec![], app_data: vec![] };
        let items = scan(&[etc], &places, &AtomicUsize::new(0), |_, _| {});
        assert!(items.is_empty());
    }
}
