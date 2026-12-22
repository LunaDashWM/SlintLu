//! A song's lyrics, timed when they can be, from [LRCLIB](https://lrclib.net) (no account
//! needed), asked for with `curl`. Lyrics that were found are kept under
//! `$XDG_CACHE_HOME/slintlu/lyrics`.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::util::xdg;

const USER_AGENT: &str = "SlintLu (https://github.com/LunaDashWM/SlintLu)";
/// How far, in seconds, a search result's length may be from the song's.
const LENGTH_TOLERANCE: f64 = 10.0;

/// A song to find lyrics for.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// In seconds; 0 when unknown.
    pub length: f64,
}

/// A line of lyrics.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// When it is sung, in seconds from the start; 0 in lyrics that are not timed.
    pub time: f64,
    pub text: String,
}

/// A song's lyrics, in order.
#[derive(Clone, Debug, PartialEq)]
pub struct Lyrics {
    pub lines: Vec<Line>,
    /// Whether the lines are timed.
    pub synced: bool,
}

/// A song as LRCLIB knows it; also what is cached.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    instrumental: bool,
    #[serde(default)]
    plain_lyrics: Option<String>,
    #[serde(default)]
    synced_lyrics: Option<String>,
}

impl Record {
    fn synced(&self) -> bool {
        self.synced_lyrics.as_deref().is_some_and(|s| !s.trim().is_empty())
    }

    fn plain(&self) -> bool {
        self.plain_lyrics.as_deref().is_some_and(|s| !s.trim().is_empty())
    }

    /// Its lyrics: the timed ones, else the plain ones; `None` for an instrumental or when it
    /// has neither.
    fn lyrics(&self) -> Option<Lyrics> {
        if self.instrumental {
            return None;
        }
        if let Some(lines) = self.synced_lyrics.as_deref().map(parse_lrc)
            && !lines.is_empty()
        {
            return Some(Lyrics { lines, synced: true });
        }
        let plain = self.plain_lyrics.as_deref()?.trim();
        (!plain.is_empty()).then(|| Lyrics {
            lines: plain
                .lines()
                .map(|text| Line { time: 0.0, text: text.trim().to_string() })
                .collect(),
            synced: false,
        })
    }
}

/// Reads a `[mm:ss.xx]` timestamp (`[mm:ss]`, `[mm:ss.xxx]` and `[mm:ss:xx]` too) into seconds.
fn timestamp(tag: &str) -> Option<f64> {
    let (minutes, rest) = tag.split_once(':')?;
    let minutes: u32 = minutes.trim().parse().ok()?;
    // "ss:xx" is read as "ss.xx".
    let seconds: f64 = rest.trim().replacen(':', ".", 1).parse().ok()?;
    (0.0..60.0).contains(&seconds).then(|| f64::from(minutes) * 60.0 + seconds)
}

/// Takes the word timings of enhanced LRC (`<00:12.34>`) out of a line.
fn without_word_times(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        match rest[start..].find('>') {
            Some(end) if timestamp(&rest[start + 1..start + end]).is_some() => {
                out.push_str(&rest[..start]);
                rest = &rest[start + end + 1..];
            }
            _ => {
                out.push_str(&rest[..=start]);
                rest = &rest[start + 1..];
            }
        }
    }
    out.push_str(rest);
    // Word timings leave doubled spaces.
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The timed lines of LRC, by time. A line may carry several timestamps; tags such as
/// `[ar:…]` are skipped, except `[offset:±ms]`, which moves every line.
pub fn parse_lrc(lrc: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut offset = 0.0;
    for row in lrc.lines() {
        let mut rest = row.trim();
        let mut times = Vec::new();
        while let Some(tag) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            let (tag, after) = tag;
            match timestamp(tag) {
                Some(time) => times.push(time),
                None => {
                    if let Some(ms) = tag.strip_prefix("offset:")
                        && let Ok(ms) = ms.trim().parse::<f64>()
                    {
                        // A positive offset shows lines sooner.
                        offset = ms / 1000.0;
                    }
                }
            }
            rest = after.trim_start();
        }
        let text = without_word_times(rest);
        lines.extend(times.into_iter().map(|time| Line { time, text: text.clone() }));
    }
    for line in &mut lines {
        line.time = (line.time - offset).max(0.0);
    }
    lines.sort_by(|a, b| a.time.total_cmp(&b.time));
    lines
}

