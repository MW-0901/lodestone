//! Against a real device. Adds it, installs the program, runs the tests, in a throwaway store.
//!
//!     LODESTAR_TEST_HOST=pi.local LODESTAR_TEST_USER=pi LODESTAR_TEST_KEY=~/.ssh/id_ed25519 \
//!     LODESTAR_DEVICE_PROGRAM=target/device/aarch64-unknown-linux-gnu/release/lodestone \
//!     cargo test -p lodestar-core --test live -- --ignored --nocapture
//!
//! With LODESTAR_TEST_NO_TAG=1, it leaves out what needs a tag in view. LODESTAR_TEST_TESTS
//! says which tests to run instead, such as health,recovery. LODESTAR_TEST_PORT and
//! LODESTAR_TEST_PASSWORD are for the image in QEMU: see tools/device-image/test.
use lodestar_core::{bench, control, device, store::Store};
use std::env::var;

#[tokio::test]
#[ignore = "needs a device"]
async fn add_test_and_forget() {
    let dir = std::env::temp_dir().join(format!("lodestar-live-{}", std::process::id()));
    let store = Store::open(&dir).unwrap();
    let program = std::fs::read(var("LODESTAR_DEVICE_PROGRAM").unwrap()).unwrap();
    let broken = device::Package::new(b"not a program".to_vec());
    let package = device::Package::new(program);
    let new = || device::NewDevice {
        name: "bench".into(),
        host: var("LODESTAR_TEST_HOST").unwrap(),
        port: var("LODESTAR_TEST_PORT").map_or(22, |p| p.parse().unwrap()),
        user: var("LODESTAR_TEST_USER").unwrap(),
        password: var("LODESTAR_TEST_PASSWORD").unwrap_or_default(),
        key_path: var("LODESTAR_TEST_KEY").ok().map(Into::into),
    };
    let mut d = device::add(&store, new()).await.unwrap();
    println!("{:?}", d.status(&store).await.unwrap());
    println!(
        "installed {}",
        device::install(&store, &d, &package).await.unwrap()
    );
    // A Luma runs Lodestone from the start, and the tests need the camera free
    if d.status(&store).await.unwrap().running {
        control::stop(&store, &d).await.unwrap();
    }
    let mut tests = vec!["health", "capture", "latch", "recovery"];
    if var("LODESTAR_TEST_NO_TAG").is_ok() {
        tests.pop();
    }
    let chosen = var("LODESTAR_TEST_TESTS").ok();
    if let Some(chosen) = &chosen {
        tests = chosen.split(',').collect();
    }
    for &t in &tests {
        let r = bench::run(&store, &d, t).await.unwrap();
        println!("{t}: passed {}", r.passed);
        r.measures.iter().for_each(|m| println!("  {m:?}"));
    }
    assert_eq!(store.runs().unwrap().len(), tests.len());

    // A program that arrives broken must not replace the good one.
    assert!(device::install(&store, &d, &broken).await.is_err());
    assert!(d.status(&store).await.unwrap().version.is_some());
    // Start, and start again, which changes nothing. The speed test needs the camera free.
    // Changing to bench mode and back restarts it.
    for bench in [false, true, true, false] {
        control::start(&store, &d, bench).await.unwrap();
        let s = d.status(&store).await.unwrap();
        assert!(s.running && s.page && s.bench == bench, "{s:?}");
        assert_eq!(s.package.as_ref(), Some(&package.id));
    }
    let e = bench::run(&store, &d, "capture").await.unwrap_err();
    assert!(e.contains("Stop it first"), "{e}");
    // Bench mode lasts while it's held, and ends by itself soon after.
    control::start(&store, &d, true).await.unwrap();
    let hold = std::time::Duration::from_secs(25);
    let held = tokio::time::timeout(hold, control::hold_bench(&store, &d));
    assert!(held.await.is_err(), "it ended while held");
    assert!(d.status(&store).await.unwrap().bench);
    tokio::time::sleep(hold).await;
    let s = d.status(&store).await.unwrap();
    assert!(s.running && !s.bench, "{s:?}");
    assert_eq!(s.bench_ended.as_deref(), Some("alone"));
    // Installing over a running one brings it back.
    device::install(&store, &d, &package).await.unwrap();
    assert!(d.status(&store).await.unwrap().running);
    control::stop(&store, &d).await.unwrap();
    let s = d.status(&store).await.unwrap();
    assert!(!s.running && s.page, "{s:?}");
    control::start(&store, &d, true).await.unwrap();
    control::stop(&store, &d).await.unwrap();

    // Another machine answering at this address is refused.
    d.host_key = "SHA256:something-else".into();
    let e = d.status(&store).await.unwrap_err();
    assert!(e.contains("identity changed"), "{e}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Against a throwaway SSH server on a PC, so adding stops at the processor check, after
/// the key was saved. Needs LODESTAR_TEST_PORT and LODESTAR_TEST_PASSWORD too.
#[tokio::test]
#[ignore = "needs an SSH server"]
async fn password_leaves_a_key() {
    use lodestar_core::ssh::{Login, Session};
    let dir = std::env::temp_dir().join(format!("lodestar-pw-{}", std::process::id()));
    let store = Store::open(&dir).unwrap();
    let (host, user) = (
        var("LODESTAR_TEST_HOST").unwrap(),
        var("LODESTAR_TEST_USER").unwrap(),
    );
    let port = var("LODESTAR_TEST_PORT").unwrap().parse().unwrap();
    let new = |password: String| device::NewDevice {
        name: "pc".into(),
        host: host.clone(),
        port,
        user: user.clone(),
        password,
        key_path: None,
    };
    let e = device::add(&store, new("wrong".into())).await.unwrap_err();
    assert!(
        e.contains("didn't accept that username and password"),
        "{e}"
    );
    for _ in 0..2 {
        let password = var("LODESTAR_TEST_PASSWORD").unwrap();
        let e = device::add(&store, new(password)).await.unwrap_err();
        assert!(e.contains("64-bit Raspberry Pi"), "{e}");
    }
    let key = store.key().unwrap();
    let ssh = Session::connect(&host, port, &user, Login::Key(&key), None)
        .await
        .unwrap();
    let limit = std::time::Duration::from_secs(5);
    let out = ssh
        .run("cat ~/.ssh/authorized_keys", b"", limit)
        .await
        .unwrap();
    println!("{}", out.stdout);
    assert_eq!(
        out.stdout.lines().count(),
        2,
        "one old key without a newline, one new"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// Lists what's on this network, and checks that searching can stop and start again.
#[test]
#[ignore = "needs a network with something on it"]
fn finds_machines() {
    let finder = lodestar_core::discover::Finder::default();
    for _ in 0..2 {
        assert!(finder.nearby(&[]).unwrap().looking);
        std::thread::sleep(std::time::Duration::from_secs(6));
        let now = finder.nearby(&[]).unwrap();
        now.machines.iter().for_each(|m| println!("{m:?}"));
        assert!(!now.looking && !now.machines.is_empty());
        finder.stop();
    }
}

/// Only the robot connection test, on a device that has Lodestone.
#[tokio::test]
#[ignore = "needs a device"]
async fn robot_connection() {
    let dir = std::env::temp_dir().join(format!("lodestar-nt-{}", std::process::id()));
    let store = Store::open(&dir).unwrap();
    let new = device::NewDevice {
        name: "bench".into(),
        host: var("LODESTAR_TEST_HOST").unwrap(),
        port: var("LODESTAR_TEST_PORT").map_or(22, |p| p.parse().unwrap()),
        user: var("LODESTAR_TEST_USER").unwrap(),
        password: var("LODESTAR_TEST_PASSWORD").unwrap_or_default(),
        key_path: var("LODESTAR_TEST_KEY").ok().map(Into::into),
    };
    let d = device::add(&store, new).await.unwrap();
    let r = bench::run(&store, &d, "nt").await.unwrap();
    println!("passed {}, delays {:?}", r.passed, r.delays);
    r.measures.iter().for_each(|m| println!("  {m:?}"));
    std::fs::remove_dir_all(dir).unwrap();
}
