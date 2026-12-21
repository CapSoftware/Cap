//! The icons of the meeting apps installed on this computer (Zoom, Teams,
//! WhatsApp...), read from the system at runtime: Cap ships no third-party
//! logos. Each app is looked up once, off the main thread, and kept for the
//! window's life. An app that is not installed (or has no icon) is remembered
//! as missing, and the row shows a plain meeting glyph instead.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    sync::Arc,
};

use cap_meetings::apps::AppInfo;
use gpui::RenderImage;

/// Pixels per side: a 32 pt icon on a 2x display.
pub const ICON_PX: u32 = 64;

#[derive(Default)]
pub struct AppIcons {
    ready: HashMap<&'static str, Option<Arc<RenderImage>>>,
    loading: HashSet<&'static str>,
    wanted: RefCell<Vec<&'static AppInfo>>,
}

pub enum Icon {
    Image(Arc<RenderImage>),
    /// Draws nothing, but keeps its slot's size so rows don't shift when
    /// the icon arrives.
    Pending,
    Missing,
}

impl AppIcons {
    pub fn get(&self, app: &'static AppInfo) -> Icon {
        match self.ready.get(app.id) {
            Some(Some(image)) => Icon::Image(image.clone()),
            Some(None) => Icon::Missing,
            None => {
                if !self.loading.contains(app.id) {
                    self.wanted.borrow_mut().push(app);
                }
                Icon::Pending
            }
        }
    }

    pub fn take_wanted(&mut self) -> Vec<&'static AppInfo> {
        let mut wanted = std::mem::take(self.wanted.get_mut());
        wanted.sort_by_key(|a| a.id);
        wanted.dedup_by_key(|a| a.id);
        wanted.retain(|a| !self.ready.contains_key(a.id) && self.loading.insert(a.id));
        wanted
    }

    pub fn insert(&mut self, app: &'static AppInfo, image: Option<Arc<RenderImage>>) {
        self.loading.remove(app.id);
        self.ready.insert(app.id, image);
    }
}

/// Reads the installed app's icon at `size` x `size` pixels. Blocking: call
/// it on a background thread.
pub fn lookup(app: &AppInfo, size: u32) -> Option<image::RgbaImage> {
    platform::lookup(app, size)
}

pub fn lookup_many<'a>(
    apps: &[&'a AppInfo],
    size: u32,
) -> Vec<(&'a AppInfo, Option<image::RgbaImage>)> {
    if let [app] = apps {
        return vec![(*app, lookup(app, size))];
    }
    platform::lookup_many(apps, size)
}

#[cfg(target_os = "macos")]
mod platform {
    use cap_meetings::apps::AppInfo;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    /// NSWorkspace finds the app by bundle id (any of the ids the app ships
    /// under); the icon is drawn into a bitmap this thread owns, which AppKit
    /// allows off the main thread.
    pub fn lookup(app: &AppInfo, size: u32) -> Option<image::RgbaImage> {
        app.macos_ids
            .iter()
            .filter(|id| !id.contains('*'))
            .find_map(|id| icon_for_bundle(id, size))
    }

    pub fn lookup_many<'a>(
        apps: &[&'a AppInfo],
        size: u32,
    ) -> Vec<(&'a AppInfo, Option<image::RgbaImage>)> {
        apps.iter().map(|&app| (app, lookup(app, size))).collect()
    }

    fn icon_for_bundle(bundle_id: &str, size: u32) -> Option<image::RgbaImage> {
        objc2::rc::autoreleasepool(|_| unsafe {
            let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
            if workspace.is_null() {
                return None;
            }
            let bundle = NSString::from_str(bundle_id);
            let url: *mut AnyObject =
                msg_send![workspace, URLForApplicationWithBundleIdentifier: &*bundle];
            if url.is_null() {
                return None;
            }
            let path: *mut AnyObject = msg_send![url, path];
            if path.is_null() {
                return None;
            }
            let icon: *mut AnyObject = msg_send![workspace, iconForFile: path];
            if icon.is_null() {
                return None;
            }
            let side = size as isize;
            let rep: *mut AnyObject = msg_send![class!(NSBitmapImageRep), alloc];
            let color_space = NSString::from_str("NSDeviceRGBColorSpace");
            let null_planes: *mut *mut u8 = std::ptr::null_mut();
            let rep: *mut AnyObject = msg_send![
                rep,
                initWithBitmapDataPlanes: null_planes,
                pixelsWide: side,
                pixelsHigh: side,
                bitsPerSample: 8isize,
                samplesPerPixel: 4isize,
                hasAlpha: true,
                isPlanar: false,
                colorSpaceName: &*color_space,
                bytesPerRow: side * 4,
                bitsPerPixel: 32isize
            ];
            let rep: Retained<AnyObject> = Retained::from_raw(rep)?;
            let context: *mut AnyObject = msg_send![
                class!(NSGraphicsContext),
                graphicsContextWithBitmapImageRep: &*rep
            ];
            if context.is_null() {
                return None;
            }
            let _: () = msg_send![class!(NSGraphicsContext), saveGraphicsState];
            let _: () = msg_send![class!(NSGraphicsContext), setCurrentContext: context];
            let zero = NSRect::new(NSPoint::new(0., 0.), NSSize::new(0., 0.));
            let side_f = size as f64;
            let _: () = msg_send![
                icon,
                drawInRect: NSRect::new(NSPoint::new(0., 0.), NSSize::new(side_f, side_f)),
                fromRect: zero,
                operation: 2usize,
                fraction: 1.0f64
            ];
            let _: () = msg_send![context, flushGraphics];
            let _: () = msg_send![class!(NSGraphicsContext), restoreGraphicsState];
            let data: *const u8 = msg_send![&*rep, bitmapData];
            if data.is_null() {
                return None;
            }
            let len = (size * size * 4) as usize;
            let mut pixels = std::slice::from_raw_parts(data, len).to_vec();
            super::unpremultiply(&mut pixels);
            image::RgbaImage::from_raw(size, size, pixels)
        })
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use cap_meetings::apps::AppInfo;

    pub fn lookup(app: &AppInfo, size: u32) -> Option<image::RgbaImage> {
        let dirs = super::freedesktop::Dirs::from_env();
        let path = super::freedesktop::icon_path(&dirs, app.linux_names, app.name, size)?;
        super::freedesktop::load(&path, size)
    }

    pub fn lookup_many<'a>(
        apps: &[&'a AppInfo],
        size: u32,
    ) -> Vec<(&'a AppInfo, Option<image::RgbaImage>)> {
        if apps.is_empty() {
            return Vec::new();
        }
        let dirs = super::freedesktop::Dirs::from_env();
        let queries: Vec<_> = apps.iter().map(|app| (app.linux_names, app.name)).collect();
        let paths = super::freedesktop::cached_batch_icon_paths(&dirs, &queries, size);
        apps.iter()
            .copied()
            .zip(paths)
            .map(|(app, path)| {
                (
                    app,
                    path.and_then(|path| super::freedesktop::load(&path, size)),
                )
            })
            .collect()
    }
}

/// Windows: not read yet, so meetings show the meeting glyph there.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod platform {
    use cap_meetings::apps::AppInfo;

