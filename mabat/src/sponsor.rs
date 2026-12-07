//! Sponsor segments inside videos ("this video is brought to you by..."), from the
//! community database SponsorBlock, so the player can jump over them.
//!
//! Only the first four characters of a hash of the video id are sent, so the
//! service cannot tell which video is being watched.

use sha2::{Digest, Sha256};

/// Start and end, in seconds.
pub type Segment = (f64, f64);

const CATEGORIES: &str = r#"["sponsor","selfpromo"]"#;
/// The name mpv gives the helper script (its file name without ".lua").
pub const SCRIPT_NAME: &str = "mabat_skip";

/// The mpv script that does the skipping. It runs inside the player, so skipping
/// works without Mabat having to watch the clock.
pub const SCRIPT: &str = r#"-- Written by Mabat on every start; changes here are lost.
local utils = require 'mp.utils'
local by_video = {}
local current = nil

local function video_id()
    local path = mp.get_property('path') or ''
    return path:match('[?&]v=([%w_%-]+)') or path
end

mp.register_script_message('mabat-segments', function(id, json)
    by_video[id] = utils.parse_json(json)
end)

mp.register_event('start-file', function()
    current = video_id()
end)

mp.observe_property('time-pos', 'number', function(_, t)
    if not t then return end
    if not current then current = video_id() end
    local segments = by_video[current]
    if not segments then return end
    for _, s in ipairs(segments) do
        if t >= s[1] and t < s[2] - 1 then
            mp.set_property_number('time-pos', s[2])
            mp.osd_message('Skipped a sponsor segment', 2)
            return
        end
    end
end)
"#;

pub fn hash_prefix(video_id: &str) -> String {
    let digest = Sha256::digest(video_id.as_bytes());
    format!("{:02x}{:02x}", digest[0], digest[1])
}

/// Segments to skip in `video_id`. Any failure just means "none".
pub async fn segments(http: &reqwest::Client, video_id: &str) -> Vec<Segment> {
    let url = format!("https://sponsor.ajay.app/api/skipSegments/{}", hash_prefix(video_id));
    let response = match http.get(url).query(&[("categories", CATEGORIES)]).send().await {
        Ok(r) if r.status().is_success() => r,
        // 404 is the normal answer for "nothing known".
        Ok(_) => return Vec::new(),
        Err(e) => {
            log::warn!("sponsor segments unavailable: {e}");
            return Vec::new();
        }
    };
    match response.text().await {
        Ok(json) => parse(&json, video_id),
        Err(_) => Vec::new(),
    }
}

/// Pick this video's segments out of the answer (which covers every video sharing
/// the hash prefix), sorted and with overlaps joined.
pub fn parse(json: &str, video_id: &str) -> Vec<Segment> {
    let Ok(serde_json::Value::Array(videos)) = serde_json::from_str(json) else {
        return Vec::new();
    };
    let mut found: Vec<Segment> = videos
        .iter()
        .filter(|v| v.get("videoID").and_then(|id| id.as_str()) == Some(video_id))
        .flat_map(|v| v.get("segments").and_then(|s| s.as_array()).cloned().unwrap_or_default())
        .filter(|s| s.get("actionType").and_then(|a| a.as_str()).is_none_or(|a| a == "skip"))
        .filter_map(|s| {
            let pair = s.get("segment")?.as_array()?;
            let (start, end) = (pair.first()?.as_f64()?, pair.get(1)?.as_f64()?);
            (end > start && start >= 0.0).then_some((start, end))
        })
        .collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut joined: Vec<Segment> = Vec::new();
    for segment in found {
        match joined.last_mut() {
            Some(last) if segment.0 <= last.1 => last.1 = last.1.max(segment.1),
            _ => joined.push(segment),
        }
    }
    joined
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_like_the_service_expects() {
        // sha256("lTRiuFIWV54") starts with these four characters.
        assert_eq!(hash_prefix("lTRiuFIWV54").len(), 4);
        assert_eq!(hash_prefix("abc"), "ba78");
    }

    #[test]
    fn keeps_only_this_videos_skips() {
        let json = r#"[
          {"videoID":"other000000","segments":[{"actionType":"skip","segment":[1,2]}]},
          {"videoID":"mine0000000","segments":[
             {"category":"sponsor","actionType":"skip","segment":[100.5,130]},
             {"category":"sponsor","actionType":"mute","segment":[300,310]},
             {"category":"selfpromo","actionType":"skip","segment":[10,20]},
             {"category":"sponsor","actionType":"skip","segment":[125,140.25]},
             {"category":"sponsor","actionType":"skip","segment":[50,50]}
          ]}
        ]"#;
        assert_eq!(parse(json, "mine0000000"), vec![(10.0, 20.0), (100.5, 140.25)]);
        assert!(parse(json, "missing0000").is_empty());
        assert!(parse("Not Found", "mine0000000").is_empty());
    }
}
