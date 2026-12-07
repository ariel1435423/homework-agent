//! Runs mpv as a separate program and talks to it over its JSON IPC channel
//! (a named pipe on Windows, a socket elsewhere).
//!
//! mpv owns the video window. That keeps Mabat's own window cheap, and it means
//! video is decoded by the graphics card straight into mpv's window.

use std::{
    process::Stdio,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    process::Child,
    sync::mpsc::{UnboundedSender, unbounded_channel},
};

use crate::tools::{Tools, quiet_command};

/// Reply id used for the position poll.
const POSITION_REQUEST: u64 = 1;

/// Properties mpv reports whenever they change.
const OBSERVED: &[&str] = &[
    "pause",
    "duration",
    "volume",
    "mute",
    "fullscreen",
    "playlist-pos",
    "paused-for-cache",
    "media-title",
    "idle-active",
];

#[derive(Clone, Debug)]
pub struct Launch {
    pub url: String,
    pub format: String,
    pub volume: u8,
    pub fullscreen: bool,
    /// mpv's screen number.
    pub screen: Option<u32>,
    pub audio_only: bool,
    /// The sponsor-skipping script to load, if that is switched on.
    pub skip_script: Option<String>,
}

#[derive(Debug)]
pub enum MpvEvent {
    Property { name: String, value: Value },
    Position(f64),
    FileLoaded,
    /// A seek or a new file started producing pictures.
    Restarted,
    EndFile { reason: String },
    /// Something mpv or its yt-dlp helper complained about.
    Problem(String),
    /// mpv is gone (finished, closed by the user, or crashed).
    Closed,
}

pub struct Mpv {
    commands: UnboundedSender<String>,
    // Dropping this stops mpv (`kill_on_drop`).
    _child: Child,
}

static NEXT_PIPE: AtomicU32 = AtomicU32::new(0);

fn pipe_path() -> String {
    let n = NEXT_PIPE.fetch_add(1, Ordering::Relaxed);
    let name = format!("mabat-mpv-{}-{n}", std::process::id());
    if cfg!(windows) {
        format!(r"\\.\pipe\{name}")
    } else {
        let dir = dirs::runtime_dir().unwrap_or_else(std::env::temp_dir);
        dir.join(format!("{name}.sock")).to_string_lossy().into_owned()
    }
}

/// The command line for one playback session.
pub fn arguments(launch: &Launch, pipe: &str) -> Vec<String> {
    let mut args = vec![
        // Ignore any personal mpv setup: this player must behave the same everywhere.
        "--no-config".to_string(),
        "--no-terminal".into(),
        format!("--input-ipc-server={pipe}"),
        // Mabat listens for the media keys itself; two listeners would toggle twice.
        "--input-media-keys=no".into(),
        // Decode in the graphics card whenever it can.
        "--hwdec=auto-safe".into(),
        format!("--ytdl-format={}", launch.format),
        format!("--volume={}", launch.volume.min(100)),
        "--volume-max=100".into(),
        // Keep at most this much video in memory ahead of and behind the picture.
        "--demuxer-max-bytes=64MiB".into(),
        "--demuxer-max-back-bytes=16MiB".into(),
        "--save-position-on-quit=no".into(),
        "--keep-open=no".into(),
        "--title=${media-title} - Mabat".into(),
        "--osd-playing-msg=${media-title}".into(),
        "--osd-duration=2500".into(),
        "--cursor-autohide=1000".into(),
    ];
    // Troubleshooting: `MABAT_MPV_LOG=<file>` makes the player keep a detailed log.
    if let Some(log) = std::env::var_os("MABAT_MPV_LOG") {
        args.push(format!("--log-file={}", log.to_string_lossy()));
    }
    if let Some(script) = &launch.skip_script {
        args.push(format!("--script={script}"));
    }
    if launch.audio_only {
        args.push("--vid=no".into());
        args.push("--force-window=no".into());
    } else {
        // Show the window at once, so there is something to see while the video is found.
        args.push("--force-window=immediate".into());
        if let Some(screen) = launch.screen {
            args.push(format!("--screen={screen}"));
            args.push(format!("--fs-screen={screen}"));
        }
        if launch.fullscreen {
            args.push("--fs".into());
        }
    }
    args.push("--".into());
    args.push(launch.url.clone());
    args
}

impl Mpv {
    /// Start mpv and connect to it. Events arrive on `events`, tagged with `session`
    /// so the receiver can ignore stragglers from an earlier player.
    pub async fn start(
        tools: &Tools,
        launch: &Launch,
        low_power: bool,
        session: u64,
        events: UnboundedSender<(u64, MpvEvent)>,
    ) -> Result<Self, String> {
        let program = tools.mpv.as_ref().ok_or("mpv was not found")?;
        let pipe = pipe_path();
        let mut command = quiet_command(program);
        command
            .args(arguments(launch, &pipe))
            .env("PATH", tools.path_env())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = command.spawn().map_err(|e| format!("Could not start mpv: {e}"))?;

        // mpv creates the pipe a moment after it starts.
        let mut connection = None;
        for _ in 0..80 {
            if let Ok(Some(status)) = child.try_wait() {
                return Err(format!("mpv stopped right away ({status})."));
            }
            match connect(&pipe).await {
                Ok(c) => {
                    connection = Some(c);
                    break;
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
        let (reader, mut writer) = connection.ok_or("mpv did not answer.")?;

        let (commands, mut outgoing) = unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(line) = outgoing.recv().await {
                if writer.write_all(line.as_bytes()).await.is_err() || writer.write_all(b"\n").await.is_err() {
                    break;
                }
            }
        });
        tokio::spawn(async move {
            let mut lines = BufReader::new(reader).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(event) = parse_line(&line)
                    && events.send((session, event)).is_err()
                {
                    return;
                }
            }
            let _ = events.send((session, MpvEvent::Closed));
        });

        let mpv = Self {
            commands,
            _child: child,
        };
        for (i, name) in OBSERVED.iter().enumerate() {
            mpv.command(json!(["observe_property", i + 1, name]));
        }
        mpv.command(json!(["request_log_messages", "error"]));
        if low_power && !launch.audio_only {
            // Cheap scaling and no extra picture processing. Older mpv versions do
            // not have this profile; they answer with an error and carry on.
            mpv.command(json!(["apply-profile", "fast"]));
        }
        Ok(mpv)
    }

