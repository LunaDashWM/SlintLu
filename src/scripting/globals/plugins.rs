//! The `Plugins` global: which plugins there are and are enabled, what they keep, their
//! launchers and their daemons.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use serde_json::{Value as Json, json};
use slint::Image;
use slint_interpreter::Value;
use slintlu::plugins::program::{self, Daemon, Item};
use slintlu::plugins::{self, Plugin, Surface};
use slintlu::store::Store;
use slintlu::util::xdg;

use super::icons;
use crate::scripting::bridge::{
    bool_arg, list_value, number_arg, string, string_arg, struct_value,
};
use crate::scripting::{ShellHost, host};

const ENABLED: &str = "enabled";
/// A plugin's setting that replaces its manifest's trigger, as in DMS.
const TRIGGER: &str = "trigger";
const ICON_SIZE: u32 = 48;

struct State {
    all: Vec<Plugin>,
    store: Store,
    revision: u32,
    /// Why enabled ones were left out of the shell, by id.
    errors: HashMap<String, String>,
    daemons: BTreeMap<String, Daemon>,
    /// Counts searches: answers to older ones are dropped.
    search: u64,
    found: BTreeMap<String, Vec<Item>>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State {
        all: plugins::discover(&plugins::directories()),
        store: Store::load(&xdg::state_home().join("slintlu/plugins.json")),
        revision: 0,
        errors: HashMap::new(),
        daemons: BTreeMap::new(),
        search: 0,
        found: BTreeMap::new(),
    });
}

impl State {
    fn enabled_ids(&self) -> Vec<String> {
        let ids = self.store.get(ENABLED).and_then(Json::as_array);
        ids.into_iter().flatten().filter_map(Json::as_str).map(str::to_owned).collect()
    }

    fn enabled(&self) -> Vec<Plugin> {
        let ids = self.enabled_ids();
        self.all.iter().filter(|p| !p.id.is_empty() && ids.contains(&p.id)).cloned().collect()
    }

    fn kept(&self, plugin: &str, key: &str) -> Option<&Json> {
        self.store.get(&data_key(plugin, key))
    }

    fn trigger(&self, plugin: &Plugin) -> String {
        let kept = self.kept(&plugin.id, TRIGGER).and_then(Json::as_str);
        kept.unwrap_or(&plugin.trigger).to_owned()
    }
}

fn data_key(plugin: &str, key: &str) -> String {
    format!("data/{plugin}/{key}")
}

/// The enabled plugins, for the shell to be compiled with.
pub fn enabled() -> Vec<Plugin> {
    STATE.with_borrow(State::enabled)
}

/// Why plugins were left out when the shell was last compiled.
pub fn set_errors(errors: HashMap<String, String>) {
    STATE.with_borrow_mut(|s| s.errors = errors);
}

impl State {
    fn info(&self, p: &Plugin) -> Value {
        let has = |surface| Value::Bool(p.surfaces.contains_key(&surface));
        let enabled = !p.id.is_empty() && self.enabled_ids().contains(&p.id);
        let dash_title = if p.dash_title.is_empty() { &p.name } else { &p.dash_title };
        struct_value([
            ("id", string(&p.id)),
            ("name", string(&p.name)),
            ("description", string(&p.description)),
            ("version", string(&p.version)),
            ("author", string(&p.author)),
            ("permissions", list_value(p.permissions.iter().map(string))),
            ("path", string(p.dir.to_string_lossy())),
            ("enabled", Value::Bool(enabled)),
            ("has-widget", has(Surface::Widget)),
            ("has-desktop", has(Surface::Desktop)),
            ("has-dash", has(Surface::Dash)),
            ("has-launcher", has(Surface::Launcher)),
            ("has-daemon", has(Surface::Daemon)),
            ("has-settings", Value::Bool(p.settings.is_some())),
            ("dash-title", string(dash_title)),
            ("trigger", string(self.trigger(p))),
            ("problem", string(self.errors.get(&p.id).unwrap_or(&p.problem))),
        ])
    }
}

fn publish(host: &ShellHost) {
    let all = STATE.with_borrow(|s| list_value(s.all.iter().map(|p| s.info(p))));
    host.set_global("Plugins", "all", all);
}

