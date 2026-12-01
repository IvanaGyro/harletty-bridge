//! Where cargo put a library these tests load: the decoder DLL for
//! `regsvr32`, the bridge libraries for the reference sessions.
//!
//! Up to Rust 1.99, test executables ran from `target/<profile>/deps/`, next
//! to every library built for them, one level below what `cargo build` copies
//! to `target/<profile>/`. From Rust 1.100, each crate builds in its own
//! `target/<profile>/build/<package>/<hash>/out/`, test executables included.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The folder holding `file`: the first folder above the test executable that
/// has it (`deps/` or `target/<profile>/`), else the newest
/// `target/<profile>/build/*/*/out/` that does.
pub fn dir_of(file: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    if let Some(dir) = exe.ancestors().skip(1).find(|dir| dir.join(file).is_file()) {
        return Some(dir.to_path_buf());
    }
    let profile = exe
        .ancestors()
        .find(|dir| dir.file_name() == Some("build".as_ref()))
        .and_then(Path::parent)?;
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for package in std::fs::read_dir(profile.join("build")).ok()?.flatten() {
        for unit in std::fs::read_dir(package.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            let out = unit.path().join("out");
            let Ok(modified) = out.join(file).metadata().and_then(|m| m.modified()) else {
                continue;
            };
            if newest.as_ref().is_none_or(|(at, _)| modified > *at) {
                newest = Some((modified, out));
            }
        }
    }
    newest.map(|(_, dir)| dir)
}
