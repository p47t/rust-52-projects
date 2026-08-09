use std::env;
use std::fs;
use std::path::Path;
use std::process::Command;

fn detect_opencv5() -> bool {
    // 1. Check OPENCV_INCLUDE_PATHS for opencv2/core/version.hpp
    if let Ok(paths) = env::var("OPENCV_INCLUDE_PATHS") {
        for dir in paths.split([',', ';', ':']).filter(|s| !s.is_empty()) {
            let version_hpp = Path::new(dir).join("opencv2/core/version.hpp");
            if let Ok(contents) = fs::read_to_string(version_hpp) {
                for line in contents.lines() {
                    let trimmed = line.trim();
                    if let Some(rest) = trimmed.strip_prefix("#define CV_VERSION_MAJOR") {
                        if rest.trim().starts_with('5') {
                            return true;
                        }
                    }
                }
            }
        }
    }

    // 2. Check OPENCV_LINK_LIBS (e.g. opencv_core510)
    if let Ok(libs) = env::var("OPENCV_LINK_LIBS") {
        if libs.contains("opencv_core5") {
            return true;
        }
    }

    // 3. Check pkg-config on Unix systems
    for pkg in ["opencv", "opencv4"] {
        if let Ok(output) = Command::new("pkg-config")
            .args(["--modversion", pkg])
            .output()
        {
            if output.status.success() {
                let ver = String::from_utf8_lossy(&output.stdout);
                if ver.trim().starts_with("5.") {
                    return true;
                }
            }
        }
    }

    false
}

fn main() {
    println!("cargo::rustc-check-cfg=cfg(opencv5)");
    println!("cargo:rerun-if-env-changed=OPENCV_INCLUDE_PATHS");
    println!("cargo:rerun-if-env-changed=OPENCV_LINK_LIBS");
    if detect_opencv5() {
        println!("cargo::rustc-cfg=opencv5");
    }
}
