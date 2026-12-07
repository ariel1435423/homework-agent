//! The two helper programs Mabat drives: mpv (plays video) and yt-dlp (finds it).
//!
//! Both are looked for next to Mabat itself first (that is how the Windows download
//! ships them), then on the PATH.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use tokio::process::Command;

use crate::model::{Video, page_url, url_encode};

#[derive(Clone, Debug, Default)]
pub struct Tools {
    pub mpv: Option<PathBuf>,
    pub ytdlp: Option<PathBuf>,
}

impl Tools {
    pub fn find() -> Self {
        Self {
            mpv: find_program("mpv"),
            ytdlp: find_program("yt-dlp"),
        }
    }

    pub fn missing(&self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if self.mpv.is_none() {
            missing.push("mpv");
        }
        if self.ytdlp.is_none() {
            missing.push("yt-dlp");
        }
        missing
    }

    /// Was yt-dlp shipped with Mabat (so Mabat may update it in place)?
    pub fn ytdlp_is_bundled(&self) -> bool {
        match (&self.ytdlp, app_dir()) {
            (Some(path), Some(dir)) => path.starts_with(dir),
            _ => false,
        }
    }

    /// PATH for the helper programs: their own folders first, so mpv finds our
    /// yt-dlp and yt-dlp finds the JavaScript runtime shipped beside it.
    pub fn path_env(&self) -> OsString {
        let mut dirs: Vec<PathBuf> = Vec::new();
        for tool in [&self.ytdlp, &self.mpv].into_iter().flatten() {
            if let Some(dir) = tool.parent()
                && !dirs.iter().any(|d| d == dir)
            {
                dirs.push(dir.to_path_buf());
            }
        }
        if let Some(existing) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&existing));
        }
        std::env::join_paths(dirs).unwrap_or_default()
    }
}

fn app_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}

