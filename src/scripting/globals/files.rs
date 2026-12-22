//! The `Files` global: directory listings, images and background thumbnails.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use slint_interpreter::Value;
use slintlu::dbus::file_chooser::{self, ChooseOptions, ChooseRequest};
use slintlu::files::{self, FileKind};
use slintlu::theme::{Color, accent_of};
use slintlu::util::xdg;

use super::{icons, shell};
use crate::scripting::bridge::{list_value, number_arg, string, string_arg, struct_value};
use crate::scripting::{ShellHost, host};

thread_local! {
    static PENDING: RefCell<HashSet<PathBuf>> = RefCell::default();
    // Accents by the thumbnail they were taken from (its name changes with the file).
    static ACCENTS: RefCell<HashMap<PathBuf, Option<Color>>> = RefCell::default();
    static REVISION: RefCell<u32> = const { RefCell::new(0) };
    static CHOSEN: RefCell<u32> = const { RefCell::new(0) };
    static CHOOSING: Cell<i32> = const { Cell::new(0) };
}

fn bump_revision(host: &ShellHost) {
    let revision = REVISION.with(|r| {
        *r.borrow_mut() += 1;
        *r.borrow()
    });
    host.set_global("Files", "revision", Value::Number(revision.into()));
}

/// The image cached at `cached`, or an empty one while `make` creates it in the background;
/// the revision then increases so bindings ask again.
fn generated(
    cached: PathBuf,
    make: impl FnOnce() -> Result<PathBuf, String> + Send + 'static,
) -> Value {
    if cached.is_file() {
        return Value::Image(icons::image_at(&cached));
    }
    if PENDING.with(|p| p.borrow_mut().insert(cached.clone())) {
        std::thread::spawn(move || {
            if let Err(e) = make() {
                log::debug!("image: {e}");
            }
            host::post(move |host| {
                PENDING.with(|p| p.borrow_mut().remove(&cached));
                bump_revision(host);
            });
        });
    }
    Value::Image(slint::Image::default())
}

/// The accent of the picture at `path`, from a small thumbnail made in the background;
/// transparent until it is known, and for pictures without colour.
fn accent(path: PathBuf) -> Value {
    match known_accent(path) {
        Some(Some(Color(r, g, b))) => Value::Brush(slint::Color::from_argb_u8(255, r, g, b).into()),
        _ => Value::Brush(slint::Color::from_argb_u8(0, 0, 0, 0).into()),
    }
}

/// The picture's accent (`Some(None)` for one without colour), or `None` while it is being
/// taken in the background; `revision` changes once it is known.
fn known_accent(path: PathBuf) -> Option<Option<Color>> {
    const SIZE: u32 = 256;
    let key = files::thumbnail_path(&path, SIZE);
    if let Some(known) = ACCENTS.with(|a| a.borrow().get(&key).copied()) {
        return Some(known);
    }
    if PENDING.with(|p| p.borrow_mut().insert(key.clone())) {
        std::thread::spawn(move || {
            let colour = files::thumbnail(&path, SIZE)
                .and_then(|thumb| files::decode(&thumb))
                .map_err(|e| log::debug!("accent: {e}"))
                .ok()
                .and_then(|image| accent_of(image.as_raw()));
            host::post(move |host| {
                PENDING.with(|p| p.borrow_mut().remove(&key));
                ACCENTS.with(|a| a.borrow_mut().insert(key, colour));
                bump_revision(host);
            });
        });
    }
    None
}

/// The hue of `colour` in degrees.
fn hue(Color(r, g, b): Color) -> f32 {
    let (r, g, b) = (f32::from(r), f32::from(g), f32::from(b));
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    if max == min {
        return 0.0;
    }
    let h = if max == r {
        (g - b) / (max - min)
    } else if max == g {
        2.0 + (b - r) / (max - min)
    } else {
        4.0 + (r - g) / (max - min)
    };
    (h * 60.0).rem_euclid(360.0)
}

/// Whether a picture of `accent` shows `wanted`: a hue in degrees, or a negative one for
/// pictures without colour.
fn shows_colour(accent: Option<Color>, wanted: f32) -> bool {
    match accent {
        None => wanted < 0.0,
        Some(colour) if wanted >= 0.0 => {
            let apart = (hue(colour) - wanted).abs();
            apart.min(360.0 - apart) < 25.0
        }
        Some(_) => false,
    }
}

