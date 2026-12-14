//! Loading pictures, probing media and decoding video frames.
//!
//! Still images are decoded in pure Rust (works on every platform). Video,
//! audio probing, uncommon image formats (HEIC/AVIF) and MP4 export use the
//! `ffmpeg`/`ffprobe` command line tools when they are available.

use crate::model::MediaKind;
use image::RgbaImage;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::OnceLock;

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("unsupported file type: {0}")]
    Unsupported(String),
    #[error("could not read {path}: {msg}")]
    Decode { path: String, msg: String },
    #[error("this needs FFmpeg, which was not found. Install FFmpeg or put it next to the app.")]
    NoFfmpeg,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub const IMAGE_EXTS: &[&str] =
    &["png", "jpg", "jpeg", "jfif", "gif", "bmp", "webp", "tif", "tiff", "tga", "ico", "pnm", "ppm", "heic", "heif", "avif"];
pub const VIDEO_EXTS: &[&str] =
    &["mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv", "mpg", "mpeg", "3gp", "flv", "mts", "m2ts", "ogv"];
pub const AUDIO_EXTS: &[&str] = &["mp3", "wav", "flac", "ogg", "oga", "opus", "m4a", "aac", "wma", "aif", "aiff", "alac"];

/// Guess what a file is from its extension.
pub fn kind_of(path: &Path) -> Option<MediaKind> {
    let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
    if IMAGE_EXTS.contains(&ext.as_str()) {
        Some(MediaKind::Image)
    } else if VIDEO_EXTS.contains(&ext.as_str()) {
        Some(MediaKind::Video)
    } else if AUDIO_EXTS.contains(&ext.as_str()) {
        Some(MediaKind::Audio)
    } else {
        None
    }
}

fn tool_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// A tool named by its environment variable, or sitting next to the app.
fn find_local_tool(name: &str, env: &str) -> Option<PathBuf> {
    if let Ok(p) = std::env::var(env) {
        let p = PathBuf::from(p);
        if p.exists() {
            return Some(p);
        }
    }
    let exe = tool_name(name);
    // Next to the app (how installers bundle it).
    let me = std::env::current_exe().ok()?;
    let dir = me.parent()?;
    [dir.join(&exe), dir.join("ffmpeg").join(&exe), dir.join("../Resources").join(&exe)].into_iter().find(|c| c.exists())
}

/// A tool on PATH.
fn find_path_tool(name: &str) -> Option<PathBuf> {
    let exe = tool_name(name);
    let ok = quiet(Command::new(&exe).arg("-version"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    ok.then(|| PathBuf::from(exe))
}

/// Path to `ffmpeg`, if present. Override with `SSM_FFMPEG`. Builds that carry their own FFmpeg
/// (see [`crate::bundled`]) use it before one installed on PATH.
pub fn ffmpeg() -> Option<&'static Path> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| find_local_tool("ffmpeg", "SSM_FFMPEG").or_else(crate::bundled::ffmpeg).or_else(|| find_path_tool("ffmpeg")))
        .as_deref()
}

/// Path to `ffprobe`, if present. Override with `SSM_FFPROBE`. Without it, files are probed with
/// `ffmpeg` instead.
pub fn ffprobe() -> Option<&'static Path> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| find_local_tool("ffprobe", "SSM_FFPROBE").or_else(|| find_path_tool("ffprobe"))).as_deref()
}

/// What `ffmpeg -i` prints about a file (on stderr), for when `ffprobe` isn't around.
fn ffmpeg_info(path: &Path) -> Option<String> {
    let ff = ffmpeg()?;
    let out = quiet(Command::new(ff).args(["-hide_banner", "-i"])).arg(path).stdin(Stdio::null()).output().ok()?;
    Some(String::from_utf8_lossy(&out.stderr).into_owned())
}

/// `Duration: 00:01:02.50, ...` from `ffmpeg -i` output, in seconds.
fn parse_info_duration(info: &str) -> Option<f64> {
    let rest = &info[info.find("Duration: ")? + "Duration: ".len()..];
    let hms = rest.split(',').next()?.trim();
    let mut secs = 0.0;
    for part in hms.split(':') {
        secs = secs * 60.0 + part.parse::<f64>().ok()?;
    }
    Some(secs).filter(|d| d.is_finite() && *d > 0.0)
}

/// Pixel size of the first video stream from `ffmpeg -i` output.
fn parse_info_video_size(info: &str) -> Option<(u32, u32)> {
    let line = info.lines().find(|l| l.trim_start().starts_with("Stream #") && l.contains(": Video: "))?;
    line.split(|c: char| c == ',' || c == ' ').find_map(|tok| {
        let (w, h) = tok.split_once('x')?;
        let (w, h) = (w.parse::<u32>().ok()?, h.parse::<u32>().ok()?);
        (w > 0 && h > 0).then_some((w, h))
    })
}

