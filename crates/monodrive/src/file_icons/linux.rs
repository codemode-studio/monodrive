//! Icons from the desktop's icon theme, as the freedesktop.org Icon Theme
//! specification lays it out: the theme the desktop chose, the themes it
//! inherits, then Adwaita and hicolor. SVGs draw through resvg.

use super::Art;
use gpui::RenderImage;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub(super) fn draw_art(art: &Art, pixels: u32) -> Option<RenderImage> {
    let names = match art {
        Art::Type(extension) if extension == "desktop" => desktop_fallback_names(),
        Art::Type(extension) => {
            let name = format!("file.{extension}");
            monodrive_core::apps::icon_names(Path::new(&name))
        }
        Art::Folder => vec!["folder".to_owned()],
        Art::Path(path) => path_icon_names(path),
    };
    draw_first(&names, themes(), pixels)
}

fn draw_first(names: &[String], themes: &Themes, pixels: u32) -> Option<RenderImage> {
    names
        .iter()
        .filter_map(|name| themes.find(name))
        .find_map(|file| draw_file(&file, pixels))
}

/// A folder's own icon where it's one the desktop names, as Home and
/// Downloads are, else a folder's; a `.desktop` entry's is the `Icon` it
/// names, and a link's is what it leads to.
fn path_icon_names(path: &Path) -> Vec<String> {
    let Ok(meta) = std::fs::metadata(path) else {
        return vec!["text-x-generic".to_owned()];
    };
    if !meta.is_dir() {
        if meta.is_file() && path.extension().is_some_and(|ext| ext == "desktop") {
            return monodrive_core::apps::desktop_icon(path)
                .into_iter()
                .chain(desktop_fallback_names())
                .collect();
        }
        return monodrive_core::apps::icon_names(path);
    }
    let special = special_folders()
        .iter()
        .find(|(folder, _)| folder == path)
        .map(|(_, name)| (*name).to_owned());
    special.into_iter().chain(["folder".to_owned()]).collect()
}

/// Fallbacks for a `.desktop` entry without a resolvable `Icon`: its MIME
/// icon where the theme ships one, else a generic app icon before a plain page.
fn desktop_fallback_names() -> Vec<String> {
    vec![
        "application-x-desktop".to_owned(),
        "application-x-executable".to_owned(),
        "application-x-generic".to_owned(),
        "text-x-generic".to_owned(),
    ]
}

/// The home folder and the XDG user folders, with their icons' names.
fn special_folders() -> &'static [(PathBuf, &'static str)] {
    static FOLDERS: OnceLock<Vec<(PathBuf, &'static str)>> = OnceLock::new();
    FOLDERS.get_or_init(|| {
        let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
            return Vec::new();
        };
        let dirs = user_dirs(&home);
        let named = |key: &str, fallback: &str| {
            dirs.get(key)
                .cloned()
                .unwrap_or_else(|| home.join(fallback))
        };
        vec![
            (home.clone(), "user-home"),
            (named("DESKTOP", "Desktop"), "user-desktop"),
            (named("DOCUMENTS", "Documents"), "folder-documents"),
            (named("DOWNLOAD", "Downloads"), "folder-download"),
            (named("MUSIC", "Music"), "folder-music"),
            (named("PICTURES", "Pictures"), "folder-pictures"),
            (named("VIDEOS", "Videos"), "folder-videos"),
            (named("TEMPLATES", "Templates"), "folder-templates"),
            (named("PUBLICSHARE", "Public"), "folder-publicshare"),
        ]
    })
}

/// `~/.config/user-dirs.dirs`, as `xdg-user-dirs` writes it.
fn user_dirs(home: &Path) -> HashMap<String, PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let Ok(text) = std::fs::read_to_string(config.join("user-dirs.dirs")) else {
        return HashMap::new();
    };
    text.lines()
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            let key = key.trim().strip_prefix("XDG_")?.strip_suffix("_DIR")?;
            let value = value.trim().trim_matches('"');
            let path = match value.strip_prefix("$HOME") {
                Some(rest) => home.join(rest.trim_start_matches('/')),
                None => PathBuf::from(value),
            };
            Some((key.to_owned(), path))
        })
        .collect()
}