/// Asks LRCLIB's `path` with `query` for JSON. `None` when it answers that there is no such
/// song. Blocking.
fn ask<T: for<'de> Deserialize<'de>>(
    path: &str,
    query: &[(&str, &str)],
) -> Result<Option<T>, String> {
    let url = format!("https://lrclib.net{path}");
    let mut curl = Command::new("curl");
    curl.args(["--silent", "--get", "--proto", "=https", "--user-agent", USER_AGENT]);
    curl.args(["--max-time", "20", "--max-filesize", "2000000"]);
    // The status follows the answer.
    curl.args(["--write-out", "%{http_code}"]);
    for (name, value) in query {
        curl.arg("--data-urlencode").arg(format!("{name}={value}"));
    }
    let output = curl
        .args(["--", &url])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("curl: {e}"))?;
    if !output.status.success() {
        return Err(format!("{url}: curl failed ({})", output.status));
    }
    let split = output.stdout.len().saturating_sub(3);
    let (body, status) = output.stdout.split_at(split);
    match status {
        b"200" => serde_json::from_slice(body).map(Some).map_err(|e| format!("{url}: {e}")),
        b"404" => Ok(None),
        _ => Err(format!("{url}: HTTP {}", String::from_utf8_lossy(status))),
    }
}

/// The search result that fits `track` best: of those whose length is near, the timed ones
/// first, then the nearest length.
fn best(track: &Track, records: Vec<Record>) -> Option<Record> {
    let distance = |r: &Record| match (track.length > 0.0, r.duration) {
        (true, Some(d)) => (d - track.length).abs(),
        _ => 0.0,
    };
    records
        .into_iter()
        .filter(|r| (r.synced() || r.plain()) && distance(r) <= LENGTH_TOLERANCE)
        .min_by(|a, b| b.synced().cmp(&a.synced()).then(distance(a).total_cmp(&distance(b))))
}

/// Asks LRCLIB for `track`: exactly by title, artist, album and length, else by search.
fn record(track: &Track) -> Result<Option<Record>, String> {
    if track.length > 0.0 {
        let length = track.length.round().to_string();
        let exact: Option<Record> = ask(
            "/api/get",
            &[
                ("track_name", &track.title),
                ("artist_name", &track.artist),
                ("album_name", &track.album),
                ("duration", &length),
            ],
        )?;
        if let Some(record) = exact.filter(|r| r.instrumental || r.synced() || r.plain()) {
            return Ok(Some(record));
        }
    }
    let mut query = vec![("track_name", track.title.as_str())];
    if !track.artist.is_empty() {
        query.push(("artist_name", &track.artist));
    }
    let found: Option<Vec<Record>> = ask("/api/search", &query)?;
    Ok(found.and_then(|records| best(track, records)))
}

/// Where lyrics found for `track` are kept.
fn cache_path(track: &Track) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    (&track.title, &track.artist, &track.album, track.length.round() as i64).hash(&mut hasher);
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| xdg::home_dir().join(".cache"))
        .join("slintlu/lyrics")
        .join(format!("{:016x}.json", hasher.finish()))
}

fn keep(path: &PathBuf, record: &Record) -> Result<(), String> {
    let dir = path.parent().ok_or("no cache directory")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let json = serde_json::to_vec(record).map_err(|e| e.to_string())?;
    let partial = path.with_extension(format!("{}.part", std::process::id()));
    std::fs::write(&partial, json).map_err(|e| e.to_string())?;
    std::fs::rename(&partial, path).map_err(|e| e.to_string())
}

