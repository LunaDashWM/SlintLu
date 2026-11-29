//! The `@slintlu` Slint library, embedded in the binary and extracted to disk so that both the
//! compiler and editors (slint-lsp) can find it.

use std::io;
use std::path::PathBuf;

/// Library sources, relative to the library directory.
const FILES: &[(&str, &str)] = &[
    ("slintlu.slint", include_str!("../ui/slintlu.slint")),
    ("types.slint", include_str!("../ui/types.slint")),
    ("runtime.slint", include_str!("../ui/runtime.slint")),
    ("windows.slint", include_str!("../ui/windows.slint")),
    ("icons.slint", include_str!("../ui/icons.slint")),
    ("services/clock.slint", include_str!("../ui/services/clock.slint")),
    ("services/system.slint", include_str!("../ui/services/system.slint")),
    ("services/audio.slint", include_str!("../ui/services/audio.slint")),
    ("services/workspaces.slint", include_str!("../ui/services/workspaces.slint")),
    ("services/notifications.slint", include_str!("../ui/services/notifications.slint")),
    ("services/media.slint", include_str!("../ui/services/media.slint")),
    ("services/network.slint", include_str!("../ui/services/network.slint")),
    ("services/power.slint", include_str!("../ui/services/power.slint")),
    ("services/theme.slint", include_str!("../ui/services/theme.slint")),
    ("services/capture.slint", include_str!("../ui/services/capture.slint")),
    ("services/plugins.slint", include_str!("../ui/services/plugins.slint")),
    ("services/i18n.slint", include_str!("../ui/services/i18n.slint")),
    ("services/apps.slint", include_str!("../ui/services/apps.slint")),
    ("services/session.slint", include_str!("../ui/services/session.slint")),
    ("services/idle.slint", include_str!("../ui/services/idle.slint")),
    ("services/hardware.slint", include_str!("../ui/services/hardware.slint")),
    ("services/tray.slint", include_str!("../ui/services/tray.slint")),
    ("services/weather.slint", include_str!("../ui/services/weather.slint")),
    ("services/polkit.slint", include_str!("../ui/services/polkit.slint")),
    ("services/store.slint", include_str!("../ui/services/store.slint")),
    ("services/files.slint", include_str!("../ui/services/files.slint")),
    ("services/clipboard.slint", include_str!("../ui/services/clipboard.slint")),
    ("services/compositor.slint", include_str!("../ui/services/compositor.slint")),
    ("services/shared.slint", include_str!("../ui/services/shared.slint")),
];

include!(concat!(env!("OUT_DIR"), "/resources.rs"));

/// The library name used in imports: `import { PanelWindow } from "@slintlu";`.
pub const NAME: &str = "slintlu";

/// `$XDG_DATA_HOME/slintlu/lib/<version>`.
pub fn dir() -> PathBuf {
    crate::config::data_home().join("lib").join(env!("CARGO_PKG_VERSION"))
}

/// Writes the library files (when missing or outdated) and returns the entry file.
pub fn install() -> io::Result<PathBuf> {
    let dir = dir();
    std::fs::create_dir_all(&dir)?;
    for (name, contents) in FILES {
        let path = dir.join(name);
        write_if_changed(&path, contents.as_bytes())?;
    }
    for (name, contents) in RESOURCES {
        write_if_changed(&dir.join(name), contents)?;
    }
    Ok(dir.join(FILES[0].0))
}

/// The shared assets (res/ in the source tree), next to the library files.
pub fn resources_dir() -> PathBuf {
    dir().join("res")
}

pub fn write_if_changed(path: &std::path::Path, contents: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if std::fs::read(path).ok().as_deref() != Some(contents) {
        std::fs::write(path, contents)?;
    }
    Ok(())
}
