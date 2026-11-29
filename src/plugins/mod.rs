//! Plugins in the format of DankMaterialShell (DMS): a directory with a `plugin.json` and the
//! plugin's parts ("surfaces").
//!
//! DMS writes its parts in QML for Quickshell, which cannot run here. The same manifest works
//! with parts this runtime can: Slint files for what is shown, programs for launchers and
//! daemons. A part named `./Thing.qml` is looked for as `Thing.slint` (or the program `Thing`)
//! next to it, so one plugin can serve both shells.

pub mod program;

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

use crate::util::xdg;

/// A part of a plugin and where it goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Surface {
    /// An item of the bar.
    Widget,
    /// A widget on the desktop.
    Desktop,
    /// A tab of the dashboard.
    Dash,
    /// A program that answers searches (see [`program`]).
    Launcher,
    /// A program that runs while the plugin is enabled.
    Daemon,
}

impl Surface {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "widget" => Self::Widget,
            "desktop" => Self::Desktop,
            "dash" => Self::Dash,
            "launcher" => Self::Launcher,
            "daemon" => Self::Daemon,
            _ => return None,
        })
    }

    fn is_program(self) -> bool {
        matches!(self, Self::Launcher | Self::Daemon)
    }
}

/// `plugin.json`. Fields DMS knows and this runtime has no use for are ignored.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Manifest {
    id: String,
    name: String,
    description: String,
    version: String,
    author: String,
    #[serde(rename = "type")]
    kind: String,
    component: Option<String>,
    components: BTreeMap<String, String>,
    settings: Option<String>,
    trigger: Option<String>,
    permissions: Vec<String>,
    dash: Dash,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Dash {
    title: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plugin {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub author: String,
    /// What its manifest says it may do. Nothing holds it to that.
    pub permissions: Vec<String>,
    /// What a search starts with for its launcher to answer; every search when empty.
    pub trigger: String,
    pub dash_title: String,
    pub dir: PathBuf,
    /// The parts that can run here.
    pub surfaces: BTreeMap<Surface, PathBuf>,
    pub settings: Option<PathBuf>,
    /// Why it, or some part of it, cannot run; empty when all of it can.
    pub problem: String,
}

const QML: &str = "written in QML, which needs Quickshell";

fn is_id(id: &str) -> bool {
    id.starts_with(|c: char| c.is_ascii_alphabetic())
        && id.chars().all(|c| c.is_ascii_alphanumeric())
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The name a Slint file's component must have: the file's.
pub fn component_name(file: &Path) -> Option<&str> {
    let name = file.file_stem()?.to_str()?;
    let valid = name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    valid.then_some(name)
}

/// The file that runs here for a part the manifest names.
fn resolve(dir: &Path, part: &str, program: bool) -> Result<PathBuf, String> {
    let relative = Path::new(part);
    if !relative.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) {
        return Err(format!("{part} is outside of the plugin"));
    }
    let named = dir.join(relative);
    let qml = named.extension().is_some_and(|e| e == "qml");
    let found = if program {
        [named.clone(), named.with_extension("")].into_iter().find(|p| is_executable(p))
    } else {
        Some(named.with_extension("slint")).filter(|p| p.is_file() && component_name(p).is_some())
    };
    match found {
        Some(path) => Ok(path),
        None if qml && named.is_file() => Err(QML.into()),
        None if program => Err(format!("{part} is not a program")),
        None => Err(format!("{part} is not a Slint file")),
    }
}

/// Reads the plugin in `dir`; `None` without a manifest. One that cannot run says why.
fn read(dir: &Path) -> Option<Plugin> {
    let text = std::fs::read_to_string(dir.join("plugin.json")).ok()?;
    let folder = dir.file_name()?.to_string_lossy().into_owned();
    let broken = |problem: String| Plugin {
        name: folder.clone(),
        dir: dir.to_path_buf(),
        problem,
        ..Plugin::default()
    };
    let manifest: Manifest = match serde_json::from_str(&text) {
        Ok(manifest) => manifest,
        Err(e) => return Some(broken(format!("plugin.json: {e}"))),
    };
    if !is_id(&manifest.id) {
        return Some(broken("plugin.json: the id must be letters and digits".into()));
    }

    let mut parts = manifest.components;
    if let Some(component) = manifest.component {
        parts.entry(manifest.kind).or_insert(component);
    }
    let mut surfaces = BTreeMap::new();
    let mut problems: Vec<String> = Vec::new();
    let mut note = |problem: String| {
        if !problems.contains(&problem) {
            problems.push(problem);
        }
    };
    for (kind, part) in &parts {
        let Some(surface) = Surface::named(kind) else {
            note(format!("there is no place for a \"{kind}\""));
            continue;
        };
        match resolve(dir, part, surface.is_program()) {
            Ok(path) => drop(surfaces.insert(surface, path)),
            Err(problem) => note(problem),
        }
    }
    if parts.is_empty() {
        note("plugin.json names no component".into());
    }
    let settings = manifest.settings.and_then(|part| match resolve(dir, &part, false) {
        Ok(path) => Some(path),
        Err(problem) => {
            note(problem);
            None
        }
    });
    Some(Plugin {
        name: if manifest.name.is_empty() { manifest.id.clone() } else { manifest.name },
        id: manifest.id,
        description: manifest.description,
        version: manifest.version,
        author: manifest.author,
        permissions: manifest.permissions,
        trigger: manifest.trigger.unwrap_or_default(),
        dash_title: manifest.dash.title,
        dir: dir.to_path_buf(),
        surfaces,
        settings,
        problem: problems.join("; "),
    })
}

/// Where plugins are looked for: SlintLu's own directory, then DMS's and the one
/// distributions install DMS plugins to.
pub fn directories() -> Vec<PathBuf> {
    let config = xdg::config_home();
    vec![
        config.join("slintlu/plugins"),
        config.join("DankMaterialShell/plugins"),
        config.join("dms/plugins"),
        PathBuf::from("/etc/xdg/quickshell/dms-plugins"),
    ]
}

/// The plugins in `directories`, by name. Of those with the same id the first counts.
pub fn discover(directories: &[PathBuf]) -> Vec<Plugin> {
    let mut plugins: Vec<Plugin> = Vec::new();
    for directory in directories {
        let Ok(entries) = std::fs::read_dir(directory) else { continue };
        for plugin in entries.flatten().filter_map(|e| read(&e.path())) {
            if plugin.id.is_empty() || plugins.iter().all(|p| p.id != plugin.id) {
                plugins.push(plugin);
            }
        }
    }
    plugins.sort_by_key(|p| p.name.to_lowercase());
    plugins
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn plugin(root: &Path, folder: &str, manifest: &str, files: &[&str]) {
        let dir = root.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("plugin.json"), manifest).unwrap();
        for file in files {
            let path = dir.join(file);
            std::fs::write(&path, "").unwrap();
            if path.extension().is_none() {
                std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
            }
        }
    }

    #[test]
    fn dms_manifests_find_the_parts_that_run_here() {
        let root = tempfile::tempdir().unwrap();
        plugin(
            root.path(),
            "both",
            r##"{"id": "bothShells", "name": "Both", "type": "composite", "trigger": "#",
                "components": {"widget": "./Bar.qml", "launcher": "./Find.qml", "dashCard": "./Card.qml"},
                "settings": "./Settings.qml", "permissions": ["process"], "requires_dms": ">=1.5.0"}"##,
            &["Bar.qml", "Bar.slint", "Find.qml", "Find", "Card.qml", "Settings.qml"],
        );
        let [both] = discover(&[root.path().to_path_buf()]).try_into().unwrap();
        let dir = root.path().join("both");
        assert_eq!(both.surfaces[&Surface::Widget], dir.join("Bar.slint"));
        assert_eq!(both.surfaces[&Surface::Launcher], dir.join("Find"));
        assert_eq!((both.trigger.as_str(), both.surfaces.len()), ("#", 2));
        assert_eq!(both.settings, None);
        assert!(both.problem.contains("dashCard") && both.problem.contains("QML"));
    }

    #[test]
    fn what_cannot_run_says_why() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        plugin(path, "a", r#"{"id": "q", "type": "dash", "component": "./Q.qml"}"#, &["Q.qml"]);
        plugin(path, "b", r#"{"id": "out", "type": "widget", "component": "../Q.slint"}"#, &[]);
        plugin(path, "c", r#"{"id": "bad id\"", "type": "widget"}"#, &[]);
        plugin(path, "d", "{", &[]);
        let plugins = discover(&[path.to_path_buf(), path.to_path_buf()]);
        assert!(plugins.iter().all(|p| p.surfaces.is_empty() && !p.problem.is_empty()));
        let find = |id: &str| plugins.iter().filter(|p| p.id == id).collect::<Vec<_>>();
        assert_eq!(find("q").len(), 1);
        assert_eq!(find("q")[0].problem, QML);
        assert!(find("out")[0].problem.contains("outside"));
    }
}
