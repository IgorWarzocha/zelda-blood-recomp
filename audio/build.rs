//! LGPL FFmpeg 9.1, static, AV1 only.
//!
//! Ubuntu's FFmpeg 6.1 is GPL, has no Vulkan, and its AV1 hwaccel uses the
//! removed `VK_MESA_video_decode_av1` extension. 9.1 decodes AV1 with
//! `VK_KHR_video_decode_av1`, which is what RADV exposes, and copies a
//! downloaded frame into the caller's buffer. Vulkan headers must be at
//! least 1.3.277; the pinned Khronos tag is 1.3.296. libdav1d stays the
//! software decoder. `--disable-gpl` keeps this archive LGPL-2.1-or-later,
//! which this GPL-3.0-or-later crate can link. libdav1d is BSD-2-Clause.

use std::path::{Path, PathBuf};
use std::process::Command;

const FFMPEG_VERSION: &str = "9.1";
const FFMPEG_SHA: &str = "1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433";
const VULKAN_TAG: &str = "1.3.296";
const VULKAN_SHA: &str = "e204e0b3c19f622d197df945737f5db913d6621830999b8578d34e80a7c90585";

fn main() {
    let target = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"))
        .ancestors()
        .nth(4)
        .expect("target dir")
        .to_path_buf();
    let prefix = target.join(format!("ffmpeg-{FFMPEG_VERSION}-lgpl"));
    if !prefix.join("lib/libavcodec.a").is_file() {
        let headers = vulkan_headers(&target);
        build_ffmpeg(&target, &prefix, &headers);
    }
    println!(
        "cargo:rustc-link-search=native={}",
        prefix.join("lib").display()
    );
    println!("cargo:rustc-link-lib=static=avcodec");
    println!("cargo:rustc-link-lib=static=avutil");
    println!("cargo:rustc-link-lib=dav1d");
    println!("cargo:rustc-link-lib=m");
    println!("cargo:rustc-link-lib=atomic");
    bindgen(&prefix);
    println!("cargo:rerun-if-changed=build.rs");
}

fn vulkan_headers(target: &Path) -> PathBuf {
    let root = target.join(format!("vulkan-headers-{VULKAN_TAG}"));
    let marker = root.join("include/vulkan/vulkan.h");
    if marker.is_file() {
        return root;
    }
    let archive = target.join(format!("Vulkan-Headers-{VULKAN_TAG}.tar.gz"));
    download(
        &format!(
            "https://github.com/KhronosGroup/Vulkan-Headers/archive/refs/tags/v{VULKAN_TAG}.tar.gz"
        ),
        &archive,
        VULKAN_SHA,
    );
    std::fs::create_dir_all(&root).expect("vulkan headers dir");
    run(Command::new("tar")
        .args(["-xzf", archive.to_str().unwrap(), "--strip-components=1"])
        .arg("-C")
        .arg(&root));
    root
}

fn build_ffmpeg(target: &Path, prefix: &Path, headers: &Path) {
    let archive = target.join(format!("ffmpeg-{FFMPEG_VERSION}.tar.xz"));
    download(
        &format!("https://ffmpeg.org/releases/ffmpeg-{FFMPEG_VERSION}.tar.xz"),
        &archive,
        FFMPEG_SHA,
    );
    let source = target.join(format!("ffmpeg-{FFMPEG_VERSION}-src"));
    if source.exists() {
        std::fs::remove_dir_all(&source).expect("clear ffmpeg source");
    }
    std::fs::create_dir_all(&source).expect("ffmpeg source");
    run(Command::new("tar")
        .args(["-xJf", archive.to_str().unwrap(), "--strip-components=1"])
        .arg("-C")
        .arg(&source));
    let include = headers.join("include");
    let jobs = std::thread::available_parallelism()
        .map(|n| n.get().to_string())
        .unwrap_or_else(|_| "1".into());
    run(Command::new(source.join("configure"))
        .current_dir(&source)
        .args([
            &format!("--prefix={}", prefix.display()),
            "--disable-shared",
            "--enable-static",
            "--disable-programs",
            "--disable-doc",
            "--disable-network",
            "--disable-autodetect",
            // Vulkan owns HW decode; software AV1 uses the system libdav1d
            // with its own SIMD. No standalone NASM toolchain is needed.
            "--disable-x86asm",
            "--disable-avdevice",
            "--disable-avformat",
            "--disable-avfilter",
            "--disable-swscale",
            "--disable-swresample",
            "--disable-debug",
            "--disable-everything",
            "--enable-avcodec",
            "--enable-avutil",
            "--enable-decoder=av1,libdav1d",
            "--enable-hwaccel=av1_vulkan",
            "--enable-vulkan",
            "--enable-libdav1d",
            "--enable-pic",
            "--enable-pthreads",
            "--disable-gpl",
            "--disable-nonfree",
            &format!("--extra-cflags=-O2 -I{}", include.display()),
        ]));
    run(Command::new("make")
        .current_dir(&source)
        .arg("-j")
        .arg(&jobs));
    run(Command::new("make").current_dir(&source).arg("install"));
}