pub(crate) fn quiet(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// Length of an audio or video file in seconds.
pub fn probe_duration(path: &Path) -> Option<f64> {
    let Some(probe) = ffprobe() else {
        return parse_info_duration(&ffmpeg_info(path)?);
    };
    let out = quiet(Command::new(probe).args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"]))
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse::<f64>().ok().filter(|d| d.is_finite() && *d > 0.0)
}

/// Pixel size of the first video stream.
pub fn probe_video_size(path: &Path) -> Option<(u32, u32)> {
    let Some(probe) = ffprobe() else {
        return parse_info_video_size(&ffmpeg_info(path)?);
    };
    let out = quiet(Command::new(probe).args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=width,height",
        "-of",
        "csv=s=x:p=0",
    ]))
    .arg(path)
    .stdin(Stdio::null())
    .output()
    .ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    let mut it = s.trim().lines().next()?.split('x');
    Some((it.next()?.trim().parse().ok()?, it.next()?.trim().parse().ok()?))
}

/// Decode a still image, downscaling so neither side exceeds `max_side`.
pub fn load_image(path: &Path, max_side: u32) -> Result<RgbaImage, MediaError> {
    let decoded = (|| -> Result<image::DynamicImage, image::ImageError> {
        use image::ImageDecoder;
        let mut dec = image::ImageReader::open(path)?.with_guessed_format()?.into_decoder()?;
        let orientation = dec.orientation().ok();
        let mut img = image::DynamicImage::from_decoder(dec)?;
        if let Some(o) = orientation {
            img.apply_orientation(o);
        }
        Ok(img)
    })();
    match decoded {
        Ok(img) => Ok(downscale(img.to_rgba8(), max_side)),
        // HEIC/AVIF and friends: let FFmpeg convert them.
        Err(e) => ffmpeg_still(path, 0.0, max_side)
            .map_err(|_| MediaError::Decode { path: path.display().to_string(), msg: e.to_string() }),
    }
}

pub fn downscale(img: RgbaImage, max_side: u32) -> RgbaImage {
    let (w, h) = img.dimensions();
    if w <= max_side && h <= max_side {
        return img;
    }
    let k = max_side as f32 / w.max(h) as f32;
    let (nw, nh) = (((w as f32 * k).round() as u32).max(1), ((h as f32 * k).round() as u32).max(1));
    image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle)
}

/// One frame of a video (or any FFmpeg-readable picture) at time `t`.
pub fn ffmpeg_still(path: &Path, t: f64, max_side: u32) -> Result<RgbaImage, MediaError> {
    let ff = ffmpeg().ok_or(MediaError::NoFfmpeg)?;
    let scale = format!("scale='min({max_side},iw)':'min({max_side},ih)':force_original_aspect_ratio=decrease");
    let out = quiet(Command::new(ff).args(["-v", "error", "-ss", &format!("{t:.3}"), "-i"]))
        .arg(path)
        .args(["-frames:v", "1", "-vf", &scale, "-f", "image2pipe", "-c:v", "png", "-"])
        .stdin(Stdio::null())
        .output()?;
    let img = image::load_from_memory(&out.stdout)
        .map_err(|e| MediaError::Decode { path: path.display().to_string(), msg: e.to_string() })?;
    Ok(img.to_rgba8())
}

/// Streams frames out of a video file at a fixed rate. Seeking forward a little
/// reads ahead; anything else restarts FFmpeg at the new position.
pub struct VideoDecoder {
    path: PathBuf,
    w: u32,
    h: u32,
    fps: f64,
    child: Option<(Child, ChildStdout)>,
    /// Source time of `frame`.
    pos: f64,
    frame: Option<RgbaImage>,
    eof: bool,
}

impl VideoDecoder {
    pub fn open(path: &Path, max_side: u32, fps: f64) -> Result<Self, MediaError> {
        ffmpeg().ok_or(MediaError::NoFfmpeg)?;
        let (sw, sh) = probe_video_size(path).unwrap_or((1280, 720));
        let k = (max_side as f64 / sw.max(sh) as f64).min(1.0);
        // Even sizes keep every pixel format happy.
        let w = (((sw as f64 * k) as u32) & !1).max(2);
        let h = (((sh as f64 * k) as u32) & !1).max(2);
        Ok(Self { path: path.to_owned(), w, h, fps, child: None, pos: f64::NEG_INFINITY, frame: None, eof: false })
    }