/// Every icon in the themes searched, by name, the first theme's winning.
struct Themes(HashMap<String, PathBuf>);

impl Themes {
    fn find(&self, name: &str) -> Option<PathBuf> {
        let path = Path::new(name);
        if path.is_absolute() {
            return path.is_file().then(|| path.to_path_buf());
        }
        if let Some(found) = self.0.get(name) {
            return Some(found.clone());
        }
        // Some desktop entries include an image extension in a themed icon name.
        let stem = strip_image_extension(name)?;
        self.0.get(stem).cloned()
    }
}

fn strip_image_extension(name: &str) -> Option<&str> {
    let (stem, ext) = name.rsplit_once('.')?;
    let is_image = ["png", "svg", "xpm"]
        .iter()
        .any(|known| ext.eq_ignore_ascii_case(known));
    (is_image && !stem.is_empty()).then_some(stem)
}

fn themes() -> &'static Themes {
    static THEMES: OnceLock<Themes> = OnceLock::new();
    THEMES.get_or_init(|| {
        let bases = icon_bases();
        let mut order = Vec::new();
        let mut queue = vec![chosen_theme()];
        while let Some(theme) = queue.pop() {
            if order.contains(&theme) {
                continue;
            }
            let inherits = bases
                .iter()
                .find_map(|base| {
                    std::fs::read_to_string(base.join(&theme).join("index.theme")).ok()
                })
                .and_then(|index| {
                    index.lines().find_map(|line| {
                        line.strip_prefix("Inherits=").map(|list| {
                            list.split(',')
                                .map(|t| t.trim().to_owned())
                                .collect::<Vec<_>>()
                        })
                    })
                })
                .unwrap_or_default();
            order.push(theme);
            queue.extend(inherits.into_iter().rev());
        }
        for fallback in ["Adwaita", "hicolor"] {
            if !order.iter().any(|theme| theme == fallback) {
                order.push(fallback.to_owned());
            }
        }
        let mut icons = HashMap::new();
        for theme in &order {
            let mut found = HashMap::new();
            for base in &bases {
                index_theme(&base.join(theme), &mut found);
            }
            for (name, (_, path)) in found {
                icons.entry(name).or_insert(path);
            }
        }
        let mut unthemed = HashMap::new();
        for dir in bases.iter().chain(pixmap_dirs().iter()) {
            index_unthemed(dir, &mut unthemed);
        }
        for (name, (_, path)) in unthemed {
            icons.entry(name).or_insert(path);
        }
        Themes(icons)
    })
}

/// Each icon in `theme`'s folders, keeping the best of each name: an SVG,
/// else the largest PNG. Symbolic icons are left out; they're one color.
fn index_theme(theme: &Path, found: &mut HashMap<String, (u32, PathBuf)>) {
    let mut folders = vec![(theme.to_path_buf(), 0u8)];
    while let Some((folder, depth)) = folders.pop() {
        let Ok(items) = std::fs::read_dir(&folder) else {
            continue;
        };
        for item in items.filter_map(Result::ok) {
            let path = item.path();
            if item
                .file_type()
                .is_ok_and(|kind| kind.is_dir() || (kind.is_symlink() && path.is_dir()))
            {
                if depth < 3 && !path.ends_with("symbolic") {
                    folders.push((path, depth + 1));
                }
                continue;
            }
            consider_icon_file(path, found);
        }
    }
}

/// Unthemed icons sitting directly in an icon base or pixmaps directory, per
/// the freedesktop Icon Theme Specification fallback.
fn index_unthemed(dir: &Path, found: &mut HashMap<String, (u32, PathBuf)>) {
    let Ok(items) = std::fs::read_dir(dir) else {
        return;
    };
    for item in items.filter_map(Result::ok) {
        let path = item.path();
        if item
            .file_type()
            .is_ok_and(|kind| kind.is_dir() || (kind.is_symlink() && path.is_dir()))
        {
            continue;
        }
        consider_icon_file(path, found);
    }
}

