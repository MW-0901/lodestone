//! Builds NAPA's C core from its pinned source archive.
//!
//! The archive is never downloaded here: a build script that uses the network breaks offline and
//! sandboxed builds and hides where code comes from. `fetch-napa.sh` downloads it once, or
//! `LODESTONE_NAPA_SDIST` names a copy. Either way its SHA-256 must match.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

const VERSION: &str = "0.5.1";
const SHA256: &str = "9cd6bcf817a3e97ac423222e0a48617242c2b401dd3df58207181dfef89354c5";
const SDIST_ENV: &str = "LODESTONE_NAPA_SDIST";

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    println!("cargo::rerun-if-env-changed={SDIST_ENV}");
    println!("cargo::rerun-if-changed=build.rs");

    let archive = match env::var_os(SDIST_ENV) {
        Some(path) => PathBuf::from(path),
        None => manifest.join(format!("vendor/napa_vision-{VERSION}.tar.gz")),
    };
    println!("cargo::rerun-if-changed={}", archive.display());
    let bytes = fs::read(&archive).unwrap_or_else(|e| {
        panic!(
            "can't read the NAPA {VERSION} source archive {}: {e}\n\
             Run crates/napa/fetch-napa.sh once, or set {SDIST_ENV} to a copy of \
             napa_vision-{VERSION}.tar.gz (the PyPI sdist).",
            archive.display()
        )
    });
    let digest = sha256(&bytes);
    assert!(
        digest == SHA256,
        "{} is not the pinned NAPA {VERSION} sdist: SHA-256 is {digest}, expected {SHA256}",
        archive.display()
    );

    // Unpack the verified bytes, not the file, which could change in between.
    let copy = out.join("napa.tar.gz");
    fs::write(&copy, &bytes).expect("write the archive to OUT_DIR");
    unpack(&copy, &out);

    let native = out.join(format!("napa_vision-{VERSION}/src/napa_vision/_native"));
    // The flags of NAPA's setup.py. The core picks its SIMD paths itself: SSE2 plus SSSE3 at
    // run time on x86-64, NEON on ARM. Always optimized, so debug builds detect at full speed.
    cc::Build::new()
        .file(native.join("napa_core.c"))
        .include(&native)
        .opt_level(3)
        .std("c99")
        .flag_if_supported("-fvisibility=hidden")
        .flag_if_supported("-fno-wrapv")
        // GCC's default under -std=c99. Clang would fuse multiply-adds on ARM and move corners
        // by rounding error.
        .flag_if_supported("-ffp-contract=off")
        .warnings(false)
        .compile("napa_core");
    if env::var("CARGO_CFG_TARGET_FAMILY").as_deref() == Ok("unix") {
        println!("cargo::rustc-link-lib=m");
    }
}

fn unpack(archive: &Path, dir: &Path) {
    let status = Command::new("tar")
        // As root, tar would restore the archive's owners, which fails in a rootless container.
        .arg("--no-same-owner")
        .arg("-xzf")
        .arg(archive)
        .arg("-C")
        .arg(dir)
        .status()
        .expect("run tar");
    assert!(
        status.success(),
        "tar failed to unpack {}",
        archive.display()
    );
}

/// SHA-256 as hex (FIPS 180-4). Small enough not to need a dependency; a bug here can only
/// reject the archive.
fn sha256(data: &[u8]) -> String {
    let primes: Vec<u32> = (2u32..)
        .filter(|n| (2..*n).all(|d| n % d != 0))
        .take(64)
        .collect();
    // The first 32 bits of the fractional part of each prime's square or cube root.
    let frac = |root: &dyn Fn(u128) -> bool| {
        let (mut lo, mut hi) = (0u128, 1 << 40);
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if root(mid) { lo = mid } else { hi = mid }
        }
        lo as u32
    };
    let mut h: Vec<u32> = primes[..8]
        .iter()
        .map(|&p| frac(&|x| x * x <= u128::from(p) << 64))
        .collect();
    let k: Vec<u32> = primes
        .iter()
        .map(|&p| frac(&|x| x * x * x <= u128::from(p) << 96))
        .collect();

    let mut msg = data.to_vec();
    msg.push(0x80);
    msg.resize(msg.len().next_multiple_of(64), 0);
    if msg.len() - data.len() < 9 {
        msg.resize(msg.len() + 64, 0);
    }
    let end = msg.len() - 8;
    msg[end..].copy_from_slice(&(data.len() as u64 * 8).to_be_bytes());

    for block in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (w, b) in w.iter_mut().zip(block.as_chunks().0) {
            *w = u32::from_be_bytes(*b);
        }
        for i in 16..64 {
            let (a, b) = (w[i - 15], w[i - 2]);
            let s0 = a.rotate_right(7) ^ a.rotate_right(18) ^ (a >> 3);
            let s1 = b.rotate_right(17) ^ b.rotate_right(19) ^ (b >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut v: [u32; 8] = h[..].try_into().unwrap();
        for i in 0..64 {
            let [a, b, c, d, e, f, g, hh] = v;
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add((e & f) ^ (!e & g))
                .wrapping_add(k[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let t2 = s0.wrapping_add((a & b) ^ (a & c) ^ (b & c));
            v = [t1.wrapping_add(t2), a, b, c, d.wrapping_add(t1), e, f, g];
        }
        for (h, v) in h.iter_mut().zip(v) {
            *h = h.wrapping_add(v);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}
