//! Compiling a shell configuration with the Slint interpreter.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use slint_interpreter::{CompilationResult, Compiler, Diagnostic, DiagnosticLevel};

use super::{library, plugins};

/// Globals the runtime must be able to reach. The interpreter only exposes globals exported by
/// the root file, so the user's file is compiled through a small generated root that re-exports
/// both the user's components and these globals.
const RUNTIME_GLOBALS: &[&str] = &[
    "Shell",
    "SlintLuRuntime",
    "Clock",
    "System",
    "Battery",
    "Audio",
    "Workspaces",
    "Switcher",
    "Notifications",
    "Media",
    "Network",
    "Power",
    "Theme",
    "Capture",
    "Plugins",
    "I18n",
    "Apps",
    "Icons",
    "Session",
    "Idle",
    "Brightness",
    "Bluetooth",
    "Tray",
    "Weather",
    "Polkit",
    "Store",
    "Files",
    "ClipboardHistory",
    "Compositor",
    "Shared",
];

/// A successful compilation and the diagnostics (warnings) that came with it.
pub struct Compiled {
    pub result: CompilationResult,
}

/// A compiled configuration, or the diagnostics to show.
pub type Compilation = Result<Compiled, Vec<Diagnostic>>;

/// Compiles `config`. Needs no display server.
pub fn compile(config: &Path) -> Compilation {
    let library = library::install().map_err(|e| {
        log::error!("cannot install the @slintlu library: {e}");
        Vec::new()
    })?;
    let root = write_root(config, &library).map_err(|e| {
        log::error!("cannot write the generated root file: {e}");
        Vec::new()
    })?;

    let shell = config.parent().unwrap_or(Path::new("/")).to_path_buf();
    let mut libraries = HashMap::from([
        (library::NAME.to_owned(), library.clone()),
        // For plugins to share the shell's components.
        ("shell".to_owned(), shell),
    ]);
    let enabled = super::globals::enabled_plugins();
    let dir = library.parent().unwrap_or(Path::new("."));
    let mut errors = HashMap::new();
    let plugins = plugins::install(&enabled, dir, &libraries).map(|(path, e)| {
        errors = e;
        path
    });
    match plugins {
        Ok(path) => drop(libraries.insert(plugins::NAME.to_owned(), path)),
        Err(e) => log::error!("cannot write the @plugins library: {e}"),
    }
    let mut result = compile_root(config, &root, &libraries);
    if result.has_errors() && enabled.iter().any(|p| !errors.contains_key(&p.id)) {
        // Fine one by one, but not with the shell: it matters more than they do.
        if plugins::install(&[], dir, &libraries).is_ok() {
            let without = compile_root(config, &root, &libraries);
            if !without.has_errors() {
                let problem = result
                    .diagnostics()
                    .find(|d| d.level() == DiagnosticLevel::Error)
                    .map_or_else(String::new, |d| d.message().to_owned());
                log::warn!("plugins are left out, the shell does not load with them: {problem}");
                for plugin in &enabled {
                    errors.entry(plugin.id.clone()).or_insert_with(|| problem.clone());
                }
                result = without;
            }
        }
    }
    super::globals::set_plugin_errors(errors);

    // The generated root re-exports globals the user may already export; that is fine.
    let diagnostics: Vec<Diagnostic> =
        result.diagnostics().filter(|d| d.source_file() != Some(root.as_path())).collect();
    if result.has_errors() {
        Err(diagnostics)
    } else {
        if !diagnostics.is_empty() {
            slint_interpreter::print_diagnostics(&diagnostics);
        }
        Ok(Compiled { result })
    }
}

fn compile_root(
    config: &Path,
    root: &Path,
    libraries: &HashMap<String, PathBuf>,
) -> CompilationResult {
    let mut compiler = Compiler::new();
    compiler.set_translation_domain(super::globals::TRANSLATION_DOMAIN.to_owned());
    // One msgid per text, whatever component it is in: simpler catalogs for shells.
    compiler.set_default_translation_context(slint_interpreter::DefaultTranslationContext::None);
    compiler.set_library_paths(libraries.clone());
    if let Some(dir) = config.parent() {
        compiler.set_include_paths(vec![dir.to_path_buf()]);
    }
    pollster::block_on(compiler.build_from_path(root))
}

fn write_root(config: &Path, library: &Path) -> std::io::Result<PathBuf> {
    let mut hasher = DefaultHasher::new();
    config.hash(&mut hasher);
    let dir = library.parent().unwrap_or(Path::new("."));
    let root = dir.join(format!("root-{:016x}.slint", hasher.finish()));
    let source = format!(
        "export * from \"{}\";\nexport {{ {} }} from \"@{}\";\n",
        escape(config),
        RUNTIME_GLOBALS.join(", "),
        library::NAME,
    );
    if std::fs::read_to_string(&root).ok() != Some(source.clone()) {
        std::fs::write(&root, source)?;
    }
    Ok(root)
}

pub fn escape(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_escaped_for_slint_strings() {
        assert_eq!(escape(Path::new("/a/b \"c\".slint")), "/a/b \\\"c\\\".slint");
    }
}