fn consider_icon_file(path: PathBuf, found: &mut HashMap<String, (u32, PathBuf)>) {
    let (Some(stem), Some(extension)) = (
        path.file_stem().and_then(|stem| stem.to_str()),
        path.extension().and_then(|ext| ext.to_str()),
    ) else {
        return;
    };
    if stem.ends_with("-symbolic") {
        return;
    }
    let rank = match extension {
        "svg" => u32::MAX,
        "png" => folder_size(&path),
        _ => return,
    };
    let better = found.get(stem).is_none_or(|(kept, _)| rank > *kept);
    if better {
        found.insert(stem.to_owned(), (rank, path));
    }
}

/// The pixel size a theme folder such as `48x48/mimetypes` or
/// `mimetypes/48` is for.
fn folder_size(icon: &Path) -> u32 {
    icon.ancestors()
        .skip(1)
        .take(2)
        .filter_map(|dir| dir.file_name()?.to_str())
        .find_map(|name| name.split(['x', '@']).next()?.parse().ok())
        .unwrap_or(1)
}

fn icon_bases() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|home| home.join(".local/share")));
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    home.map(|home| home.join(".icons"))
        .into_iter()
        .chain(data_home.map(|dir| dir.join("icons")))
        .chain(data_dirs.split(':').map(|dir| Path::new(dir).join("icons")))
        .collect()
}

fn pixmap_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|home| home.join(".local/share")));
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut dirs: Vec<PathBuf> = data_home
        .map(|dir| dir.join("pixmaps"))
        .into_iter()
        .chain(
            data_dirs
                .split(':')
                .map(|dir| Path::new(dir).join("pixmaps")),
        )
        .collect();
    let system = PathBuf::from("/usr/share/pixmaps");
    if !dirs.contains(&system) {
        dirs.push(system);
    }
    dirs
}

/// The icon theme the desktop chose, as GNOME's settings, Plasma's
/// `kdeglobals` or GTK's own file says.
fn chosen_theme() -> String {
    let from_gsettings = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "icon-theme"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .trim()
                .trim_matches('\'')
                .to_owned()
        });
    let from_kde = || {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        let config_home = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        let config_dirs = std::env::var("XDG_CONFIG_DIRS")
            .ok()
            .filter(|dirs| !dirs.is_empty())
            .unwrap_or_else(|| "/etc/xdg".into());
        let mut files = vec![config_home.join("kdeglobals")];
        files.extend(
            config_dirs
                .split(':')
                .map(|dir| Path::new(dir).join("kdeglobals")),
        );
        files.iter().find_map(|file| {
            std::fs::read_to_string(file)
                .ok()
                .and_then(|text| kde_icon_theme(&text))
        })
    };
    let from_gtk = || {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        let ini = std::fs::read_to_string(home.join(".config/gtk-3.0/settings.ini")).ok()?;
        ini.lines().find_map(|line| {
            let value = line.strip_prefix("gtk-icon-theme-name")?.trim_start();
            Some(value.strip_prefix('=')?.trim().to_owned())
        })
    };
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
    pick_theme(desktop.as_deref(), from_gsettings, from_kde(), from_gtk())
}

/// The first theme a desktop named, or the fallback theme every desktop
/// ships a name for. On KDE, `kdeglobals` answers first: with GNOME's
/// schemas installed but nothing in dconf, gsettings prints its schema
/// default, `Adwaita`, which would otherwise win over Plasma's own
/// choice on a desktop that never synced the theme there. Everywhere
/// else GNOME answers first, so a `kdeglobals` some KDE app left on a
/// GNOME desktop does not take over its theme.
fn pick_theme(
    current_desktop: Option<&str>,
    gnome: Option<String>,
    kde: Option<String>,
    gtk: Option<String>,
) -> String {
    let kde_first =
        current_desktop.is_some_and(|desktop| desktop.split(':').any(|name| name == "KDE"));
    let order = if kde_first {
        [kde, gnome, gtk]
    } else {
        [gnome, kde, gtk]
    };
    order
        .into_iter()
        .flatten()
        .find(|theme| !theme.is_empty())
        .unwrap_or_else(|| "Adwaita".into())
}