    pub fn command(&self, args: Value) {
        let _ = self.commands.send(json!({ "command": args }).to_string());
    }

    pub fn set(&self, property: &str, value: Value) {
        self.command(json!(["set_property", property, value]));
    }

    /// Ask where playback is; the answer arrives as `MpvEvent::Position`.
    pub fn poll_position(&self) {
        let _ = self
            .commands
            .send(json!({ "command": ["get_property", "time-pos"], "request_id": POSITION_REQUEST }).to_string());
    }
}

type Reader = Box<dyn AsyncRead + Unpin + Send>;
type Writer = Box<dyn AsyncWrite + Unpin + Send>;

#[cfg(unix)]
async fn connect(pipe: &str) -> std::io::Result<(Reader, Writer)> {
    let stream = tokio::net::UnixStream::connect(pipe).await?;
    let (reader, writer) = stream.into_split();
    Ok((Box::new(reader), Box::new(writer)))
}

#[cfg(windows)]
async fn connect(pipe: &str) -> std::io::Result<(Reader, Writer)> {
    let client = tokio::net::windows::named_pipe::ClientOptions::new().open(pipe)?;
    let (reader, writer) = tokio::io::split(client);
    Ok((Box::new(reader), Box::new(writer)))
}

/// Turn one line from mpv into an event, if it is one we care about.
pub fn parse_line(line: &str) -> Option<MpvEvent> {
    let msg: Value = serde_json::from_str(line).ok()?;
    if msg.get("request_id").and_then(Value::as_u64) == Some(POSITION_REQUEST) {
        return msg.get("data").and_then(Value::as_f64).map(MpvEvent::Position);
    }
    match msg.get("event")?.as_str()? {
        "property-change" => Some(MpvEvent::Property {
            name: msg.get("name")?.as_str()?.to_string(),
            value: msg.get("data").cloned().unwrap_or(Value::Null),
        }),
        "file-loaded" => Some(MpvEvent::FileLoaded),
        "playback-restart" => Some(MpvEvent::Restarted),
        "end-file" => Some(MpvEvent::EndFile {
            reason: msg.get("reason").and_then(Value::as_str).unwrap_or("").to_string(),
        }),
        "log-message" => {
            let text = msg.get("text")?.as_str()?.trim();
            let prefix = msg.get("prefix").and_then(Value::as_str).unwrap_or("");
            (!text.is_empty()).then(|| MpvEvent::Problem(format!("{prefix}: {text}")))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch() -> Launch {
        Launch {
            url: "https://www.youtube.com/watch?v=lTRiuFIWV54".into(),
            format: "best".into(),
            volume: 80,
            fullscreen: true,
            screen: Some(1),
            audio_only: false,
            skip_script: None,
        }
    }

    #[test]
    fn fullscreen_on_the_chosen_screen() {
        let args = arguments(&launch(), "/tmp/pipe");
        assert!(args.contains(&"--fs".to_string()));
        assert!(args.contains(&"--fs-screen=1".to_string()));
        assert!(args.contains(&"--screen=1".to_string()));
        assert!(args.contains(&"--input-ipc-server=/tmp/pipe".to_string()));
        // The link comes last, after "--", so it can never be read as an option.
        assert_eq!(&args[args.len() - 2..], ["--", "https://www.youtube.com/watch?v=lTRiuFIWV54"]);
    }

    #[test]
    fn audio_only_opens_no_window() {
        let mut l = launch();
        l.audio_only = true;
        let args = arguments(&l, "p");
        assert!(args.contains(&"--vid=no".to_string()));
        assert!(args.contains(&"--force-window=no".to_string()));
        assert!(!args.iter().any(|a| a == "--fs" || a.starts_with("--fs-screen")));
    }

    #[test]
    fn reads_mpv_messages() {
        assert!(matches!(
            parse_line(r#"{"event":"property-change","id":1,"name":"pause","data":true}"#),
            Some(MpvEvent::Property { name, value }) if name == "pause" && value == Value::Bool(true)
        ));
        assert!(matches!(
            parse_line(r#"{"request_id":1,"error":"success","data":12.5}"#),
            Some(MpvEvent::Position(p)) if p == 12.5
        ));
        // A reply to some other command is not a position.
        assert!(parse_line(r#"{"request_id":0,"error":"success","data":3.0}"#).is_none());
        assert!(matches!(
            parse_line(r#"{"event":"end-file","reason":"error","file_error":"loading failed"}"#),
            Some(MpvEvent::EndFile { reason }) if reason == "error"
        ));
        assert!(matches!(
            parse_line(r#"{"event":"log-message","prefix":"ytdl_hook","level":"error","text":"ERROR: nope\n"}"#),
            Some(MpvEvent::Problem(text)) if text == "ytdl_hook: ERROR: nope"
        ));
        assert!(parse_line("garbage").is_none());
        assert!(parse_line(r#"{"event":"idle"}"#).is_none());
    }
}