/// Counts the open dialogs.
fn set_choosing(host: &ShellHost, change: i32) {
    let open = CHOOSING.get() + change;
    CHOOSING.set(open);
    host.set_global("Files", "choosing", Value::Bool(open > 0));
}

/// Opens the portal's file chooser off the UI thread and publishes the choice.
fn choose(host: &ShellHost, options: ChooseOptions) {
    set_choosing(host, 1);
    file_chooser::request(ChooseRequest {
        options,
        on_selected: Arc::new(|path| {
            host::post(|host| set_choosing(host, -1));
            if let Some(path) = path {
                host::post(move |host| {
                    let serial = CHOSEN.with(|c| {
                        *c.borrow_mut() += 1;
                        *c.borrow()
                    });
                    host.set_global("Files", "chosen", string(path.to_string_lossy()));
                    host.set_global("Files", "chosen-serial", Value::Number(serial.into()));
                });
            }
        }),
    });
}

pub fn install(host: &Rc<ShellHost>) {
    host.set_global("Files", "home", string(xdg::home_dir().to_string_lossy()));
    host.on_callback(
        "Files",
        "kind",
        Rc::new(|args| {
            let path = files::expand_home(&string_arg(args, 0).unwrap_or_default());
            string(FileKind::of(&path).name())
        }),
    );
    host.on_callback(
        "Files",
        "parent",
        Rc::new(|args| {
            let path = files::expand_home(&string_arg(args, 0).unwrap_or_default());
            string(path.parent().map(|p| p.to_string_lossy()).unwrap_or_default())
        }),
    );
    host.on_callback(
        "Files",
        "user-dir",
        Rc::new(|args| {
            let dir = files::user_dir(&string_arg(args, 0).unwrap_or_default());
            string(dir.map(|d| d.to_string_lossy().into_owned()).unwrap_or_default())
        }),
    );
    let weak = Rc::downgrade(host);
    host.on_callback(
        "Files",
        "choose",
        Rc::new(move |args| {
            let Some(host) = weak.upgrade() else { return Value::Void };
            let folder = string_arg(args, 3).filter(|f| !f.is_empty());
            choose(
                &host,
                ChooseOptions {
                    title: string_arg(args, 0).unwrap_or_default(),
                    parent_window: slintlu::x11_parent_window().unwrap_or_default(),
                    activation_token: None,
                    extensions: string_arg(args, 1)
                        .unwrap_or_default()
                        .split(',')
                        .map(|e| e.trim().to_ascii_lowercase())
                        .filter(|e| !e.is_empty())
                        .collect(),
                    directory: matches!(args.get(2), Some(Value::Bool(true))),
                    folder: folder.map(|f| files::expand_home(&f)),
                },
            );
            Value::Void
        }),
    );
    host.on_callback(
        "Files",
        "list",
        Rc::new(|args| {
            let dir = files::expand_home(&string_arg(args, 0).unwrap_or_default());
            let extensions = string_arg(args, 1).unwrap_or_default().to_ascii_lowercase();
            let extensions: Vec<&str> =
                extensions.split(',').map(str::trim).filter(|e| !e.is_empty()).collect();
            list_value(files::list(&dir, &extensions).into_iter().map(|e| {
                struct_value([
                    ("path", string(e.path.to_string_lossy())),
                    ("name", string(&e.name)),
                    ("is-dir", Value::Bool(e.is_dir)),
                ])
            }))
        }),
    );
    host.on_callback(
        "Files",
        "pictures",
        Rc::new(|args| {
            let dir = files::expand_home(&string_arg(args, 0).unwrap_or_default());
            let extensions = string_arg(args, 1).unwrap_or_default().to_ascii_lowercase();
            let extensions: Vec<&str> =
                extensions.split(',').map(str::trim).filter(|e| !e.is_empty()).collect();
            let query = string_arg(args, 2).unwrap_or_default();
            let colour = string_arg(args, 3).unwrap_or_default();
            let wanted = match colour.as_str() {
                "" => None,
                "grey" => Some(-1.0),
                _ => slintlu::theme::Color::parse(&colour).map(hue),
            };
            list_value(
                files::list(&dir, &extensions)
                    .into_iter()
                    .filter(|e| !e.is_dir && shell::matches(&e.name, &query))
                    .filter(|e| {
                        wanted.is_none_or(|wanted| {
                            known_accent(e.path.clone())
                                .is_some_and(|accent| shows_colour(accent, wanted))
                        })
                    })
                    .map(|e| {
                        struct_value([
                            ("path", string(e.path.to_string_lossy())),
                            ("name", string(&e.name)),
                            ("is-dir", Value::Bool(false)),
                        ])
                    }),
            )
        }),
    );
    host.on_callback(
        "Files",
        "exists",
        Rc::new(|args| {
            Value::Bool(files::expand_home(&string_arg(args, 0).unwrap_or_default()).exists())
        }),
    );
    host.on_callback(
        "Files",
        "image",
        Rc::new(|args| {
            let path = files::expand_home(&string_arg(args, 0).unwrap_or_default());
            Value::Image(icons::image_at(&path))
        }),
    );
    host.on_callback(
        "Files",
        "thumbnail",
        Rc::new(|args| {
            let path = files::expand_home(&string_arg(args, 0).unwrap_or_default());
            let size = number_arg(args, 1).filter(|s| *s > 0.0).map_or(256, |s| s as u32);
            if !path.is_file() {
                return Value::Image(slint::Image::default());
            }
            generated(files::thumbnail_path(&path, size), move || files::thumbnail(&path, size))
        }),
    );
    host.on_callback(
        "Files",
        "blurred",
        Rc::new(|args| {
            let path = files::expand_home(&string_arg(args, 0).unwrap_or_default());
            let size = number_arg(args, 1).map_or(256, |s| s.clamp(1.0, 1024.0) as u32);
            let radius = number_arg(args, 2).map_or(4.0, |r| r.clamp(0.0, 64.0) as f32);
            if !path.is_file() {
                return Value::Image(slint::Image::default());
            }
            generated(files::blurred_path(&path, size, radius), move || {
                files::blurred(&path, size, radius)
            })
        }),
    );
    host.on_callback(
        "Files",
        "accent",
        Rc::new(|args| {
            let path = files::expand_home(&string_arg(args, 0).unwrap_or_default());
            if !path.is_file() {
                return Value::Brush(slint::Color::from_argb_u8(0, 0, 0, 0).into());
            }
            accent(path)
        }),
    );
    host.on_callback(
        "Files",
        "shaped",
        Rc::new(|args| {
            let path = files::expand_home(&string_arg(args, 0).unwrap_or_default());
            let size = |i| number_arg(args, i).map_or(0, |n| n.clamp(0.0, 8192.0) as u32);
            let (width, height) = (size(1), size(2));
            let mut radii = [0.0; 4];
            if let Some(Value::Model(model)) = args.get(3) {
                use slint::Model;
                for (radius, value) in radii.iter_mut().zip(model.iter()) {
                    if let Value::Number(n) = value {
                        *radius = n as f32;
                    }
                }
            }
            if !path.is_file() || width == 0 || height == 0 {
                return Value::Image(slint::Image::default());
            }
            let cut = files::Cut::Rounded(radii);
            generated(files::shaped_path(&path, width, height, cut), move || {
                files::shaped(&path, width, height, cut)
            })
        }),
    );
    host.on_callback(
        "Files",
        "slanted",
        Rc::new(|args| {
            let path = files::expand_home(&string_arg(args, 0).unwrap_or_default());
            let size = |i| number_arg(args, i).map_or(0, |n| n.clamp(0.0, 8192.0) as u32);
            let (width, height) = (size(1), size(2));
            let cut = files::Cut::Slanted(number_arg(args, 3).unwrap_or(0.0) as f32);
            if !path.is_file() || width == 0 || height == 0 {
                return Value::Image(slint::Image::default());
            }
            generated(files::shaped_path(&path, width, height, cut), move || {
                files::shaped(&path, width, height, cut)
            })
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_match_by_hue() {
        assert!((hue(Color(255, 0, 0)) - 0.0).abs() < 0.01);
        assert!((hue(Color(0, 0, 255)) - 240.0).abs() < 0.01);
        assert!(shows_colour(Some(Color(250, 20, 40)), 0.0));
        assert!(shows_colour(Some(Color(250, 20, 40)), 355.0));
        assert!(!shows_colour(Some(Color(20, 40, 250)), 0.0));
        assert!(shows_colour(None, -1.0));
        assert!(!shows_colour(None, 120.0));
        assert!(!shows_colour(Some(Color(20, 200, 40)), -1.0));
    }
}
