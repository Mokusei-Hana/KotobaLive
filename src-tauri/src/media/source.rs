use super::*;
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub(super) fn key(value: &impl Serialize) -> AppResult<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

#[cfg(test)]
pub(super) fn runtime(name: &str) -> AppResult<PathBuf> {
    std::env::var_os("KOTOBA_TEST_MEDIA_DIR")
        .map(|dir| PathBuf::from(dir).join(name))
        .ok_or_else(|| invalid("Set KOTOBA_TEST_MEDIA_DIR to the unpacked media runtime"))
}

#[cfg(not(test))]
pub(super) fn runtime(name: &str) -> AppResult<PathBuf> {
    let root = component::root();
    let path = root.join("current").join(name);
    if !root.join("enabled").is_file() || !path.is_file() {
        return Err(AppError::NotFound(format!(
            "请在设置中启用或修复本地媒体组件（{name}）"
        )));
    }
    Ok(path)
}

fn command(name: &str) -> AppResult<Command> {
    let mut c = Command::new(runtime(name)?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x08000000);
    }
    c.args([
        "-v","error","-protocol_whitelist","file","-format_whitelist",
        "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,flv,mpeg,mpegts,mp3,wav,flac,aac,ogg,asf,aiff,ac3,opus",
    ]);
    Ok(c)
}

// Drain stdout concurrently so a full pipe cannot prevent cancellation or timeout.
fn capture(cmd: &mut Command, stop: Option<&AtomicBool>) -> AppResult<Vec<u8>> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut pipe = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes).map(|_| bytes)
    });
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if stop.is_some_and(|s| s.load(Ordering::Acquire))
            || start.elapsed() > Duration::from_secs(30)
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(AppError::Internal(
                "Media process interrupted or timed out".into(),
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if !status.success() {
        return Err(invalid("Unsupported or damaged media stream"));
    }
    Ok(reader
        .join()
        .map_err(|_| AppError::Internal("Media pipe closed".into()))??)
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Track {
    pub index: u32,
    pub codec: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub channels: u32,
    pub sample_rate: u32,
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Media {
    pub id: String,
    pub path: String,
    pub duration_ms: u64,
    pub format: String,
    pub video_codec: Option<String>,
    pub width: u32,
    pub height: u32,
    pub tracks: Vec<Track>,
}
pub(super) fn identity(path: &Path) -> AppResult<String> {
    let m = path.metadata()?;
    if !m.is_file() {
        return Err(invalid("Expected a local file"));
    }
    key(&(path, m.len(), m.modified()?))
}
impl Media {
    pub fn check(&self, track: u32) -> AppResult<()> {
        if !self.tracks.iter().any(|t| t.index == track) {
            return Err(invalid("Unknown audio stream"));
        }
        if self.id != identity(Path::new(&self.path))? {
            return Err(invalid("Media changed, import again"));
        }
        Ok(())
    }
    pub fn probe(path: String) -> AppResult<Self> {
        let p = Path::new(&path);
        if !p.is_absolute() || path.starts_with(r"\\") {
            return Err(invalid("Expected absolute local path"));
        }
        let id = identity(p)?;
        let out=capture(command("ffprobe.exe")?.args([
            "-show_entries",
            "format=duration,format_name:stream=index,codec_type,codec_name,width,height,channels,sample_rate:stream_tags=language,title:stream_disposition=attached_pic",
            "-of","json","-i",&path
        ]),None)?;
        let v: serde_json::Value = serde_json::from_slice(&out)?;
        let duration = v["format"]["duration"]
            .as_str()
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or_default();
        if !(0.0..=31536000.).contains(&duration) || duration < 0.001 {
            return Err(invalid("Expected finite media duration"));
        }
        let mut media = Self {
            id,
            path,
            duration_ms: (duration * 1000.).ceil() as u64,
            format: v["format"]["format_name"]
                .as_str()
                .unwrap_or_default()
                .into(),
            tracks: vec![],
            video_codec: None,
            width: 0,
            height: 0,
        };
        for s in v["streams"]
            .as_array()
            .ok_or_else(|| invalid("Missing streams"))?
        {
            let codec = s["codec_name"].as_str().unwrap_or("unknown").to_owned();
            let num = |k: &str| s[k].as_u64().unwrap_or_default() as u32;
            match s["codec_type"].as_str() {
                Some("audio") => media.tracks.push(Track {
                    index: num("index"),
                    codec,
                    language: s["tags"]["language"].as_str().map(String::from),
                    title: s["tags"]["title"].as_str().map(String::from),
                    channels: num("channels"),
                    sample_rate: s["sample_rate"]
                        .as_str()
                        .and_then(|r| r.parse().ok())
                        .unwrap_or_default(),
                }),
                Some("video")
                    if s["disposition"]["attached_pic"] != 1 && media.video_codec.is_none() =>
                {
                    media.video_codec = Some(codec);
                    media.width = num("width");
                    media.height = num("height");
                }
                _ => {}
            }
        }
        if media.tracks.is_empty() {
            return Err(invalid("No audio track"));
        }
        Ok(media)
    }
    pub fn pcm(
        &self,
        track: u32,
        start: u64,
        len: u64,
        stop: Option<&AtomicBool>,
    ) -> AppResult<Vec<f32>> {
        self.check(track)?;
        let out = capture(
            command("ffmpeg.exe")?.args([
                "-nostdin",
                "-threads",
                "1",
                "-ss",
                &format!("{start}ms"),
                "-i",
                &self.path,
                "-map",
                &format!("0:{track}"),
                "-t",
                &format!("{len}ms"),
                "-ac",
                "1",
                "-ar",
                "16000",
                "-af",
                "aresample=async=1:first_pts=0",
                "-f",
                "f32le",
                "pipe:1",
            ]),
            stop,
        )?;
        Ok(out
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
            .collect())
    }
}
