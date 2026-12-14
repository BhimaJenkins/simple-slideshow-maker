//! Optional FFmpeg bundling.
//!
//! Set `SSM_EMBED_FFMPEG` to a zstd-compressed `ffmpeg` binary (and `SSM_EMBED_FFMPEG_LICENSE` to
//! its license text) at build time and the app carries FFmpeg inside itself, unpacking it to a
//! cache folder the first time it is needed. The release workflow does this for Windows.

use std::path::PathBuf;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(ssm_embedded_ffmpeg)");
    println!("cargo:rerun-if-env-changed=SSM_EMBED_FFMPEG");
    println!("cargo:rerun-if-env-changed=SSM_EMBED_FFMPEG_LICENSE");
    let Some(bin) = std::env::var_os("SSM_EMBED_FFMPEG").filter(|v| !v.is_empty()) else {
        return;
    };
    let bin = std::fs::canonicalize(PathBuf::from(bin)).expect("SSM_EMBED_FFMPEG must name an existing file");
    let license = std::env::var_os("SSM_EMBED_FFMPEG_LICENSE")
        .filter(|v| !v.is_empty())
        .map(|p| std::fs::canonicalize(PathBuf::from(p)).expect("SSM_EMBED_FFMPEG_LICENSE must name an existing file"))
        .expect("set SSM_EMBED_FFMPEG_LICENSE to FFmpeg's license text when bundling FFmpeg");
    println!("cargo:rerun-if-changed={}", bin.display());
    println!("cargo:rerun-if-changed={}", license.display());

    // A short fingerprint of the bundled binary names its cache folder, so a new build unpacks anew.
    let bytes = std::fs::read(&bin).expect("read SSM_EMBED_FFMPEG");
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in &bytes {
        h = (h ^ *b as u64).wrapping_mul(0x0100_0000_01b3);
    }
    println!("cargo:rustc-cfg=ssm_embedded_ffmpeg");
    println!("cargo:rustc-env=SSM_EMBED_FFMPEG_PATH={}", bin.display());
    println!("cargo:rustc-env=SSM_EMBED_FFMPEG_LICENSE_PATH={}", license.display());
    println!("cargo:rustc-env=SSM_EMBED_FFMPEG_ID={h:016x}");
}
