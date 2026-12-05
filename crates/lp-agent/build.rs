//! Embeds the ffmpeg named by `LPC_FFMPEG` (set by `build-windows.sh`) into the exe. Without it the
//! agent expects ffmpeg next to itself (tests, Linux development).

fn main() {
    println!("cargo::rustc-check-cfg=cfg(bundled_ffmpeg)");
    println!("cargo::rerun-if-env-changed=LPC_FFMPEG");
    if let Ok(p) = std::env::var("LPC_FFMPEG")
        && !p.is_empty()
    {
        assert!(
            std::path::Path::new(&p).is_file(),
            "LPC_FFMPEG: {p} does not exist"
        );
        println!("cargo::rerun-if-changed={p}");
        println!("cargo::rustc-env=LPC_FFMPEG={p}");
        println!("cargo::rustc-cfg=bundled_ffmpeg");
    }
}
