# Plugins

SlintLu reads plugins in the format of [DankMaterialShell](https://github.com/AvengeMedia/DankMaterialShell)
(DMS): a directory with a `plugin.json`. DMS writes what a plugin shows in QML, which needs
Quickshell and **cannot run here**. The same manifest works with parts written in Slint, or as
programs.

A shell takes part by placing the components of `@plugins` (below). The LunaDash shell does, and
has a complete example in `examples/plugins/HelloPlugin`.

**Plugins are off until enabled, and an enabled one can do everything its user can.** The
`permissions` in a manifest are what its author says it does; nothing holds it to them.

## Where they are

The first plugin with an id counts, in this order:

1. `~/.config/slintlu/plugins/`
2. `~/.config/DankMaterialShell/plugins/`
3. `~/.config/dms/plugins/`
4. `/etc/xdg/quickshell/dms-plugins/`

What is enabled and what plugins keep is in `~/.local/state/slintlu/plugins.json`.

## plugin.json

| Field | |
|---|---|
| `id` | Required. Letters and digits, starting with a letter. |
| `name`, `description`, `version`, `author` | Shown to the user. |
| `type` and `component` | One part: its kind and file. |
| `components` | Several: an object of kinds and files (`"type": "composite"`). |
| `settings` | A Slint file with the plugin's settings. |
| `trigger` | What a search starts with for the launcher to answer; every search when empty. The plugin's own `trigger` value, when it keeps one, replaces it. |
| `permissions` | `process`, `network`, … |
| `dash.title` | The name of the dashboard tab, else the plugin's. |

Other fields of DMS's (`capabilities`, `icon`, `requires_dms`, …) are allowed and not used.

## Parts

Files are named relative to the plugin and have to be in it. Where a manifest says
`./Thing.qml`, a `Thing.slint` next to it is used, or for programs an executable `Thing`, so one
plugin can serve both shells. A plugin with QML alone is listed with the reason it cannot run.

| Kind | Is | Inherits (from `@slintlu`) |
|---|---|---|
| `widget` | an item of the bar | `PluginComponent` |
| `desktop` | a widget on the desktop | `DesktopPluginComponent` |
| `dash` | a tab of the dashboard | `DashTabComponent` |
| `settings` | its settings | `PluginSettings` |
| `launcher` | a program that answers searches | |
| `daemon` | a program that runs while the plugin is enabled | |

A Slint file exports a component named after the file:

```slint
// HelloBar.slint
import { PluginComponent, Plugins } from "@slintlu";

export component HelloBar inherits PluginComponent {
    HorizontalLayout {
        Text { text: Plugins.get-string(root.plugin-id, "who", "world", Plugins.revision); }
    }
}
```

Desktop widgets and dashboard tabs fill the place they are given; bar items and settings are as
large as what they show. `@shell/` is the shell's own directory. The LunaDash shell keeps what
plugins can share in `@shell/plugins/api.slint`: its style and controls, `PluginPill` for the
bar, and `StringSetting`, `ToggleSetting`, `SelectionSetting` and `SliderSetting`.

Each plugin is compiled on its own before the shell. One with errors is left out, and the error
is shown with it. Should the shell not load with those that are left, it loads without plugins.

## Programs

They run in the plugin's directory with `SLINTLU_PLUGIN` set to its id.

A **launcher** is called as `program items QUERY`, with the trigger taken off, and prints a JSON
array of up to 50 items within three seconds:

```json
[{ "name": "Say hello", "comment": "Sends a notification", "icon": "unicode:👋", "action": "hello:world" }]
```

`icon` is an icon's name, a path in the plugin (with a `/`) or `unicode:` and a character.
DMS's `material:` icons are not available. The item chosen comes back as `program run ACTION`.

A **daemon** is started without arguments, and gets `SIGTERM` when the plugin is disabled or the
shell ends.

## In a shell

```slint
import { Plugins } from "@slintlu";
import { PluginBarItem, PluginDesktopWidget, PluginDashTab, PluginSettingsPage } from "@plugins";

for plugin in Plugins.all: PluginBarItem {
    plugin: plugin.id;
    bar-thickness: 36px;
}
```

Each shows the part of the plugin with that id, or nothing. `Plugins` lists the plugins, enables
them, keeps their values and asks their launchers: see [API.md](API.md).
