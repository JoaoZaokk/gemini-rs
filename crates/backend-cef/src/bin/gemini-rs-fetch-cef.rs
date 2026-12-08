#![forbid(unsafe_code)]

//! Helper binary to download and extract the pinned CEF runtime into `~/.cache/gemini-rs-cef`.

use backend_cef::download_cef_runtime;
use std::path::PathBuf;

fn main() {
    let dest = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(default_cache_dir);

    match download_cef_runtime(&dest, true) {
        Ok(cef_dir) => {
            println!("CEF runtime installed at: {}", cef_dir.display());
            println!("Export CEF_PATH={} before building/running with `--features cef`.", cef_dir.display());
        }
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(1);
        }
    }
}

fn default_cache_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".cache").join("gemini-rs-cef")
}