/// Starts the daemons of enabled plugins and ends the others'.
fn match_daemons() {
    let ended = STATE.with_borrow_mut(|s| {
        let wanted: BTreeMap<String, Plugin> = s
            .enabled()
            .into_iter()
            .filter(|p| p.surfaces.contains_key(&Surface::Daemon))
            .map(|p| (p.id.clone(), p))
            .collect();
        s.daemons.retain(|_, daemon| !daemon.ended());
        let ended: Vec<Daemon> =
            s.daemons.extract_if(.., |id, _| !wanted.contains_key(id)).map(|(_, d)| d).collect();
        for (id, plugin) in &wanted {
            if s.daemons.contains_key(id) {
                continue;
            }
            match Daemon::start(plugin, &plugin.surfaces[&Surface::Daemon]) {
                Ok(daemon) => drop(s.daemons.insert(id.clone(), daemon)),
                Err(e) => log::warn!("plugin {id}: cannot start its daemon: {e}"),
            }
        }
        ended
    });
    // Ending one can take a moment.
    std::thread::spawn(move || drop(ended));
}

/// After the shell was compiled (again).
pub fn loaded(host: &ShellHost) {
    publish(host);
    match_daemons();
}

/// Ends the daemons. Call before the process exits.
pub fn shutdown() {
    drop(STATE.with_borrow_mut(|s| std::mem::take(&mut s.daemons)));
}

fn item(plugin: &Plugin, item: &Item) -> Value {
    // As in DMS: "unicode:X" is a character, "material:name" one of its icon font's, which is
    // not there, and the rest an icon's name; a path is one in the plugin.
    let glyph = item.icon.strip_prefix("unicode:").unwrap_or_default();
    let icon = if !glyph.is_empty() || item.icon.is_empty() || item.icon.starts_with("material:") {
        Image::default()
    } else if item.icon.contains('/') {
        icons::image_at(&plugin.dir.join(&item.icon))
    } else {
        icons::icon(&item.icon, ICON_SIZE)
    };
    struct_value([
        ("plugin", string(&plugin.id)),
        ("name", string(&item.name)),
        ("comment", string(&item.comment)),
        ("icon", Value::Image(icon)),
        ("glyph", string(glyph)),
        ("action", string(&item.action)),
    ])
}

fn publish_found(host: &ShellHost) {
    let found = STATE.with_borrow(|s| {
        let by_id = |id: &String| s.all.iter().find(|p| p.id == *id);
        list_value(
            s.found
                .iter()
                .filter_map(|(id, items)| Some((by_id(id)?, items)))
                .flat_map(|(plugin, items)| items.iter().map(move |i| item(plugin, i))),
        )
    });
    host.set_global("Plugins", "items", found);
}

/// Asks the launchers whose trigger `query` starts with, each on a thread of its own.
fn search(host: &ShellHost, query: &str) {
    let (number, asked) = STATE.with_borrow_mut(|s| {
        s.search += 1;
        s.found.clear();
        let asked: Vec<(Plugin, String)> = s
            .enabled()
            .into_iter()
            .filter(|p| p.surfaces.contains_key(&Surface::Launcher))
            .filter_map(|p| {
                let rest = query.strip_prefix(s.trigger(&p).as_str())?.trim().to_owned();
                // One that answers everything has nothing to say to nothing.
                (!query.trim().is_empty()).then_some((p, rest))
            })
            .collect();
        (s.search, asked)
    });
    publish_found(host);
    for (plugin, rest) in asked {
        std::thread::spawn(move || {
            let found = program::items(&plugin, &plugin.surfaces[&Surface::Launcher], &rest);
            host::post(move |host| match found {
                Ok(items) => {
                    let current = STATE.with_borrow_mut(|s| {
                        let current = s.search == number;
                        if current {
                            s.found.insert(plugin.id.clone(), items);
                        }
                        current
                    });
                    if current {
                        publish_found(host);
                    }
                }
                Err(e) => log::warn!("plugin {}: its launcher does not answer: {e}", plugin.id),
            });
        });
    }
}

fn execute(id: &str, action: &str) {
    let plugin = STATE.with_borrow(|s| s.enabled().into_iter().find(|p| p.id == id));
    let Some((plugin, launcher)) =
        plugin.as_ref().and_then(|p| Some((p, p.surfaces.get(&Surface::Launcher)?)))
    else {
        return;
    };
    if let Err(e) = program::run(plugin, launcher, action) {
        log::warn!("plugin {id}: {e}");
    }
}

/// Never drop the windows from inside one of their own callbacks.
fn reload() {
    host::post(|host| {
        host.load();
    });
}