/// The icon theme a `kdeglobals` file names: the `Theme` key in its
/// `[Icons]` group, which is where Plasma's settings write it. A `Theme`
/// key in another group names something else, as the color scheme's.
fn kde_icon_theme(text: &str) -> Option<String> {
    let mut in_icons = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_icons = line == "[Icons]";
            continue;
        }
        if in_icons && let Some(value) = line.strip_prefix("Theme=") {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_owned());
            }
        }
    }
    None
}

/// `file` drawn `pixels` square, centered, as premultiplied BGRA.
fn draw_file(file: &Path, pixels: u32) -> Option<RenderImage> {
    let mut buffer = if file
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
    {
        let data = std::fs::read(file).ok()?;
        let tree = resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default()).ok()?;
        let mut pixmap = resvg::tiny_skia::Pixmap::new(pixels, pixels)?;
        let size = tree.size();
        let scale = pixels as f32 / size.width().max(size.height());
        let dx = (pixels as f32 - size.width() * scale) / 2.;
        let dy = (pixels as f32 - size.height() * scale) / 2.;
        let transform = resvg::tiny_skia::Transform::from_row(scale, 0., 0., scale, dx, dy);
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        image::RgbaImage::from_raw(pixels, pixels, pixmap.take())?
    } else {
        let picture = image::open(file).ok()?;
        let shrunk = picture.resize(pixels, pixels, image::imageops::FilterType::Lanczos3);
        let mut buffer = image::RgbaImage::new(pixels, pixels);
        let x = i64::from((pixels - shrunk.width()) / 2);
        let y = i64::from((pixels - shrunk.height()) / 2);
        image::imageops::overlay(&mut buffer, &shrunk.into_rgba8(), x, y);
        for pixel in buffer.pixels_mut() {
            let alpha = u16::from(pixel.0[3]);
            for channel in &mut pixel.0[..3] {
                *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
            }
        }
        buffer
    };
    for pixel in buffer.pixels_mut() {
        gpui::swap_rgba_pa_to_bgra(&mut pixel.0);
    }
    Some(RenderImage::new(vec![image::Frame::new(buffer)]))
}

#[cfg(test)]
mod tests {
    use super::{kde_icon_theme, pick_theme};

    #[test]
    fn desktop_entry_uses_its_declared_icon_before_app_fallbacks() {
        let dir = tempfile::tempdir().unwrap();
        let entry = dir.path().join("demo.desktop");
        std::fs::write(
            &entry,
            "[Desktop Entry]\nType=Application\nName=Demo\nIcon=demo-app\n\n[Desktop Action alt]\nIcon=wrong-icon\n",
        )
        .unwrap();
        let names = super::path_icon_names(&entry);
        assert_eq!(names.first().map(String::as_str), Some("demo-app"));
        assert!(!names.iter().any(|name| name == "wrong-icon"));
        assert!(names.iter().any(|name| name == "application-x-executable"));
    }

    #[test]
    fn themes_resolve_absolute_paths_unthemed_icons_and_extension_fallbacks() {
        let dir = tempfile::tempdir().unwrap();
        let abs = dir.path().join("direct.png");
        std::fs::write(&abs, []).unwrap();

        let pixmaps = dir.path().join("pixmaps");
        std::fs::create_dir_all(&pixmaps).unwrap();
        let dotted = pixmaps.join("dev.hyperframes.desktop.png");
        std::fs::write(&dotted, []).unwrap();
        let plain = pixmaps.join("steam.png");
        std::fs::write(&plain, []).unwrap();

        let mut unthemed = std::collections::HashMap::new();
        super::index_unthemed(&pixmaps, &mut unthemed);
        let themes = super::Themes(
            unthemed
                .into_iter()
                .map(|(name, (_, path))| (name, path))
                .collect(),
        );

        assert_eq!(themes.find(abs.to_str().unwrap()), Some(abs));
        assert_eq!(
            themes.find(dir.path().join("missing.png").to_str().unwrap()),
            None
        );
        assert_eq!(themes.find("dev.hyperframes.desktop"), Some(dotted));
        assert_eq!(themes.find("steam.png"), Some(plain.clone()));
        assert_eq!(themes.find("steam.SVG"), Some(plain));
        assert_eq!(
            super::strip_image_extension("dev.hyperframes.desktop"),
            None
        );
    }