fn find_program(name: &str) -> Option<PathBuf> {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(dir) = app_dir() {
        dirs.push(dir.join("bin"));
        dirs.push(dir);
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    dirs.into_iter().map(|d| d.join(&file)).find(|p| p.is_file())
}

/// A command that never flashes a console window on Windows.
pub fn quiet_command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.stdin(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

async fn run_ytdlp(tools: &Tools, args: &[String], limit: Duration) -> Result<String, String> {
    run_ytdlp_with(tools, args, limit, true).await
}

async fn run_ytdlp_with(tools: &Tools, args: &[String], limit: Duration, log_failure: bool) -> Result<String, String> {
    let program = tools.ytdlp.as_ref().ok_or("yt-dlp was not found")?;
    let mut command = quiet_command(program);
    command
        .args(args)
        .env("PATH", tools.path_env())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = tokio::time::timeout(limit, command.output())
        .await
        .map_err(|_| "The video site took too long to answer.".to_string())?
        .map_err(|e| format!("Could not run yt-dlp: {e}"))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if log_failure {
        log::warn!("yt-dlp {args:?} failed: {stderr}");
    }
    Err(friendly_error(&stderr))
}

/// The last `ERROR:` line of yt-dlp's output, without its prefixes.
pub fn friendly_error(stderr: &str) -> String {
    let line = stderr
        .lines()
        .rev()
        .find(|l| l.starts_with("ERROR:"))
        .or_else(|| stderr.lines().rev().find(|l| !l.trim().is_empty()))
        .unwrap_or("yt-dlp failed");
    let line = line.trim_start_matches("ERROR:").trim();
    // "[youtube] abc123: Video unavailable" -> "Video unavailable"
    let line = match line.strip_prefix('[').and_then(|l| l.split_once("] ")) {
        Some((_, rest)) => rest.split_once(": ").map(|(_, msg)| msg).unwrap_or(rest),
        None => line,
    };
    let mut text: String = line.chars().take(200).collect();
    if text.is_empty() {
        text = "yt-dlp failed".into();
    }
    text
}

fn listing_args(target: &str, first: usize, last: usize) -> Vec<String> {
    vec![
        target.to_string(),
        "--flat-playlist".into(),
        "--dump-single-json".into(),
        "--no-warnings".into(),
        "--playlist-items".into(),
        format!("{first}:{last}"),
    ]
}

/// YouTube's own "live now" search filter.
const LIVE_FILTER: &str = "EgJAAQ%253D%253D";

/// Search results number `first..=last` (1-based) for `query`. With `live_only`,
/// only broadcasts that are on air right now.
pub async fn search(tools: &Tools, query: &str, live_only: bool, first: usize, last: usize) -> Result<Vec<Video>, String> {
    let target = if live_only {
        format!("https://www.youtube.com/results?search_query={}&sp={LIVE_FILTER}", url_encode(query))
    } else {
        format!("ytsearch{last}:{query}")
    };
    let json = run_ytdlp(tools, &listing_args(&target, first, last), Duration::from_secs(40)).await?;
    Ok(parse_listing(&json)?.videos)
}

pub struct ChannelPage {
    /// The channel's real id (it may have been asked for by its `@handle`).
    pub id: String,
    pub name: String,
    pub videos: Vec<Video>,
}

/// A YouTube channel's uploads, newest first, numbers `first..=last` (1-based).
pub async fn channel_videos(tools: &Tools, channel_id: &str, first: usize, last: usize) -> Result<ChannelPage, String> {
    let target = format!("{}/videos", page_url(channel_id));
    let json = run_ytdlp(tools, &listing_args(&target, first, last), Duration::from_secs(60)).await?;
    let listing = parse_listing(&json)?;
    Ok(ChannelPage {
        id: listing.channel_id,
        name: listing.channel,
        videos: listing.videos,
    })
}

/// Everything yt-dlp knows about one address, as JSON, without downloading it.
/// Fails (quietly: this is routine) when a channel is not broadcasting.
pub async fn describe(tools: &Tools, url: &str) -> Result<String, String> {
    let args = [url, "--dump-single-json", "--no-warnings", "--skip-download", "--no-playlist"].map(String::from);
    run_ytdlp_with(tools, &args, Duration::from_secs(45), false).await
}

pub struct Listing {
    pub channel: String,
    pub channel_id: String,
    pub videos: Vec<Video>,
}

/// Read yt-dlp's `--flat-playlist --dump-single-json` output.
pub fn parse_listing(json: &str) -> Result<Listing, String> {
    let root: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("Unreadable answer from yt-dlp: {e}"))?;
    let text = |v: &serde_json::Value, key: &str| v.get(key).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let list_channel = text(&root, "channel");
    let list_channel_id = text(&root, "channel_id");
    let mut videos = Vec::new();
    for entry in root.get("entries").and_then(|e| e.as_array()).into_iter().flatten() {
        let id = text(entry, "id");
        // Channels and playlists also show up in searches; only videos can be played.
        let is_video = entry.get("ie_key").and_then(|k| k.as_str()).is_none_or(|k| k == "Youtube");
        if id.len() != 11 || !is_video {
            continue;
        }
        let mut video = Video::youtube(&id);
        video.title = text(entry, "title");
        video.channel = Some(text(entry, "channel"))
            .filter(|c| !c.is_empty())
            .or_else(|| Some(text(entry, "uploader")).filter(|c| !c.is_empty()))
            .unwrap_or_else(|| list_channel.clone());
        video.channel_id = Some(text(entry, "channel_id"))
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| list_channel_id.clone());
        video.duration = entry.get("duration").and_then(|d| d.as_f64()).unwrap_or(0.0) as u32;
        video.views = entry.get("view_count").and_then(|v| v.as_u64());
        video.published = entry
            .get("timestamp")
            .and_then(|t| t.as_i64())
            .or_else(|| entry.get("release_timestamp").and_then(|t| t.as_i64()));
        video.live = matches!(entry.get("live_status").and_then(|s| s.as_str()), Some("is_live"));
        if video.title.is_empty() || video.title == "[Private video]" || video.title == "[Deleted video]" {
            continue;
        }
        videos.push(video);
    }
    Ok(Listing {
        channel: list_channel,
        channel_id: list_channel_id,
        videos,
    })
}

pub async fn ytdlp_version(tools: &Tools) -> Option<String> {
    let out = run_ytdlp(tools, &["--version".to_string()], Duration::from_secs(30)).await.ok()?;
    Some(out.trim().to_string())
}

pub async fn mpv_version(tools: &Tools) -> Option<String> {
    let program = tools.mpv.as_ref()?;
    let mut command = quiet_command(program);
    command.arg("--version").stdout(Stdio::piped()).stderr(Stdio::null());
    let output = tokio::time::timeout(Duration::from_secs(15), command.output()).await.ok()?.ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    // "mpv 0.37.0 Copyright ..." -> "0.37.0"
    text.split_whitespace().nth(1).map(str::to_string)
}

/// Ask yt-dlp to replace itself with the newest release. Returns a one-line summary.
pub async fn update_ytdlp(tools: &Tools) -> Result<String, String> {
    let out = run_ytdlp(tools, &["--update".to_string()], Duration::from_secs(180)).await?;
    let summary = out.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("Done").trim();
    Ok(summary.to_string())
}