fn getter(host: &Rc<ShellHost>, name: &str, read: fn(Option<&Json>, &[Value]) -> Value) {
    host.on_callback(
        "Plugins",
        name,
        Rc::new(move |args| {
            let text = |i| string_arg(args, i).unwrap_or_default();
            STATE.with_borrow(|s| read(s.kept(&text(0), &text(1)), args))
        }),
    );
}

fn setter(host: &Rc<ShellHost>, name: &str, convert: fn(&[Value]) -> Option<Json>) {
    host.on_callback(
        "Plugins",
        name,
        Rc::new(move |args| {
            if let (Some(plugin), Some(key), Some(value)) =
                (string_arg(args, 0), string_arg(args, 1), convert(args))
            {
                let revision = STATE.with_borrow_mut(|s| {
                    s.store.set(&data_key(&plugin, &key), value);
                    s.revision += 1;
                    s.revision
                });
                host::with(|host| {
                    host.set_global("Plugins", "revision", Value::Number(revision.into()));
                    if key == TRIGGER {
                        publish(host);
                    }
                });
            }
            Value::Void
        }),
    );
}

pub fn install(host: &Rc<ShellHost>) {
    let directories = plugins::directories();
    host.set_global("Plugins", "directory", string(directories[0].to_string_lossy()));
    host.set_global(
        "Plugins",
        "directories",
        list_value(directories.iter().map(|d| string(d.to_string_lossy()))),
    );

    host.on_callback(
        "Plugins",
        "get",
        Rc::new(|args| {
            let id = string_arg(args, 0).unwrap_or_default();
            STATE.with_borrow(|s| {
                let found = s.all.iter().find(|p| !id.is_empty() && p.id == id);
                s.info(found.unwrap_or(&Plugin::default()))
            })
        }),
    );
    getter(host, "get-string", |kept, args| {
        let fallback = || string_arg(args, 2).unwrap_or_default();
        string(kept.and_then(Json::as_str).map_or_else(fallback, str::to_owned))
    });
    getter(host, "get-number", |kept, args| {
        let fallback = number_arg(args, 2).unwrap_or(0.0);
        Value::Number(kept.and_then(Json::as_f64).unwrap_or(fallback))
    });
    getter(host, "get-bool", |kept, args| {
        let fallback = bool_arg(args, 2).unwrap_or(false);
        Value::Bool(kept.and_then(Json::as_bool).unwrap_or(fallback))
    });
    setter(host, "set-string", |a| string_arg(a, 2).map(Json::String));
    setter(host, "set-number", |a| number_arg(a, 2).map(|n| json!(n)));
    setter(host, "set-bool", |a| bool_arg(a, 2).map(Json::Bool));

    host.on_callback(
        "Plugins",
        "set-enabled",
        Rc::new(|args| {
            if let (Some(id), Some(on)) = (string_arg(args, 0), bool_arg(args, 1)) {
                STATE.with_borrow_mut(|s| {
                    let mut ids = s.enabled_ids();
                    ids.retain(|other| *other != id);
                    if on {
                        ids.push(id);
                    }
                    s.store.set(ENABLED, json!(ids));
                });
                reload();
            }
            Value::Void
        }),
    );
    host.on_callback(
        "Plugins",
        "rescan",
        Rc::new(|_| {
            STATE.with_borrow_mut(|s| s.all = plugins::discover(&plugins::directories()));
            reload();
            Value::Void
        }),
    );
    host.on_callback(
        "Plugins",
        "open-directory",
        Rc::new(|_| {
            let directory = plugins::directories().swap_remove(0);
            let opened = std::fs::create_dir_all(&directory).and_then(|()| {
                let mut open = std::process::Command::new("xdg-open");
                slintlu::launcher::detach(open.arg(&directory)).spawn()
            });
            match opened {
                Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
                Err(e) => log::warn!("cannot open {}: {e}", directory.display()),
            }
            Value::Void
        }),
    );
    host.on_callback(
        "Plugins",
        "search",
        Rc::new(|args| {
            let query = string_arg(args, 0).unwrap_or_default();
            host::with(|host| search(host, &query));
            Value::Void
        }),
    );
    host.on_callback(
        "Plugins",
        "execute",
        Rc::new(|args| {
            execute(
                &string_arg(args, 0).unwrap_or_default(),
                &string_arg(args, 1).unwrap_or_default(),
            );
            Value::Void
        }),
    );
}