    fn start(&mut self, t: f64) -> Result<(), MediaError> {
        self.stop();
        let ff = ffmpeg().ok_or(MediaError::NoFfmpeg)?;
        let vf = format!("fps={},scale={}:{}", self.fps, self.w, self.h);
        let mut child = quiet(Command::new(ff).args(["-v", "error", "-ss", &format!("{:.3}", t.max(0.0)), "-i"]))
            .arg(&self.path)
            .args(["-an", "-vf", &vf, "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let out = child.stdout.take().expect("piped stdout");
        self.child = Some((child, out));
        self.pos = t.max(0.0) - 1.0 / self.fps;
        self.eof = false;
        Ok(())
    }

    fn read_one(&mut self) -> bool {
        let Some((_, out)) = self.child.as_mut() else { return false };
        let mut buf = vec![0u8; (self.w * self.h * 4) as usize];
        if out.read_exact(&mut buf).is_err() {
            self.eof = true;
            return false;
        }
        self.frame = RgbaImage::from_raw(self.w, self.h, buf);
        self.pos += 1.0 / self.fps;
        true
    }

    /// Frame at source time `t` (seconds). Holds the last frame past the end.
    pub fn frame_at(&mut self, t: f64) -> Result<Option<&RgbaImage>, MediaError> {
        let step = 1.0 / self.fps;
        let behind = t < self.pos - step * 0.5;
        let far_ahead = t > self.pos + 3.0;
        if self.child.is_none() || behind || (far_ahead && !self.eof) {
            if !(self.eof && t >= self.pos) {
                self.start(t)?;
            }
        }
        while !self.eof && self.pos + step * 0.5 < t {
            if !self.read_one() {
                break;
            }
        }
        if self.frame.is_none() && !self.eof {
            self.read_one();
        }
        Ok(self.frame.as_ref())
    }

    fn stop(&mut self) {
        if let Some((mut c, _)) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Small preview picture for the timeline / media bin.
pub fn thumbnail(path: &Path, kind: MediaKind, side: u32) -> Option<RgbaImage> {
    match kind {
        MediaKind::Image => load_image(path, side).ok(),
        MediaKind::Video => ffmpeg_still(path, 0.5, side).or_else(|_| ffmpeg_still(path, 0.0, side)).ok(),
        MediaKind::Audio => None,
    }
}

/// Turn a path into its full, long form. On Windows, files dragged in from some
/// places (Box Drive, for example) arrive with old-style 8.3 short names such as
/// `TRIVIA~2.PNG`; this expands them back to the real names. Elsewhere, or if
/// the lookup fails, the path is returned unchanged.
pub fn long_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(p) = windows_long_path(path) {
            return p;
        }
    }
    path.to_path_buf()
}

#[cfg(windows)]
fn windows_long_path(path: &Path) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Storage::FileSystem::GetLongPathNameW;

    // Only short names contain '~'; skip the system call otherwise.
    if !path.as_os_str().to_string_lossy().contains('~') {
        return None;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut buf = vec![0u16; 1024];
    loop {
        // SAFETY: `wide` is NUL-terminated and `buf` is valid for `buf.len()` u16s.
        let n = unsafe { GetLongPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if n == 0 {
            return None;
        }
        if n < buf.len() {
            return Some(PathBuf::from(OsString::from_wide(&buf[..n])));
        }
        buf.resize(n + 1, 0);
    }
}

#[cfg(test)]
mod long_path_tests {
    use super::*;

    #[test]
    fn ordinary_paths_are_unchanged() {
        let p = Path::new("/tmp/Beach sunset 2024.jpg");
        assert_eq!(long_path(p), p);
    }

    #[test]
    fn missing_short_name_falls_back() {
        let p = Path::new("Z:/does/not/exist/TRIVIA~2.PNG");
        assert_eq!(long_path(p), p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INFO: &str = "Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'clip.mp4':
  Duration: 00:01:02.50, start: 0.000000, bitrate: 2131 kb/s
  Stream #0:0[0x1](und): Video: h264 (High) (avc1 / 0x31637661), yuv420p(tv, bt709, progressive), 1920x1080 [SAR 1:1 DAR 16:9], 1998 kb/s, 30 fps
  Stream #0:1[0x2](und): Audio: aac (LC) (mp4a / 0x6134706D), 48000 Hz, stereo, fltp, 128 kb/s
At least one output file must be specified";

    #[test]
    fn reads_ffmpeg_info() {
        assert_eq!(parse_info_duration(INFO), Some(62.5));
        assert_eq!(parse_info_video_size(INFO), Some((1920, 1080)));
        assert_eq!(parse_info_duration("  Duration: N/A, bitrate: N/A"), None);
        assert_eq!(parse_info_video_size("  Stream #0:0: Audio: mp3, 44100 Hz, stereo"), None);
    }
}