    pub fn lookup(_app: &AppInfo, _size: u32) -> Option<image::RgbaImage> {
        None
    }

    pub fn lookup_many<'a>(
        apps: &[&'a AppInfo],
        _size: u32,
    ) -> Vec<(&'a AppInfo, Option<image::RgbaImage>)> {
        apps.iter().map(|&app| (app, None)).collect()
    }
}

/// AppKit hands back premultiplied pixels; `image` and the GPU atlas want
/// straight alpha.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn unpremultiply(pixels: &mut [u8]) {
    for px in pixels.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a != 0 && a != 255 {
            for c in &mut px[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
}

/// The freedesktop way: the app's `.desktop` entry names an icon, found in
/// the icon theme folders. Plain file reads, so it is tested on every OS.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) mod freedesktop {
    use std::{
        collections::{HashMap, HashSet},
        io::Read,
        path::{Path, PathBuf},
        sync::{Arc, Mutex, OnceLock},
    };

    pub struct Dirs {
        /// `.../share` roots, most specific first.
        pub data: Vec<PathBuf>,
    }

    impl Dirs {
        pub fn from_env() -> Self {
            let mut data = Vec::new();
            let home = std::env::var_os("HOME").map(PathBuf::from);
            match std::env::var_os("XDG_DATA_HOME") {
                Some(dir) if !dir.is_empty() => data.push(PathBuf::from(dir)),
                _ => {
                    if let Some(home) = &home {
                        data.push(home.join(".local/share"));
                    }
                }
            }
            if let Some(home) = &home {
                data.push(home.join(".local/share/flatpak/exports/share"));
            }
            data.push(PathBuf::from("/var/lib/flatpak/exports/share"));
            data.push(PathBuf::from("/var/lib/snapd/desktop"));
            let system = std::env::var("XDG_DATA_DIRS")
                .ok()
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
            data.extend(
                system
                    .split(':')
                    .filter(|d| !d.is_empty())
                    .map(PathBuf::from),
            );
            Self { data }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct FsStamp {
        len: u64,
        #[cfg(unix)]
        mtime: i64,
        #[cfg(unix)]
        mtime_nsec: i64,
        #[cfg(unix)]
        ctime: i64,
        #[cfg(unix)]
        ctime_nsec: i64,
        #[cfg(unix)]
        ino: u64,
        #[cfg(unix)]
        dev: u64,
        #[cfg(unix)]
        nlink: u64,
        #[cfg(not(unix))]
        modified: Option<std::time::SystemTime>,
    }

    impl FsStamp {
        fn of(path: &Path) -> Option<Self> {
            std::fs::metadata(path).ok().map(Self::from_metadata)
        }

        fn from_metadata(meta: std::fs::Metadata) -> Self {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                Self {
                    len: meta.len(),
                    mtime: meta.mtime(),
                    mtime_nsec: meta.mtime_nsec(),
                    ctime: meta.ctime(),
                    ctime_nsec: meta.ctime_nsec(),
                    ino: meta.ino(),
                    dev: meta.dev(),
                    nlink: meta.nlink(),
                }
            }
            #[cfg(not(unix))]
            {
                Self {
                    len: meta.len(),
                    modified: meta.modified().ok(),
                }
            }
        }
    }

    #[derive(Clone)]
    struct StoredEntry {
        icon: String,
        exec: Option<String>,
        name: Option<String>,
    }

    struct DesktopFile {
        path: PathBuf,
        stamp: Option<FsStamp>,
        entry: Option<StoredEntry>,
    }

    pub struct DesktopIndex {
        /// Positions in `files`; the first file with a key wins.
        by_id: HashMap<String, usize>,
        by_name: HashMap<String, usize>,
        files: Vec<DesktopFile>,
        /// No read failed in a way the next try may not.
        pub(super) complete: bool,
    }

    /// Every `.desktop` file in search order, and whether each folder could
    /// be listed; one that could not keeps the files `previous` found there.
    /// Comparing the names, not the folder's timestamp, catches a file added
    /// within one tick of the file system's clock.
    fn desktop_paths(dirs: &Dirs, previous: Option<&DesktopIndex>) -> (Vec<PathBuf>, bool) {
        let mut paths = Vec::new();
        let mut complete = true;
        let mut seen_dirs = HashSet::new();
        for root in &dirs.data {
            let app_dir = root.join("applications");
            if seen_dirs.contains(&app_dir) {
                continue;
            }
            let start = paths.len();
            let mut listed = true;
            match std::fs::read_dir(&app_dir) {
                Ok(entries) => {
                    for entry in entries {
                        match entry {
                            Ok(entry) => {
                                let path = entry.path();
                                if path.extension().is_some_and(|e| e == "desktop") {
                                    paths.push(path);
                                }
                            }
                            Err(_) => listed = false,
                        }
                    }
                }
                Err(error) => listed = !may_succeed_later(&error),
            }
            if !listed {
                complete = false;
                let found: HashSet<PathBuf> = paths[start..].iter().cloned().collect();
                paths.extend(
                    previous
                        .iter()
                        .flat_map(|index| &index.files)
                        .map(|file| &file.path)
                        .filter(|path| path.parent() == Some(&app_dir) && !found.contains(*path))
                        .cloned(),
                );
            }
            paths[start..].sort();
            seen_dirs.insert(app_dir);
        }
        (paths, complete)
    }

    /// Missing, forbidden or malformed files stay that way until they change,
    /// which their stamp shows. Anything else may be a passing I/O error.
    pub(super) fn may_succeed_later(error: &std::io::Error) -> bool {
        use std::io::ErrorKind;
        !matches!(
            error.kind(),
            ErrorKind::NotFound
                | ErrorKind::PermissionDenied
                | ErrorKind::InvalidData
                | ErrorKind::NotADirectory
                | ErrorKind::IsADirectory
        )
    }

    impl DesktopIndex {
        pub fn build(dirs: &Dirs) -> Self {
            let (paths, complete) = desktop_paths(dirs, None);
            Self::from_paths(paths, complete, None)
        }

        /// A file that cannot be read for now keeps its entry from `previous`.
        fn from_paths(paths: Vec<PathBuf>, mut complete: bool, previous: Option<&Self>) -> Self {
            let mut by_id = HashMap::new();
            let mut by_name = HashMap::new();
            let mut files = Vec::with_capacity(paths.len());
            let mut text = String::with_capacity(4096);
            let mut key_buf = String::with_capacity(64);

            for path in paths {
                let mut stamp = None;
                text.clear();
                let read = std::fs::File::open(&path).and_then(|mut file| {
                    stamp = file.metadata().ok().map(FsStamp::from_metadata);
                    file.read_to_string(&mut text)
                });
                let entry = match read {
                    Ok(_) => StoredEntry::parse(&text),
                    Err(error) if may_succeed_later(&error) => {
                        complete = false;
                        previous
                            .and_then(|index| index.files.iter().find(|file| file.path == path))
                            .and_then(|file| file.entry.clone())
                    }
                    Err(_) => None,
                };
                if let Some(entry) = &entry {
                    let rank = files.len();
                    let stem = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default();
                    insert_key(&mut by_id, stem, rank, &mut key_buf);
                    if let Some(exec) = &entry.exec {
                        insert_key(&mut by_id, exec, rank, &mut key_buf);
                    }
                    if let Some(name) = &entry.name {
                        insert_key(&mut by_name, name, rank, &mut key_buf);
                    }
                }
                let stamp = stamp.or_else(|| FsStamp::of(&path));
                files.push(DesktopFile { path, stamp, entry });
            }

            Self {
                by_id,
                by_name,
                files,
                complete,
            }
        }

        fn desktop_icon_rank(&self, names: &[&str], display: &str) -> Option<usize> {
            let mut key_buf = String::new();
            let mut best_id: Option<usize> = None;
            for name in names {
                if let Some(rank) = lookup_key(&self.by_id, name, &mut key_buf) {
                    best_id = Some(best_id.map_or(rank, |best| best.min(rank)));
                }
            }
            if best_id.is_some() {
                return best_id;
            }
            lookup_key(&self.by_name, display, &mut key_buf)
        }

        fn is_current(&self, paths: &[PathBuf]) -> bool {
            self.complete
                && self.files.len() == paths.len()
                && self
                    .files
                    .iter()
                    .zip(paths)
                    .all(|(file, path)| file.path == *path && FsStamp::of(path) == file.stamp)
        }

        pub fn desktop_icon(&self, names: &[&str], display: &str) -> Option<&str> {
            let rank = self.desktop_icon_rank(names, display)?;
            let entry = self.files.get(rank)?.entry.as_ref()?;
            Some(&entry.icon)
        }

        pub fn icon_path(
            &self,
            dirs: &Dirs,
            names: &[&str],
            display: &str,
            size: u32,
        ) -> Option<PathBuf> {
            let icon = self.desktop_icon(names, display)?;
            resolve_icon(dirs, icon, size)
        }
    }

    struct CachedIndex {
        roots: Vec<PathBuf>,
        index: Arc<DesktopIndex>,
    }

    #[derive(Default)]
    pub struct DesktopIndexCache {
        inner: Mutex<Option<CachedIndex>>,
    }

    impl DesktopIndexCache {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn get_or_build(&self, dirs: &Dirs) -> Arc<DesktopIndex> {
            let cached = self.inner.lock().ok().and_then(|guard| {
                let cached = guard.as_ref()?;
                (cached.roots == dirs.data).then(|| Arc::clone(&cached.index))
            });
            let (paths, listed) = desktop_paths(dirs, cached.as_deref());
            if let Some(index) = &cached
                && listed
                && index.is_current(&paths)
            {
                return Arc::clone(index);
            }
            let index = Arc::new(DesktopIndex::from_paths(paths, listed, cached.as_deref()));
            if let Ok(mut guard) = self.inner.lock() {
                *guard = Some(CachedIndex {
                    roots: dirs.data.clone(),
                    index: Arc::clone(&index),
                });
            }
            index
        }

        pub fn icon_path(
            &self,
            dirs: &Dirs,
            names: &[&str],
            display: &str,
            size: u32,
        ) -> Option<PathBuf> {
            let index = self.get_or_build(dirs);
            index.icon_path(dirs, names, display, size)
        }

        pub fn batch_icon_paths<'a>(
            &self,
            dirs: &Dirs,
            queries: &[(&'a [&'a str], &'a str)],
            size: u32,
        ) -> Vec<Option<PathBuf>> {
            if queries.is_empty() {
                return Vec::new();
            }
            let index = self.get_or_build(dirs);
            queries
                .iter()
                .map(|&(names, display)| index.icon_path(dirs, names, display, size))
                .collect()
        }
    }

    fn desktop_index_cache() -> &'static DesktopIndexCache {
        static CACHE: OnceLock<DesktopIndexCache> = OnceLock::new();
        CACHE.get_or_init(DesktopIndexCache::new)
    }

    pub fn cached_icon_path(
        dirs: &Dirs,
        names: &[&str],
        display: &str,
        size: u32,
    ) -> Option<PathBuf> {
        desktop_index_cache().icon_path(dirs, names, display, size)
    }

    pub fn cached_batch_icon_paths<'a>(
        dirs: &Dirs,
        queries: &[(&'a [&'a str], &'a str)],
        size: u32,
    ) -> Vec<Option<PathBuf>> {
        desktop_index_cache().batch_icon_paths(dirs, queries, size)
    }

    /// The icon file for the first installed `.desktop` entry that matches
    /// one of the app's Linux names (file name or `Exec` binary), or failing
    /// that its display name.
    pub fn icon_path(dirs: &Dirs, names: &[&str], display: &str, size: u32) -> Option<PathBuf> {
        cached_icon_path(dirs, names, display, size)
    }

    fn resolve_icon(dirs: &Dirs, icon: &str, size: u32) -> Option<PathBuf> {
        let as_path = Path::new(icon);
        if as_path.is_absolute() {
            return as_path.is_file().then(|| as_path.to_path_buf());
        }
        themed(dirs, icon, size)
    }

    fn insert_key(
        map: &mut HashMap<String, usize>,
        raw: &str,
        rank: usize,
        buf: &mut String,
    ) -> bool {
        if !raw.bytes().any(|b| b.is_ascii_uppercase()) {
            if map.contains_key(raw) {
                return false;
            }
            map.insert(raw.to_string(), rank);
            return true;
        }
        buf.clear();
        buf.push_str(raw);
        buf.make_ascii_lowercase();
        if map.contains_key(buf.as_str()) {
            return false;
        }
        map.insert(buf.clone(), rank);
        true
    }

    fn lookup_key(map: &HashMap<String, usize>, raw: &str, buf: &mut String) -> Option<usize> {
        if !raw.bytes().any(|b| b.is_ascii_uppercase()) {
            return map.get(raw).copied();
        }
        buf.clear();
        buf.push_str(raw);
        buf.make_ascii_lowercase();
        map.get(buf.as_str()).copied()
    }

    #[derive(Default)]
    struct Entry<'a> {
        name: Option<&'a str>,
        icon: Option<&'a str>,
        /// The binary's file name from `Exec`, not the whole command line.
        exec: Option<&'a str>,
    }

    impl StoredEntry {
        fn parse(text: &str) -> Option<Self> {
            let entry = Entry::parse(text);
            Some(Self {
                icon: entry.icon?.to_string(),
                exec: entry.exec.map(str::to_string),
                name: entry.name.map(str::to_string),
            })
        }
    }

    impl<'a> Entry<'a> {
        fn parse(text: &'a str) -> Self {
            let mut entry = Entry::default();
            let mut in_main = false;
            for line in text.lines() {
                let line = line.trim();
                if line.starts_with('[') {
                    in_main = line == "[Desktop Entry]";
                    continue;
                }
                if !in_main {
                    continue;
                }
                let Some((key, value)) = line.split_once('=') else {
                    continue;
                };
                let value = value.trim();
                match key.trim() {
                    "Name" if entry.name.is_none() => entry.name = Some(value),
                    "Icon" if !value.is_empty() => entry.icon = Some(value),
                    "Exec" => {
                        entry.exec = value
                            .split_whitespace()
                            .find(|w| !w.contains('='))
                            .map(|w| w.trim_matches('"'))
                            .and_then(|w| w.rsplit('/').next());
                    }
                    _ => {}
                }
            }
            entry
        }
    }

    /// `hicolor` is where apps install their own icons; pixmaps is the old
    /// fallback. The nearest size at or above `size` wins, then the biggest
    /// below it, then a scalable SVG.
    fn themed(dirs: &Dirs, icon: &str, size: u32) -> Option<PathBuf> {
        const SIZES: [u32; 9] = [16, 22, 24, 32, 48, 64, 96, 128, 256];
        let mut order: Vec<u32> = SIZES.iter().copied().filter(|s| *s >= size).collect();
        order.extend(SIZES.iter().rev().copied().filter(|s| *s < size));
        let mut roots: Vec<PathBuf> = dirs.data.iter().map(|d| d.join("icons")).collect();
        if let Some(home) = std::env::var_os("HOME") {
            roots.insert(0, PathBuf::from(home).join(".icons"));
        }
        for root in &roots {
            let theme = root.join("hicolor");
            if !theme.is_dir() {
                continue;
            }
            for s in &order {
                let png = theme.join(format!("{s}x{s}/apps/{icon}.png"));
                if png.is_file() {
                    return Some(png);
                }
            }
            let svg = theme.join(format!("scalable/apps/{icon}.svg"));
            if svg.is_file() {
                return Some(svg);
            }
        }
        for root in &dirs.data {
            let pixmaps = root.join("pixmaps");
            if !pixmaps.is_dir() {
                continue;
            }
            for ext in ["png", "svg"] {
                let path = pixmaps.join(format!("{icon}.{ext}"));
                if path.is_file() {
                    return Some(path);
                }
            }
        }
        None
    }

    /// The icon file as `size` x `size` straight-alpha pixels.
    pub fn load(path: &Path, size: u32) -> Option<image::RgbaImage> {
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
        {
            let data = std::fs::read(path).ok()?;
            let tree =
                resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default()).ok()?;
            let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size)?;
            let bounds = tree.size();
            let scale = (size as f32 / bounds.width()).min(size as f32 / bounds.height());
            let transform = resvg::tiny_skia::Transform::from_translate(
                (size as f32 - bounds.width() * scale) / 2.0,
                (size as f32 - bounds.height() * scale) / 2.0,
            )
            .pre_scale(scale, scale);
            resvg::render(&tree, transform, &mut pixmap.as_mut());
            let mut pixels = pixmap.take();
            super::unpremultiply(&mut pixels);
            return image::RgbaImage::from_raw(size, size, pixels);
        }
        let decoded = image::open(path).ok()?.into_rgba8();
        Some(if decoded.width() == size && decoded.height() == size {
            decoded
        } else {
            image::imageops::resize(&decoded, size, size, image::imageops::FilterType::Lanczos3)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str) -> &'static AppInfo {
        cap_meetings::apps::app_by_id(id).expect("known app")
    }

    #[test]
    fn an_app_is_looked_up_once_and_a_missing_icon_is_remembered() {
        let mut icons = AppIcons::default();
        let zoom = app("zoom");
        assert!(matches!(icons.get(zoom), Icon::Pending));
        assert!(matches!(icons.get(zoom), Icon::Pending));
        let wanted = icons.take_wanted();
        assert_eq!(wanted.len(), 1);
        assert_eq!(wanted[0].id, "zoom");
        icons.get(zoom);
        assert!(icons.take_wanted().is_empty(), "never twice while loading");
        icons.insert(zoom, None);
        assert!(matches!(icons.get(zoom), Icon::Missing));
        assert!(
            icons.take_wanted().is_empty(),
            "a missing app is not retried"
        );
    }

    #[test]
    fn premultiplied_pixels_come_back_straight() {
        let mut px = vec![64, 32, 0, 128, 10, 20, 30, 255, 0, 0, 0, 0];
        unpremultiply(&mut px);
        assert_eq!(px, vec![128, 64, 0, 128, 10, 20, 30, 255, 0, 0, 0, 0]);
    }

    mod freedesktop_lookup {
        use super::super::freedesktop::{
            DesktopIndex, DesktopIndexCache, Dirs, cached_batch_icon_paths, cached_icon_path,
            icon_path, load, may_succeed_later,
        };
        use std::{
            path::{Path, PathBuf},
            sync::Arc,
        };

        fn write(path: &Path, bytes: &[u8]) {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }

        fn png(path: &Path, side: u32) {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            image::RgbaImage::from_pixel(side, side, image::Rgba([10, 140, 250, 255]))
                .save(path)
                .unwrap();
        }

        fn reference_desktop_icon(dirs: &Dirs, names: &[&str], display: &str) -> Option<String> {
            let mut by_name = None;
            for root in &dirs.data {
                let Ok(entries) = std::fs::read_dir(root.join("applications")) else {
                    continue;
                };
                let mut entries: Vec<PathBuf> = entries
                    .filter_map(Result::ok)
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|e| e == "desktop"))
                    .collect();
                entries.sort();
                for path in entries {
                    let stem = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default();
                    let Ok(text) = std::fs::read_to_string(&path) else {
                        continue;
                    };
                    let mut entry_name = None;
                    let mut entry_icon = None;
                    let mut entry_exec = None;
                    let mut in_main = false;
                    for line in text.lines() {
                        let line = line.trim();
                        if line.starts_with('[') {
                            in_main = line == "[Desktop Entry]";
                            continue;
                        }
                        if !in_main {
                            continue;
                        }
                        let Some((key, value)) = line.split_once('=') else {
                            continue;
                        };
                        let value = value.trim();
                        match key.trim() {
                            "Name" if entry_name.is_none() => entry_name = Some(value.to_string()),
                            "Icon" if !value.is_empty() => entry_icon = Some(value.to_string()),
                            "Exec" => {
                                entry_exec = value
                                    .split_whitespace()
                                    .find(|w| !w.contains('='))
                                    .map(|w| w.trim_matches('"'))
                                    .and_then(|w| w.rsplit('/').next())
                                    .map(str::to_string);
                            }
                            _ => {}
                        }
                    }
                    let Some(icon) = entry_icon else {
                        continue;
                    };
                    let matches_id = names.iter().any(|n| {
                        stem.eq_ignore_ascii_case(n)
                            || entry_exec
                                .as_deref()
                                .is_some_and(|exec| exec.eq_ignore_ascii_case(n))
                    });
                    if matches_id {
                        return Some(icon);
                    }
                    if by_name.is_none()
                        && entry_name
                            .as_deref()
                            .is_some_and(|n| n.eq_ignore_ascii_case(display))
                    {
                        by_name = Some(icon);
                    }
                }
            }
            by_name
        }

        fn reference_icon_path(
            dirs: &Dirs,
            names: &[&str],
            display: &str,
            size: u32,
        ) -> Option<PathBuf> {
            let icon = reference_desktop_icon(dirs, names, display)?;
            let as_path = Path::new(&icon);
            if as_path.is_absolute() {
                return as_path.is_file().then(|| as_path.to_path_buf());
            }
            const SIZES: [u32; 9] = [16, 22, 24, 32, 48, 64, 96, 128, 256];
            let mut order: Vec<u32> = SIZES.iter().copied().filter(|s| *s >= size).collect();
            order.extend(SIZES.iter().rev().copied().filter(|s| *s < size));
            let mut roots: Vec<PathBuf> = dirs.data.iter().map(|d| d.join("icons")).collect();
            if let Some(home) = std::env::var_os("HOME") {
                roots.insert(0, PathBuf::from(home).join(".icons"));
            }
            for root in &roots {
                let theme = root.join("hicolor");
                for s in &order {
                    let png = theme.join(format!("{s}x{s}/apps/{icon}.png"));
                    if png.is_file() {
                        return Some(png);
                    }
                }
                let svg = theme.join(format!("scalable/apps/{icon}.svg"));
                if svg.is_file() {
                    return Some(svg);
                }
            }
            for root in &dirs.data {
                for ext in ["png", "svg"] {
                    let path = root.join(format!("pixmaps/{icon}.{ext}"));
                    if path.is_file() {
                        return Some(path);
                    }
                }
            }
            None
        }

        #[test]
        fn the_desktop_entry_names_a_themed_icon_and_the_nearest_size_wins() {
            let tmp = tempfile::tempdir().unwrap();
            let share = tmp.path().join("share");
            write(
                &share.join("applications/Zoom.desktop"),
                b"[Desktop Entry]\nName=Zoom Workplace\nExec=/opt/zoom/ZoomLauncher %U\nIcon=Zoom\n[Desktop Action New]\nIcon=other\n",
            );
            png(&share.join("icons/hicolor/32x32/apps/Zoom.png"), 32);
            png(&share.join("icons/hicolor/128x128/apps/Zoom.png"), 128);
            let dirs = Dirs {
                data: vec![share.clone()],
            };
            let found = icon_path(&dirs, &["zoom"], "Zoom", 64).expect("found by file name");
            assert!(found.ends_with("128x128/apps/Zoom.png"), "{found:?}");
            let image = load(&found, 64).unwrap();
            assert_eq!(image.dimensions(), (64, 64));
        }

        #[test]
        fn exec_binary_and_display_name_also_match_and_absolute_icons_work() {
            let tmp = tempfile::tempdir().unwrap();
            let share = tmp.path().join("share");
            let abs = tmp.path().join("opt/slack/icon.png");
            png(&abs, 64);
            write(
                &share.join("applications/com.slack.Slack.desktop"),
                format!(
                    "[Desktop Entry]\nName=Slack\nExec=env FOO=1 /usr/bin/slack %U\nIcon={}\n",
                    abs.display()
                )
                .as_bytes(),
            );
            write(
                &share.join("applications/whatever.desktop"),
                b"[Desktop Entry]\nName=Signal\nExec=signal-desktop\nIcon=signal\n",
            );
            png(&share.join("pixmaps/signal.png"), 48);
            let dirs = Dirs {
                data: vec![share.clone()],
            };
            assert_eq!(icon_path(&dirs, &["slack"], "Slack", 64), Some(abs));
            let signal = icon_path(&dirs, &["not-installed"], "Signal", 64).unwrap();
            assert!(signal.ends_with("pixmaps/signal.png"));
            assert_eq!(load(&signal, 64).unwrap().dimensions(), (64, 64));
        }

        #[test]
        fn a_scalable_svg_is_rendered_and_a_missing_app_finds_nothing() {
            let tmp = tempfile::tempdir().unwrap();
            let share = tmp.path().join("share");
            write(
                &share.join("applications/discord.desktop"),
                b"[Desktop Entry]\nName=Discord\nExec=Discord\nIcon=discord\n",
            );
            write(
                &share.join("icons/hicolor/scalable/apps/discord.svg"),
                br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="#5865f2"/></svg>"##,
            );
            let dirs = Dirs {
                data: vec![share.clone()],
            };
            let svg = icon_path(&dirs, &["discord"], "Discord", 64).unwrap();
            let image = load(&svg, 64).unwrap();
            assert_eq!(image.get_pixel(32, 32).0, [0x58, 0x65, 0xf2, 255]);
            assert_eq!(icon_path(&dirs, &["teams"], "Microsoft Teams", 64), None);
        }

        #[test]
        fn desktop_index_matches_linear_scan_parity_across_realistic_xdg_tree() {
            let tmp = tempfile::tempdir().unwrap();
            let user_share = tmp.path().join("user-share");
            let flatpak_share = tmp.path().join("flatpak-share");
            let missing_share = tmp.path().join("missing-share");
            let system_share = tmp.path().join("system-share");

            let abs_valid = tmp.path().join("opt/custom/abs-icon.png");
            png(&abs_valid, 64);
            let abs_missing = tmp.path().join("opt/custom/does-not-exist.png");

            for i in 0..320 {
                let root = match i % 3 {
                    0 => &system_share,
                    1 => &flatpak_share,
                    _ => &user_share,
                };
                write(
                    &root.join(format!("applications/filler-{i:03}.desktop")),
                    format!(
                        "[Desktop Entry]\nType=Application\nName=Filler App {i}\nExec=ENV_A=1 /usr/bin/filler-{i} %U\nIcon=filler-{i}\n"
                    )
                    .as_bytes(),
                );
            }

            write(
                &user_share.join("applications/00-no-icon-zoom.desktop"),
                b"[Desktop Entry]\nName=Zoom\nExec=zoom\n",
            );
            write(
                &user_share.join("applications/01-shadow-zoom.desktop"),
                b"[Desktop Entry]\nName=Zoom\nExec=FOO=1 \"/opt/zoom/us.zoom.Zoom\" %U\nIcon=zoom-user-override\n",
            );
            write(
                &system_share.join("applications/zoom.desktop"),
                b"[Desktop Entry]\nName=Zoom\nExec=/usr/bin/zoom %U\nIcon=zoom-system\n",
            );
            png(
                &user_share.join("icons/hicolor/64x64/apps/zoom-user-override.png"),
                64,
            );
            png(
                &system_share.join("icons/hicolor/64x64/apps/zoom-system.png"),
                64,
            );

            write(
                &system_share.join("applications/a-second-name-earlier.desktop"),
                b"[Desktop Entry]\nName=Teams Alpha\nExec=teams-for-linux %U\nIcon=teams-earlier\n",
            );
            write(
                &system_share.join("applications/z-first-name-later.desktop"),
                b"[Desktop Entry]\nName=Teams Beta\nExec=teams %U\nIcon=teams-later\n",
            );
            png(
                &system_share.join("icons/hicolor/128x128/apps/teams-earlier.png"),
                128,
            );
            png(
                &system_share.join("icons/hicolor/128x128/apps/teams-later.png"),
                128,
            );

            write(
                &flatpak_share.join("applications/00-name-first-webex.desktop"),
                b"[Desktop Entry]\nName=Webex\nExec=/opt/other/wrapper\nIcon=webex-by-name\n",
            );
            write(
                &system_share.join("applications/zz-exec-later-webex.desktop"),
                b"[Desktop Entry]\nName=Cisco Client\nExec=BAR=2 \"/opt/Webex/bin/CiscoCollabHost\" %U\nIcon=webex-by-exec\n",
            );
            png(
                &flatpak_share.join("icons/hicolor/48x48/apps/webex-by-name.png"),
                48,
            );
            png(
                &system_share.join("icons/hicolor/64x64/apps/webex-by-exec.png"),
                64,
            );

            write(
                &flatpak_share.join("applications/name-only-signal.desktop"),
                b"[Desktop Entry]\nName=Signal\nExec=/usr/bin/custom-wrapper\nIcon=signal-fallback\n",
            );
            png(&flatpak_share.join("pixmaps/signal-fallback.png"), 64);

            write(
                &user_share.join("applications/com.slack.Slack.desktop"),
                format!(
                    "[Desktop Entry]\nName=Slack\nExec=/usr/bin/slack %U\nIcon={}\n",
                    abs_valid.display()
                )
                .as_bytes(),
            );
            write(
                &user_share.join("applications/bluejeans.desktop"),
                format!(
                    "[Desktop Entry]\nName=BlueJeans\nExec=/usr/bin/bluejeans\nIcon={}\n",
                    abs_missing.display()
                )
                .as_bytes(),
            );
            write(
                &system_share.join("applications/bluejeans-fallback.desktop"),
                b"[Desktop Entry]\nName=BlueJeans\nExec=bluejeans\nIcon=bluejeans-valid\n",
            );
            png(
                &system_share.join("icons/hicolor/64x64/apps/bluejeans-valid.png"),
                64,
            );

            write(
                &system_share.join("applications/com.discordapp.Discord.desktop"),
                b"[Desktop Entry]\nName=Discord\nName=Ignored Second Name\nIcon=ignored-first\nIcon=discord-final\nIcon=\nExec=discord-old\nExec=QUOTED=1 \"/opt/discord/Discord\"\n[Desktop Action NewWindow]\nName=Wrong\nIcon=wrong-section\n",
            );
            write(
                &system_share.join("icons/hicolor/scalable/apps/discord-final.svg"),
                br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="#5865f2"/></svg>"##,
            );

            let dirs = Dirs {
                data: vec![
                    user_share.clone(),
                    flatpak_share.clone(),
                    missing_share,
                    system_share.clone(),
                    system_share.clone(),
                ],
            };

            let index = DesktopIndex::build(&dirs);
            let cache = DesktopIndexCache::new();

            let mut queries: Vec<(&[&str], &str)> = cap_meetings::apps::all_apps()
                .iter()
                .map(|app| (app.linux_names, app.name))
                .collect();
            queries.push((&["teams", "teams-for-linux"], "Microsoft Teams"));
            queries.push((&["zoom", "us.zoom.Zoom"], "Zoom"));
            queries.push((&["CiscoCollabHost", "webex"], "Webex"));
            queries.push((&["not-a-match"], "Signal"));
            queries.push((&["slack"], "Slack"));
            queries.push((&["bluejeans"], "BlueJeans"));
            queries.push((&["discord"], "Discord"));
            queries.push((&["nonexistent-app"], "Does Not Exist"));

            let batch_cached = cache.batch_icon_paths(&dirs, &queries, 64);
            let global_batch = cached_batch_icon_paths(&dirs, &queries, 64);
            assert_eq!(batch_cached.len(), queries.len());
            assert_eq!(global_batch.len(), queries.len());

            for (i, &(names, display)) in queries.iter().enumerate() {
                let expected = reference_icon_path(&dirs, names, display, 64);
                let from_index = index.icon_path(&dirs, names, display, 64);
                let from_cache = cache.icon_path(&dirs, names, display, 64);
                let from_global = cached_icon_path(&dirs, names, display, 64);
                let from_compat = icon_path(&dirs, names, display, 64);
                assert_eq!(from_index, expected, "DesktopIndex mismatch for {display}");
                assert_eq!(
                    from_cache, expected,
                    "DesktopIndexCache mismatch for {display}"
                );
                assert_eq!(
                    batch_cached[i], expected,
                    "batch_icon_paths mismatch for {display}"
                );
                assert_eq!(
                    global_batch[i], expected,
                    "cached_batch_icon_paths mismatch for {display}"
                );
                assert_eq!(
                    from_global, expected,
                    "cached_icon_path mismatch for {display}"
                );
                assert_eq!(from_compat, expected, "icon_path mismatch for {display}");
            }

            assert!(
                index
                    .icon_path(&dirs, &["teams", "teams-for-linux"], "Microsoft Teams", 64)
                    .unwrap()
                    .ends_with("teams-earlier.png")
            );
            assert!(
                index
                    .icon_path(&dirs, &["zoom", "us.zoom.Zoom"], "Zoom", 64)
                    .unwrap()
                    .ends_with("zoom-user-override.png")
            );
            assert!(
                index
                    .icon_path(&dirs, &["CiscoCollabHost", "webex"], "Webex", 64)
                    .unwrap()
                    .ends_with("webex-by-exec.png")
            );
            assert!(
                index
                    .icon_path(&dirs, &["bluejeans"], "BlueJeans", 64)
                    .is_none()
            );
            assert_eq!(
                index.icon_path(&dirs, &["slack"], "Slack", 64),
                Some(abs_valid)
            );
            assert!(
                index
                    .icon_path(&dirs, &["discord"], "Discord", 64)
                    .unwrap()
                    .ends_with("discord-final.svg")
            );
        }

        #[test]
        fn desktop_index_cache_reuses_index_and_invalidates_on_live_changes() {
            let tmp = tempfile::tempdir().unwrap();
            let user_share = tmp.path().join("user-share");
            let system_share = tmp.path().join("system-share");
            let dirs = Dirs {
                data: vec![user_share.clone(), system_share.clone()],
            };

            png(
                &system_share.join("icons/hicolor/64x64/apps/zoom-v1.png"),
                64,
            );
            png(
                &system_share.join("icons/hicolor/64x64/apps/zoom-v2-modified.png"),
                64,
            );
            png(
                &user_share.join("icons/hicolor/64x64/apps/zoom-user-shadow.png"),
                64,
            );
            png(
                &system_share.join("icons/hicolor/64x64/apps/slack-live.png"),
                64,
            );

            write(
                &system_share.join("applications/zoom.desktop"),
                b"[Desktop Entry]\nName=Zoom\nExec=zoom\nIcon=zoom-v1\n",
            );

            let cache = DesktopIndexCache::new();
            let idx1 = cache.get_or_build(&dirs);
            let idx2 = cache.get_or_build(&dirs);
            assert!(Arc::ptr_eq(&idx1, &idx2));
            assert!(
                cache
                    .icon_path(&dirs, &["zoom"], "Zoom", 64)
                    .unwrap()
                    .ends_with("zoom-v1.png")
            );
            assert_eq!(cache.icon_path(&dirs, &["slack"], "Slack", 64), None);

            write(
                &system_share.join("applications/slack.desktop"),
                b"[Desktop Entry]\nName=Slack\nExec=slack\nIcon=slack-live\n",
            );
            assert!(
                cache
                    .icon_path(&dirs, &["slack"], "Slack", 64)
                    .unwrap()
                    .ends_with("slack-live.png")
            );
            let idx3 = cache.get_or_build(&dirs);
            assert!(!Arc::ptr_eq(&idx1, &idx3));

            std::fs::write(
                system_share.join("applications/zoom.desktop"),
                b"[Desktop Entry]\nName=Zoom Workplace\nExec=zoom %U\nIcon=zoom-v2-modified\n",
            )
            .unwrap();
            assert!(
                cache
                    .icon_path(&dirs, &["zoom"], "Zoom", 64)
                    .unwrap()
                    .ends_with("zoom-v2-modified.png")
            );
            let idx4 = cache.get_or_build(&dirs);
            assert!(!Arc::ptr_eq(&idx3, &idx4));

            write(
                &user_share.join("applications/zoom.desktop"),
                b"[Desktop Entry]\nName=Zoom\nExec=zoom\nIcon=zoom-user-shadow\n",
            );
            assert!(
                cache
                    .icon_path(&dirs, &["zoom"], "Zoom", 64)
                    .unwrap()
                    .ends_with("zoom-user-shadow.png")
            );
            let idx5 = cache.get_or_build(&dirs);
            assert!(!Arc::ptr_eq(&idx4, &idx5));

            std::fs::remove_file(system_share.join("applications/slack.desktop")).unwrap();
            assert_eq!(cache.icon_path(&dirs, &["slack"], "Slack", 64), None);

            png(
                &user_share.join("icons/hicolor/64x64/apps/teams-added-inplace.png"),
                64,
            );
            png(
                &user_share.join("icons/hicolor/64x64/apps/zoom-outrank-inplace.png"),
                64,
            );

            write(
                &user_share.join("applications/00-dormant.desktop"),
                b"[Desktop Entry]\nName=Dormant\nExec=dormant\n",
            );
            assert_eq!(
                cache.icon_path(&dirs, &["teams"], "Microsoft Teams", 64),
                None
            );
            assert_eq!(
                cache.batch_icon_paths(&dirs, &[(&["teams"], "Microsoft Teams")], 64),
                vec![None]
            );

            std::fs::write(
                user_share.join("applications/00-dormant.desktop"),
                b"[Desktop Entry]\nName=Microsoft Teams\nExec=teams %U\nIcon=teams-added-inplace\n",
            )
            .unwrap();
            assert!(
                cache
                    .icon_path(&dirs, &["teams"], "Microsoft Teams", 64)
                    .unwrap()
                    .ends_with("teams-added-inplace.png")
            );
            assert!(
                cache.batch_icon_paths(&dirs, &[(&["teams"], "Microsoft Teams")], 64)[0]
                    .as_ref()
                    .unwrap()
                    .ends_with("teams-added-inplace.png")
            );

            std::fs::write(
                user_share.join("applications/00-dormant.desktop"),
                b"[Desktop Entry]\nName=Zoom Override\nExec=/opt/zoom/zoom %U\nIcon=zoom-outrank-inplace\n",
            )
            .unwrap();
            assert!(
                cache
                    .icon_path(&dirs, &["zoom"], "Zoom", 64)
                    .unwrap()
                    .ends_with("zoom-outrank-inplace.png")
            );
            let batch_after = cache.batch_icon_paths(
                &dirs,
                &[(&["zoom"], "Zoom"), (&["teams"], "Microsoft Teams")],
                64,
            );
            assert!(
                batch_after[0]
                    .as_ref()
                    .unwrap()
                    .ends_with("zoom-outrank-inplace.png")
            );
            assert_eq!(batch_after[1], None);
        }

        #[cfg(unix)]
        #[test]
        fn an_unreadable_entry_or_folder_keeps_only_its_own_cached_icons() {
            let tmp = tempfile::tempdir().unwrap();
            let user = tmp.path().join("user");
            let system = tmp.path().join("system");
            let dirs = Dirs {
                data: vec![user.clone(), system.clone()],
            };
            let add = |share: &Path, app: &str| {
                let entry = format!("[Desktop Entry]\nName={app}\nExec={app}\nIcon={app}\n");
                write(
                    &share.join(format!("applications/{app}.desktop")),
                    entry.as_bytes(),
                );
            };
            // Opening a link to itself fails with ELOOP, which counts as passing.
            let break_path = |path: &Path| std::os::unix::fs::symlink(path, path).unwrap();
            let found = |cache: &DesktopIndexCache| {
                let index = cache.get_or_build(&dirs);
                let known =
                    ["zoom", "slack", "teams"].map(|app| index.desktop_icon(&[app], app).is_some());
                (index.complete, known)
            };

            add(&user, "zoom");
            let cache = DesktopIndexCache::new();
            assert_eq!(found(&cache), (true, [true, false, false]));

            let zoom = user.join("applications/zoom.desktop");
            std::fs::remove_file(&zoom).unwrap();
            break_path(&zoom);
            add(&system, "slack");
            assert_eq!(found(&cache), (false, [true, true, false]));

            std::fs::remove_dir_all(user.join("applications")).unwrap();
            break_path(&user.join("applications"));
            std::fs::remove_file(system.join("applications/slack.desktop")).unwrap();
            add(&system, "teams");
            assert_eq!(found(&cache), (false, [true, false, true]));

            std::fs::remove_file(user.join("applications")).unwrap();
            assert_eq!(found(&cache), (true, [false, false, true]));

            assert!(may_succeed_later(&std::io::Error::from(
                std::io::ErrorKind::Interrupted
            )));
            assert!(!may_succeed_later(&std::io::Error::from(
                std::io::ErrorKind::NotFound
            )));
        }
    }

    /// Real installed apps on this Mac: every app the meeting detector knows
    /// that is installed gives a full-size icon with real pixels.
    #[cfg(target_os = "macos")]
    #[test]
    fn installed_mac_apps_give_real_icons_off_the_main_thread() {
        let facetime = app("facetime");
        let image = std::thread::spawn(move || lookup(facetime, ICON_PX))
            .join()
            .unwrap()
            .expect("FaceTime ships with macOS");
        assert_eq!(image.dimensions(), (ICON_PX, ICON_PX));
        let opaque = image.pixels().filter(|p| p.0[3] > 200).count();
        assert!(
            opaque > (ICON_PX * ICON_PX / 3) as usize,
            "{opaque} opaque pixels"
        );
        if let Some(dir) = std::env::var_os("CAP_AU_ICON_DUMP") {
            for app in cap_meetings::apps::all_apps() {
                if let Some(image) = lookup(app, ICON_PX) {
                    image
                        .save(std::path::Path::new(&dir).join(format!("{}.png", app.id)))
                        .unwrap();
                }
            }
        }
    }
}