    #[test]
    fn desktop_entry_draws_its_absolute_icon_and_falls_back_when_broken() {
        let dir = tempfile::tempdir().unwrap();
        let red_svg = dir.path().join("red.svg");
        std::fs::write(
            &red_svg,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="#ff0000"/></svg>"##,
        )
        .unwrap();
        let good = dir.path().join("good.desktop");
        std::fs::write(
            &good,
            format!(
                "[Desktop Entry]\nType=Application\nName=Good\nIcon={}\n",
                red_svg.display()
            ),
        )
        .unwrap();
        let image = super::draw_art(&super::Art::Path(good), 16).unwrap();
        let bytes = image.as_bytes(0).unwrap();
        // Premultiplied BGRA for opaque red (#ff0000): B=0, G=0, R=255, A=255.
        let middle = (8 * 16 + 8) * 4;
        assert_eq!(&bytes[middle..middle + 4], &[0, 0, 255, 255]);

        let fallback_svg = dir.path().join("fallback.svg");
        std::fs::write(
            &fallback_svg,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="#00ff00"/></svg>"##,
        )
        .unwrap();
        let fixture_themes = super::Themes(std::collections::HashMap::from([(
            "application-x-executable".to_owned(),
            fallback_svg,
        )]));

        let broken_img = dir.path().join("corrupt.png");
        std::fs::write(&broken_img, b"not a png").unwrap();
        let broken = dir.path().join("broken.desktop");
        std::fs::write(
            &broken,
            format!(
                "[Desktop Entry]\nType=Application\nName=Broken\nIcon={}\n",
                broken_img.display()
            ),
        )
        .unwrap();
        let fallback =
            super::draw_first(&super::path_icon_names(&broken), &fixture_themes, 16).unwrap();
        let fallback_bytes = fallback.as_bytes(0).unwrap();
        // Premultiplied BGRA for opaque green (#00ff00): B=0, G=255, R=0, A=255.
        assert_eq!(&fallback_bytes[middle..middle + 4], &[0, 255, 0, 255]);
    }

    #[test]
    fn kdeglobals_names_the_icon_theme_in_its_icons_group() {
        let text = "[General]\nColorScheme=BreezeLight\n\n[Icons]\nTheme=breeze\n";
        assert_eq!(kde_icon_theme(text).as_deref(), Some("breeze"));
    }

    #[test]
    fn a_theme_key_outside_the_icons_group_is_not_the_icon_theme() {
        let text = "[General]\nTheme=BreezeLight\n\n[KDE]\nTheme=Breeze\n";
        assert_eq!(kde_icon_theme(text), None);
        let text = "[Icons]\nTheme=breeze\n\n[General]\nTheme=BreezeLight\n";
        assert_eq!(kde_icon_theme(text).as_deref(), Some("breeze"));
    }

    #[test]
    fn the_desktops_choice_wins_over_the_adwaita_fallback() {
        assert_eq!(
            pick_theme(None, None, Some("breeze".into()), None),
            "breeze"
        );
        assert_eq!(
            pick_theme(None, Some("Adwaita".into()), Some("breeze".into()), None),
            "Adwaita"
        );
        assert_eq!(pick_theme(None, None, None, None), "Adwaita");
        assert_eq!(pick_theme(None, Some(String::new()), None, None), "Adwaita");
    }

    #[test]
    fn on_kde_plasmas_choice_wins_over_gnomes_schema_default() {
        // gsettings prints its schema default, Adwaita, when the schemas
        // are installed but dconf holds no value; on KDE that default
        // must not outrank the theme kdeglobals names.
        assert_eq!(
            pick_theme(
                Some("KDE"),
                Some("Adwaita".into()),
                Some("breeze".into()),
                None
            ),
            "breeze"
        );
        assert_eq!(
            pick_theme(
                Some("KDE"),
                Some("breeze-dark".into()),
                None,
                Some("breeze".into())
            ),
            "breeze-dark"
        );
        // A kdeglobals left on a GNOME desktop changes nothing there.
        assert_eq!(
            pick_theme(
                Some("GNOME"),
                Some("Adwaita".into()),
                Some("breeze".into()),
                None
            ),
            "Adwaita"
        );
    }
}
