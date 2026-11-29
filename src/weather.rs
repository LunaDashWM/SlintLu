//! The weather at a place, from [Open-Meteo](https://open-meteo.com) (no account needed), asked
//! for with `curl`.

use std::process::{Command, Stdio};

use serde::Deserialize;
use serde::de::DeserializeOwned;

/// A kind of weather, from the WMO's codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Clear,
    PartlyCloudy,
    Cloudy,
    Fog,
    Rain,
    Snow,
    Storm,
}

impl Kind {
    fn of(code: u32) -> Self {
        match code {
            0 => Self::Clear,
            1 | 2 => Self::PartlyCloudy,
            45 | 48 => Self::Fog,
            51..=67 | 80..=82 => Self::Rain,
            71..=77 | 85 | 86 => Self::Snow,
            95..=99 => Self::Storm,
            _ => Self::Cloudy,
        }
    }

    /// Its name in shells.
    pub fn name(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::PartlyCloudy => "partly-cloudy",
            Self::Cloudy => "cloudy",
            Self::Fog => "fog",
            Self::Rain => "rain",
            Self::Snow => "snow",
            Self::Storm => "storm",
        }
    }
}

/// A town or the like.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Place {
    pub name: String,
    pub latitude: f64,
    pub longitude: f64,
}

/// A day's weather.
#[derive(Clone, Debug, PartialEq)]
pub struct Day {
    pub date: chrono::NaiveDate,
    pub kind: Kind,
    /// Lowest and highest temperature, in °C.
    pub low: f64,
    pub high: f64,
}

/// The weather now and on the next days, today first.
#[derive(Clone, Debug, PartialEq)]
pub struct Forecast {
    pub kind: Kind,
    /// In °C.
    pub temperature: f64,
    /// Relative, in percent.
    pub humidity: f64,
    /// Whether the sun is up.
    pub daylight: bool,
    pub days: Vec<Day>,
}

/// Asks `url` with `query` for JSON. Blocking.
fn ask<T: DeserializeOwned>(url: &str, query: &[(&str, &str)]) -> Result<T, String> {
    let mut curl = Command::new("curl");
    curl.args(["--fail", "--silent", "--get", "--proto", "=https"]);
    curl.args(["--max-time", "20", "--max-filesize", "1000000"]);
    for (name, value) in query {
        curl.arg("--data-urlencode").arg(format!("{name}={value}"));
    }
    let output = curl
        .args(["--", url])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("curl: {e}"))?;
    if !output.status.success() {
        return Err(format!("{url}: curl failed ({})", output.status));
    }
    serde_json::from_slice(&output.stdout).map_err(|e| format!("{url}: {e}"))
}

/// Finds a place by its name, which comes back in `language` ("en", "zh", …). `None` when there
/// is no such place. Blocking.
pub fn find(name: &str, language: &str) -> Result<Option<Place>, String> {
    #[derive(Deserialize)]
    struct Found {
        #[serde(default)]
        results: Vec<Place>,
    }
    let found: Found = ask(
        "https://geocoding-api.open-meteo.com/v1/search",
        &[("name", name), ("language", language), ("count", "1")],
    )?;
    Ok(found.results.into_iter().next())
}

#[derive(Deserialize)]
struct Answer {
    current: Current,
    daily: Daily,
}

#[derive(Deserialize)]
struct Current {
    temperature_2m: f64,
    relative_humidity_2m: f64,
    weather_code: u32,
    is_day: u32,
}

#[derive(Deserialize)]
struct Daily {
    time: Vec<String>,
    weather_code: Vec<u32>,
    temperature_2m_min: Vec<f64>,
    temperature_2m_max: Vec<f64>,
}

impl From<Answer> for Forecast {
    fn from(Answer { current, daily }: Answer) -> Self {
        let temperatures = daily.temperature_2m_min.into_iter().zip(daily.temperature_2m_max);
        let days = daily.time.into_iter().zip(daily.weather_code).zip(temperatures);
        Self {
            kind: Kind::of(current.weather_code),
            temperature: current.temperature_2m,
            humidity: current.relative_humidity_2m,
            daylight: current.is_day != 0,
            days: days
                .filter_map(|((date, code), (low, high))| {
                    Some(Day { date: date.parse().ok()?, kind: Kind::of(code), low, high })
                })
                .collect(),
        }
    }
}

/// The weather at a place, for a week. Blocking.
pub fn forecast(place: &Place) -> Result<Forecast, String> {
    let answer: Answer = ask(
        "https://api.open-meteo.com/v1/forecast",
        &[
            ("latitude", &place.latitude.to_string()),
            ("longitude", &place.longitude.to_string()),
            ("current", "temperature_2m,relative_humidity_2m,weather_code,is_day"),
            ("daily", "weather_code,temperature_2m_min,temperature_2m_max"),
            ("timezone", "auto"),
            ("forecast_days", "7"),
        ],
    )?;
    Ok(answer.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_answer() {
        let answer: Answer = serde_json::from_str(
            r#"{"latitude": 1.0, "current": {"time": "2026-03-26T22:30", "interval": 900,
                "temperature_2m": 21.6, "relative_humidity_2m": 75, "weather_code": 3,
                "is_day": 0}, "daily": {"time": ["2026-03-26", "2026-03-27"],
                "weather_code": [61, 95], "temperature_2m_min": [17.5, 18.0],
                "temperature_2m_max": [31.0, 28.2]}}"#,
        )
        .unwrap();
        let forecast = Forecast::from(answer);
        assert_eq!((forecast.kind, forecast.daylight), (Kind::Cloudy, false));
        assert_eq!((forecast.temperature, forecast.humidity), (21.6, 75.0));
        assert_eq!(forecast.days.len(), 2);
        assert_eq!(forecast.days[0].kind, Kind::Rain);
        assert_eq!(forecast.days[1].date.to_string(), "2026-03-27");
        assert_eq!((forecast.days[1].low, forecast.days[1].high), (18.0, 28.2));
    }

    #[test]
    fn knows_every_kind() {
        let kinds = [0, 2, 3, 45, 55, 81, 75, 86, 96].map(|code| Kind::of(code).name());
        assert_eq!(
            kinds,
            ["clear", "partly-cloudy", "cloudy", "fog", "rain", "rain", "snow", "snow", "storm"]
        );
    }
}
