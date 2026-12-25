//! Links WPILib's prebuilt static ntcore, wpinet and wpiutil.
//!
//! The archives are never downloaded here: a build script that uses the network breaks offline
//! and sandboxed builds and hides where code comes from. `fetch-ntcore.sh` downloads them once,
//! or `LODESTONE_NTCORE_DIR` names a folder with copies. Either way their SHA-256 must match.
//!
//! `LODESTONE_STATIC_LIBSTDCXX=1` links the C++ runtime statically, so the program runs on
//! systems with an older libstdc++ or none. It needs the compiler's libstdc++.a.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::{env, fs};

const VERSION: &str = "2026.2.2";
/// `sha256sum -c` format, shared with fetch-ntcore.sh.
const PINS: &str = include_str!("archives.sha256");
const DIR_ENV: &str = "LODESTONE_NTCORE_DIR";
const STATIC_ENV: &str = "LODESTONE_STATIC_LIBSTDCXX";

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for var in [DIR_ENV, STATIC_ENV] {
        println!("cargo::rerun-if-env-changed={var}");
    }
    for file in ["build.rs", "archives.sha256"] {
        println!("cargo::rerun-if-changed={file}");
    }

    let target = env::var("TARGET").unwrap();
    // The names in the archive's file name, which are its folders inside.
    let (os, arch) = match target.as_str() {
        "x86_64-unknown-linux-gnu" => ("linux", "x86-64"),
        "aarch64-unknown-linux-gnu" => ("linux", "arm64"),
        "x86_64-pc-windows-msvc" => ("windows", "x86-64"),
        // One archive for both kinds of Mac
        "aarch64-apple-darwin" | "x86_64-apple-darwin" => ("osx", "universal"),
        _ => panic!(
            "There's no static ntcore for {target}: build for x86_64-unknown-linux-gnu, \
             aarch64-unknown-linux-gnu (its libraries need glibc, so musl can't work), \
             x86_64-pc-windows-msvc, aarch64-apple-darwin or x86_64-apple-darwin"
        ),
    };
    let dir = env::var_os(DIR_ENV).map_or_else(|| manifest.join("vendor"), PathBuf::from);

    // Link order: each library needs the ones after it.
    for lib in ["ntcore", "wpinet", "wpiutil"] {
        let file = format!("{lib}-cpp-{VERSION}-{os}{arch}static.zip");
        unpack(&dir.join(&file), &file, &out);
        // -bundle: hand the ~100 MB archives to the final link instead of copying them into
        // this crate's rlib.
        println!("cargo::rustc-link-lib=static:-bundle={lib}");
    }
    let libs = out.join(format!("{os}/{arch}/static"));
    println!("cargo::rustc-link-search=native={}", libs.display());

    if os == "windows" {
        // The C++ runtime comes with the compiler, and these with Windows
        for lib in [
            "ws2_32", "iphlpapi", "shell32", "advapi32", "dbghelp", "userenv",
        ] {
            println!("cargo::rustc-link-lib={lib}");
        }
        return;
    }
    if os == "osx" {
        println!("cargo::rustc-link-lib=c++");
        return;
    }
    if env::var(STATIC_ENV).is_ok_and(|v| v == "1") {
        println!(
            "cargo::rustc-link-search=native={}",
            static_libstdcxx_dir(&target).display()
        );
        println!("cargo::rustc-link-lib=static:-bundle=stdc++");
    } else {
        println!("cargo::rustc-link-lib=stdc++");
    }
}

/// Checks one archive's hash and unpacks its library into `out`.
fn unpack(archive: &Path, file: &str, out: &Path) {
    println!("cargo::rerun-if-changed={}", archive.display());
    let want = PINS
        .lines()
        .find_map(|l| l.strip_suffix(file)?.split_whitespace().next())
        .unwrap_or_else(|| panic!("{file} is not in archives.sha256"));
    // Check and unpack a private copy, not the original, which could change in between.
    let copy = out.join(file);
    fs::copy(archive, &copy).unwrap_or_else(|e| {
        panic!(
            "can't read WPILib's {VERSION} library {}: {e}\n\
             Run crates/nt/fetch-ntcore.sh once, or set {DIR_ENV} to a folder with the archives \
             named in crates/nt/archives.sha256.",
            archive.display()
        )
    });
    // The tool, not Rust code: build scripts are unoptimized and these are ~30 MB each.
    let sum = Command::new("sha256sum")
        .arg(&copy)
        .stderr(Stdio::inherit())
        .output()
        .expect("run sha256sum (coreutils)");
    let got = String::from_utf8_lossy(&sum.stdout);
    // sha256sum puts a backslash first when it escapes the file name.
    let got = got.trim_start_matches('\\').split_whitespace().next();
    assert!(
        got == Some(want),
        "{} is not the pinned file: SHA-256 is {got:?}, expected {want}",
        archive.display()
    );
    // Windows has no unzip, but its own tar opens zip files. Git's tar can't, so name it in full.
    let mut c = if file.contains("-windows") && cfg!(windows) {
        let mut c = Command::new(r"C:\Windows\System32\tar.exe");
        c.arg("-xf").arg(&copy).arg("-C").arg(out).arg("*.lib");
        c
    } else {
        let mut c = Command::new("unzip");
        let libraries = if file.contains("-windows") {
            "*.lib"
        } else {
            "*.a"
        };
        c.arg("-qo").arg(&copy).args([libraries, "-d"]).arg(out);
        c
    };
    let status = c
        .status()
        .unwrap_or_else(|e| panic!("run {:?}: {e}", c.get_program()));
    assert!(status.success(), "couldn't unpack {}", archive.display());
    let _ = fs::remove_file(&copy);
}

/// Where the C++ compiler for `target` keeps libstdc++.a.
fn static_libstdcxx_dir(target: &str) -> PathBuf {
    let cxx = if env::var("HOST").unwrap() == target {
        "g++".to_string()
    } else {
        format!("{}-g++", target.replace("-unknown", ""))
    };
    let out = Command::new(&cxx)
        .arg("-print-file-name=libstdc++.a")
        .output()
        .unwrap_or_else(|e| panic!("{STATIC_ENV}=1 needs {cxx}: {e}"));
    let path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    // Without the file, the compiler just echoes the bare name.
    assert!(
        path.is_absolute(),
        "{STATIC_ENV}=1, but {cxx} has no libstdc++.a"
    );
    path.parent().unwrap().to_path_buf()
}
