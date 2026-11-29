//! The `Capture` global: a still picture of a screen and its pixels.

use std::cell::RefCell;
use std::rc::Rc;

use slint::{Image, Rgb8Pixel, SharedPixelBuffer};
use slint_interpreter::Value;
use slintlu::capture::{self, Picture};
use slintlu::theme::Color;

use crate::scripting::bridge::{number_arg, string, string_arg};
use crate::scripting::{ShellHost, host};

thread_local! {
    static TAKEN: RefCell<Option<Picture>> = const { RefCell::new(None) };
}

fn publish(host: &ShellHost, screen: &str, taken: Result<Picture, String>) {
    let (picture, error) = match taken {
        Ok(picture) => (Some(picture), String::new()),
        Err(e) => {
            log::warn!("capture: {e}");
            (None, e)
        }
    };
    let image = picture.as_ref().map_or_else(Image::default, |p| {
        Image::from_rgb8(SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(
            &p.rgb, p.width, p.height,
        ))
    });
    TAKEN.with(|t| *t.borrow_mut() = picture);
    host.set_global("Capture", "picture", Value::Image(image));
    host.set_global("Capture", "error", string(error));
    // Last: whoever waits for it finds the rest there.
    host.set_global("Capture", "screen", string(screen));
}

pub fn install(host: &Rc<ShellHost>) {
    host.on_callback(
        "Capture",
        "take",
        Rc::new(|args| {
            let screen = string_arg(args, 0).unwrap_or_default();
            std::thread::spawn(move || {
                let taken = capture::screen(&screen);
                host::post(move |host| publish(host, &screen, taken));
            });
            Value::Void
        }),
    );
    host.on_callback(
        "Capture",
        "clear",
        Rc::new(|_| {
            TAKEN.with(|t| *t.borrow_mut() = None);
            host::with(|host| {
                host.set_global("Capture", "screen", string(""));
                host.set_global("Capture", "picture", Value::Image(Image::default()));
                host.set_global("Capture", "error", string(""));
            });
            Value::Void
        }),
    );
    host.on_callback(
        "Capture",
        "pixel",
        Rc::new(|args| {
            let at = |i| number_arg(args, i).unwrap_or_default() as i64;
            let found = TAKEN.with(|t| t.borrow().as_ref().map(|p| p.pixel(at(0), at(1))));
            string(found.map_or_else(String::new, |[r, g, b]| Color(r, g, b).into()))
        }),
    );
}