fn bindgen(prefix: &Path) {
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let header = out_dir.join("av_wrapper.h");
    std::fs::write(
        &header,
        "#include <libavcodec/avcodec.h>\n#include <libavutil/opt.h>\n#include <libavutil/hwcontext.h>\n#include <libavutil/error.h>\n",
    )
    .unwrap();
    let ffi = out_dir.join("ffmpeg_ffi.rs");
    bindgen::Builder::default()
        .header(header.to_str().unwrap())
        .clang_arg(format!("-I{}", prefix.join("include").display()))
        .allowlist_function("avcodec_find_decoder")
        .allowlist_function("avcodec_find_decoder_by_name")
        .allowlist_function("avcodec_alloc_context3")
        .allowlist_function("avcodec_free_context")
        .allowlist_function("avcodec_open2")
        .allowlist_function("avcodec_send_packet")
        .allowlist_function("avcodec_receive_frame")
        .allowlist_function("avcodec_flush_buffers")
        .allowlist_function("avcodec_get_hw_config")
        .allowlist_function("av_packet_alloc")
        .allowlist_function("av_packet_free")
        .allowlist_function("av_new_packet")
        .allowlist_function("av_packet_unref")
        .allowlist_function("av_frame_alloc")
        .allowlist_function("av_frame_free")
        .allowlist_function("av_hwdevice_ctx_create")
        .allowlist_function("av_hwframe_transfer_data")
        .allowlist_function("av_buffer_alloc")
        .allowlist_function("av_buffer_ref")
        .allowlist_function("av_buffer_unref")
        .allowlist_function("av_opt_set_int")
        .allowlist_function("av_strerror")
        .allowlist_type("AVCodec")
        .allowlist_type("AVCodecContext")
        .allowlist_type("AVPacket")
        .allowlist_type("AVFrame")
        .allowlist_type("AVBufferRef")
        .allowlist_type("AVCodecHWConfig")
        .allowlist_type("AVPixelFormat")
        .allowlist_type("AVHWDeviceType")
        .allowlist_type("AVCodecID")
        .layout_tests(false)
        .generate()
        .expect("bindgen ffmpeg")
        .write_to_file(&ffi)
        .expect("write ffmpeg bindings");
    let err_c = out_dir.join("av_err.c");
    std::fs::write(
        &err_c,
        r#"#include <stdio.h>
#include <libavutil/error.h>
int main(void) {
    printf("pub const EAGAIN: i32 = %d;\n", AVERROR(EAGAIN));
    printf("pub const EOF: i32 = %d;\n", AVERROR_EOF);
    return 0;
}
"#,
    )
    .unwrap();
    let err_bin = out_dir.join("av_err");
    run(Command::new("gcc")
        .arg(format!("-I{}", prefix.join("include").display()))
        .arg(&err_c)
        .arg("-o")
        .arg(&err_bin));
    let text = Command::new(&err_bin).output().expect("av error constants");
    assert!(text.status.success());
    let err_rs = out_dir.join("ffmpeg_err.rs");
    std::fs::write(&err_rs, text.stdout).unwrap();
    println!("cargo:rustc-env=AV1_FFI={}", ffi.display());
    println!("cargo:rustc-env=AV1_ERR={}", err_rs.display());
}

fn download(url: &str, dest: &Path, sha: &str) {
    if !dest.is_file() || sha256(dest) != sha {
        run(Command::new("curl")
            .args(["-fsSL", "-o"])
            .arg(dest)
            .arg(url));
    }
    let got = sha256(dest);
    assert!(got == sha, "checksum {got} for {}", dest.display());
}

fn sha256(path: &Path) -> String {
    let output = Command::new("sha256sum")
        .arg(path)
        .output()
        .expect("sha256sum");
    assert!(output.status.success());
    String::from_utf8(output.stdout)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_string()
}

fn run(cmd: &mut Command) {
    let status = cmd.status().unwrap_or_else(|error| {
        panic!("could not run {cmd:?}: {error}");
    });
    assert!(status.success(), "{cmd:?} failed: {status}");
}
