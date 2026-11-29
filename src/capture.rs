//! A still picture of a screen, taken with `grim` and kept in memory only.

use std::process::{Command, Stdio};

/// Three bytes a pixel (red, green, blue), rows from the top.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

impl Picture {
    /// The colour at a pixel, the nearest one when outside.
    pub fn pixel(&self, x: i64, y: i64) -> [u8; 3] {
        let x = x.clamp(0, i64::from(self.width) - 1) as usize;
        let y = y.clamp(0, i64::from(self.height) - 1) as usize;
        let at = (y * self.width as usize + x) * 3;
        [self.rgb[at], self.rgb[at + 1], self.rgb[at + 2]]
    }
}

/// Reads a binary PPM (`P6`) with 8 bits a channel, which is what grim writes.
fn parse_ppm(data: &[u8]) -> Option<Picture> {
    let mut rest = data.strip_prefix(b"P6")?;
    let mut number = || {
        let start = rest.iter().position(|b| !b.is_ascii_whitespace())?;
        let digits = &rest[start..];
        let end = digits.iter().position(|b| !b.is_ascii_digit())?;
        rest = &digits[end..];
        std::str::from_utf8(&digits[..end]).ok()?.parse::<u32>().ok()
    };
    let (width, height, most) = (number()?, number()?, number()?);
    // One whitespace byte ends the header.
    let rgb = rest.get(1..)?.to_vec();
    let whole = width > 0 && height > 0 && rgb.len() == width as usize * height as usize * 3;
    (most == 255 && whole).then_some(Picture { width, height, rgb })
}

/// Takes a picture of the screen with this connector name. Blocking.
pub fn screen(name: &str) -> Result<Picture, String> {
    let output = Command::new("grim")
        .args(["-t", "ppm", "-o", name, "-"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("grim: {e}"))?;
    if !output.status.success() {
        return Err(format!("grim: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    parse_ppm(&output.stdout).ok_or_else(|| "grim wrote no picture".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ppm_and_finds_pixels() {
        let picture = parse_ppm(b"P6\n2 1\n255\n\x01\x02\x03\n\x20\xff").unwrap();
        assert_eq!((picture.width, picture.height), (2, 1));
        assert_eq!(picture.pixel(0, 0), [1, 2, 3]);
        assert_eq!(picture.pixel(9, -4), [b'\n', 0x20, 0xff]);
        assert_eq!(parse_ppm(b"P6 2 2 255 short"), None);
        assert_eq!(parse_ppm(b"P5 1 1 255 \x01"), None);
    }
}
