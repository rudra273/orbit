use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=../../mac/companion.swift");
    println!("cargo:rerun-if-changed=../../mac/sensors.swift");
    println!("cargo:rerun-if-changed=../../mac/activity.swift");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let status = Command::new("swiftc")
        .args(["-parse-as-library", "-module-cache-path"])
        .arg(out.join("swift-cache"))
        .args([
            "../../mac/companion.swift",
            "../../mac/sensors.swift",
            "../../mac/activity.swift",
            "-o",
        ])
        .arg(out.join("orbit-mac"))
        .status()
        .expect("Install Xcode Command Line Tools to build the Mac sampler");
    assert!(status.success(), "Could not build the Mac sampler");
}
