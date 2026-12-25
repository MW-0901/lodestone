//! Writes to a real drive through UDisks, on a computer where that's safe:
//! `LODESTAR_TEST_DRIVE=sdb LODESTAR_TEST_IMAGE=lodestone.img.xz cargo test -p lodestar-core
//! --features udisks --test drive -- --ignored --nocapture`. It **erases the drive**.
#![cfg(feature = "udisks")]
use lodestar_core::flash;
use std::path::Path;

#[test]
#[ignore = "erases a drive"]
fn flashes_a_drive() {
    let var = |name| std::env::var(name).expect(name);
    let found = flash::drives();
    println!("{found:#?}");
    let id = var("LODESTAR_TEST_DRIVE");
    let drive = found.drives.iter().find(|d| d.id == id);
    let drive = drive.expect("Lodestar doesn't offer that drive");
    let image = var("LODESTAR_TEST_IMAGE");
    let run = |drive| {
        flash::flash(
            Path::new("images"),
            Some(Path::new(&image)),
            &flash::Target::Drive(drive),
            &flash::Progress::default(),
            flash::open_with_udisks,
        )
    };
    let other = flash::Drive {
        seq: drive.seq + 1000,
        ..drive.clone()
    };
    assert!(run(&other).unwrap_err().contains("was unplugged"));
    run(drive).unwrap();
}