/// The lyrics of `track`, from the cache or LRCLIB. `None` when there are none (or it is an
/// instrumental). Blocking.
pub fn find(track: &Track) -> Result<Option<Lyrics>, String> {
    let path = cache_path(track);
    if let Some(record) =
        std::fs::read(&path).ok().and_then(|json| serde_json::from_slice::<Record>(&json).ok())
    {
        return Ok(record.lyrics());
    }
    let Some(record) = record(track)? else { return Ok(None) };
    if let Err(e) = keep(&path, &record) {
        log::debug!("lyrics: could not keep {}: {e}", path.display());
    }
    Ok(record.lyrics())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn times(lines: &[Line]) -> Vec<(f64, &str)> {
        lines.iter().map(|l| (l.time, l.text.as_str())).collect()
    }

    #[test]
    fn reads_timestamps() {
        assert_eq!(timestamp("01:02.50"), Some(62.5));
        assert_eq!(timestamp("00:07"), Some(7.0));
        assert_eq!(timestamp("10:00.125"), Some(600.125));
        assert_eq!(timestamp("00:03:20"), Some(3.2));
        assert_eq!(timestamp("ar:Someone"), None);
        assert_eq!(timestamp("00:75.00"), None);
    }

    #[test]
    fn parses_lrc_by_time() {
        let lines = parse_lrc(
            "[ar:Someone]\n[ti:A Song]\n[length: 03:20]\n\
             [00:12.00]First\n[00:05.50][00:20.25] Chorus \n[00:15.00]\n\
             not timed\n[00:01.00]Start",
        );
        assert_eq!(
            times(&lines),
            [(1.0, "Start"), (5.5, "Chorus"), (12.0, "First"), (15.0, ""), (20.25, "Chorus")]
        );
    }

    #[test]
    fn keeps_the_order_of_lines_at_the_same_time() {
        let lines = parse_lrc("[00:02.00]one\n[00:02.00]two\n[00:01.00]zero");
        assert_eq!(times(&lines), [(1.0, "zero"), (2.0, "one"), (2.0, "two")]);
    }

    #[test]
    fn applies_the_offset() {
        let lines = parse_lrc("[offset:+500]\n[00:00.20]a\n[00:10.00]b");
        assert_eq!(times(&lines), [(0.0, "a"), (9.5, "b")]);
        let lines = parse_lrc("[offset:-1000]\n[00:10.00]b");
        assert_eq!(times(&lines), [(11.0, "b")]);
    }

    #[test]
    fn drops_word_timings() {
        let lines = parse_lrc("[00:01.00]<00:01.00> Hello <00:01.50> world <3");
        assert_eq!(times(&lines), [(1.0, "Hello world <3")]);
    }

    #[test]
    fn falls_back_to_plain_lyrics() {
        let record: Record = serde_json::from_str(
            r#"{"id": 1, "duration": 200.0, "instrumental": false,
                "plainLyrics": "one\n two\n\nthree", "syncedLyrics": null}"#,
        )
        .unwrap();
        let lyrics = record.lyrics().unwrap();
        assert!(!lyrics.synced);
        assert_eq!(times(&lyrics.lines), [(0.0, "one"), (0.0, "two"), (0.0, ""), (0.0, "three")]);

        let record: Record =
            serde_json::from_str(r#"{"instrumental": true, "plainLyrics": "la"}"#).unwrap();
        assert_eq!(record.lyrics(), None);
    }

    #[test]
    fn picks_the_best_search_result() {
        let track =
            Track { title: "t".into(), artist: "a".into(), album: String::new(), length: 200.0 };
        let record = |duration: f64, synced: bool| Record {
            duration: Some(duration),
            plain_lyrics: Some("plain".into()),
            synced_lyrics: synced.then(|| "[00:01.00]timed".into()),
            ..Record::default()
        };
        let found =
            best(&track, vec![record(201.0, false), record(205.0, true), record(260.0, true)]);
        assert_eq!(found.and_then(|r| r.duration), Some(205.0));
        let found = best(&track, vec![record(260.0, true)]);
        assert!(found.is_none());
    }
}