/// The yt-dlp format selector for a quality cap (in lines).
///
/// With `efficient`, H.264 is preferred up to 1080p because every graphics card
/// decodes it in hardware; above that YouTube only offers VP9 and AV1, and VP9 is
/// the one most cards can decode. Every selector ends in fallbacks so that other
/// sites (which often have a single combined stream) still play.
pub fn format_selector(quality: u32, efficient: bool, audio_only: bool) -> String {
    if audio_only {
        return "bestaudio/best".to_string();
    }
    let q = quality.clamp(144, 4320);
    let any = format!("bestvideo[height<=?{q}]+bestaudio/best[height<=?{q}]/best");
    if !efficient {
        return any;
    }
    let codec = if q <= 1080 { "avc1" } else { "vp09" };
    format!("bestvideo[height<=?{q}][vcodec^={codec}]+bestaudio/{any}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEARCH: &str = r#"{"_type":"playlist","id":"lofi","entries":[
        {"_type":"url","ie_key":"Youtube","id":"rFZHOHl-L8A","url":"https://www.youtube.com/watch?v=rFZHOHl-L8A",
         "title":"lofi hip hop radio","channel":"Lofi Girl","channel_id":"UCSJ4gkVC6NrvII8umztf0Ow",
         "duration":null,"view_count":null,"live_status":"is_live","timestamp":null},
        {"_type":"url","ie_key":"Youtube","id":"n61ULEU7CO0","title":"Best of lofi 2021","channel":"Lofi Girl",
         "channel_id":"UCSJ4gkVC6NrvII8umztf0Ow","duration":22258.0,"view_count":59171922,"live_status":null},
        {"_type":"url","ie_key":"YoutubeTab","id":"UCSJ4gkVC6NrvII8umztf0Ow","title":"Lofi Girl"},
        {"_type":"url","ie_key":"Youtube","id":"aaaaaaaaaaa","title":"[Private video]"}
    ]}"#;

    #[test]
    fn reads_search_results() {
        let listing = parse_listing(SEARCH).unwrap();
        assert_eq!(listing.videos.len(), 2);
        let live = &listing.videos[0];
        assert!(live.live);
        assert_eq!((live.duration, live.views), (0, None));
        let video = &listing.videos[1];
        assert_eq!(video.url, "https://www.youtube.com/watch?v=n61ULEU7CO0");
        assert_eq!((video.duration, video.views), (22258, Some(59_171_922)));
        assert_eq!(video.channel_id, "UCSJ4gkVC6NrvII8umztf0Ow");
    }

    #[test]
    fn channel_entries_inherit_the_channel() {
        let json = r#"{"channel":"Lofi Girl","channel_id":"UCSJ4gkVC6NrvII8umztf0Ow","entries":[
            {"ie_key":"Youtube","id":"lTRiuFIWV54","title":"1 A.M Study Session","duration":3674,"view_count":5}]}"#;
        let listing = parse_listing(json).unwrap();
        assert_eq!(listing.channel, "Lofi Girl");
        assert_eq!(listing.channel_id, "UCSJ4gkVC6NrvII8umztf0Ow");
        assert_eq!(listing.videos[0].channel, "Lofi Girl");
        assert_eq!(listing.videos[0].channel_id, "UCSJ4gkVC6NrvII8umztf0Ow");
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_listing("not json").is_err());
        assert!(parse_listing("{}").unwrap().videos.is_empty());
    }

    #[test]
    fn picks_formats() {
        assert_eq!(format_selector(720, false, true), "bestaudio/best");
        assert_eq!(
            format_selector(720, false, false),
            "bestvideo[height<=?720]+bestaudio/best[height<=?720]/best"
        );
        assert!(format_selector(1080, true, false).starts_with("bestvideo[height<=?1080][vcodec^=avc1]+bestaudio/"));
        assert!(format_selector(2160, true, false).starts_with("bestvideo[height<=?2160][vcodec^=vp09]+bestaudio/"));
    }

    #[test]
    fn shortens_errors() {
        let stderr = "WARNING: something\nERROR: [youtube] abc: Video unavailable. This video is private\n";
        assert_eq!(friendly_error(stderr), "Video unavailable. This video is private");
        assert_eq!(friendly_error("ERROR: Unable to download webpage"), "Unable to download webpage");
        assert_eq!(friendly_error(""), "yt-dlp failed");
    }
}
