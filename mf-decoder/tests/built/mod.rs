//! Where cargo put a library these tests load: the decoder DLL for
//! `regsvr32`, the bridge libraries for the reference sessions.
//!
//! Up to Rust 1.99, test executables ran from `target/<profile>/deps/`, next
//! to every library built for them, one level below what `cargo build` copies
//! to `target/<profile>/`. From Rust 1.100, each crate builds in its own
//! `target/<profile>/build/<package>/<hash>/out/`, test executables included,
//! and only `cargo build` copies its own outputs up to `target/<profile>/`.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The folder holding the newest copy of `file` among every folder above the
/// test executable (`deps/`, `target/<profile>/`) and every
/// `target/<profile>/build/*/*/out/`. Newest, because a copy an earlier
/// `cargo build` left in `target/<profile>/` may be older than the one just
/// built for these tests.
pub fn dir_of(file: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let mut folders: Vec<PathBuf> = exe.ancestors().skip(1).map(Path::to_path_buf).collect();
    if let Some(profile) = exe
        .ancestors()
        .find(|dir| dir.file_name() == Some("build".as_ref()))
        .and_then(Path::parent)
    {
        for package in std::fs::read_dir(profile.join("build"))
            .into_iter()
            .flatten()
            .flatten()
        {
            for unit in std::fs::read_dir(package.path())
                .into_iter()
                .flatten()
                .flatten()
            {
                folders.push(unit.path().join("out"));
            }
        }
    }
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for folder in folders {
        let Ok(modified) = folder.join(file).metadata().and_then(|m| m.modified()) else {
            continue;
        };
        if newest.as_ref().is_none_or(|(at, _)| modified > *at) {
            newest = Some((modified, folder));
        }
    }
    newest.map(|(_, dir)| dir)
}
