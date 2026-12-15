//! FFmpeg carried inside the app (see `build.rs`). Release builds for Windows include it, so MP4
//! export works with nothing else installed. Other builds have none and fall back to an
//! installed FFmpeg.

use std::path::PathBuf;

/// True when this build carries its own FFmpeg.
pub const HAS_FFMPEG: bool = cfg!(ssm_embedded_ffmpeg);

/// Path to the bundled `ffmpeg`, unpacking it on first use. `None` when this build has none or
/// it can't be unpacked.
pub fn ffmpeg() -> Option<PathBuf> {
    #[cfg(ssm_embedded_ffmpeg)]
    {
        match imp::unpack() {
            Ok(p) => return Some(p),
            Err(e) => log::warn!("could not unpack the bundled FFmpeg: {e}"),
        }
    }
    None
}

/// Where per-user app data that can be recreated lives.
#[allow(dead_code)]
fn cache_root() -> PathBuf {
    let env_dir = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) {
        env_dir("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        env_dir("HOME").map(|h| h.join("Library/Caches"))
    } else {
        env_dir("XDG_CACHE_HOME").or_else(|| env_dir("HOME").map(|h| h.join(".cache")))
    };
    base.unwrap_or_else(std::env::temp_dir).join("SimpleSlideshowMaker")
}

#[cfg(ssm_embedded_ffmpeg)]
mod imp {
    use std::fs;
    use std::io::{self, BufWriter, Write};
    use std::path::PathBuf;

    static FFMPEG_ZST: &[u8] = include_bytes!(env!("SSM_EMBED_FFMPEG_PATH"));
    static LICENSE: &[u8] = include_bytes!(env!("SSM_EMBED_FFMPEG_LICENSE_PATH"));
    const ID: &str = env!("SSM_EMBED_FFMPEG_ID");

    pub fn unpack() -> io::Result<PathBuf> {
        let root = super::cache_root();
        let dir = root.join(format!("ffmpeg-{ID}"));
        let exe = dir.join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" });
        // Written under a temporary name and renamed at the end, so if it exists it is complete.
        if exe.is_file() {
            return Ok(exe);
        }
        fs::create_dir_all(&dir)?;
        let tmp = dir.join(format!("ffmpeg-{}.part", std::process::id()));
        let written = (|| -> io::Result<()> {
            let mut src = FFMPEG_ZST;
            let mut dec = ruzstd::decoding::StreamingDecoder::new(&mut src).map_err(io::Error::other)?;
            let mut out = BufWriter::new(fs::File::create(&tmp)?);
            io::copy(&mut dec, &mut out)?;
            out.flush()?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755))?;
            }
            Ok(())
        })();
        if let Err(e) = written {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        let _ = fs::write(dir.join("LICENSE.txt"), LICENSE);
        if let Err(e) = fs::rename(&tmp, &exe) {
            let _ = fs::remove_file(&tmp);
            // Another copy of the app may have finished first.
            if !exe.is_file() {
                return Err(e);
            }
        }
        // Tidy up FFmpeg unpacked by older versions of the app.
        if let Ok(entries) = fs::read_dir(&root) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with("ffmpeg-") && e.path() != dir {
                    let _ = fs::remove_dir_all(e.path());
                }
            }
        }
        log::info!("unpacked bundled FFmpeg to {}", exe.display());
        Ok(exe)
    }
}
