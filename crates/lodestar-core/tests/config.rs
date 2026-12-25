//! Config sync against cameras: three, reached over SSH, whose settings may be changed. They can
//! be containers that run `lodestone serve --attach` and sshd.
//!
//!     LODESTAR_TEST_CAMERAS=127.0.0.1:2201,127.0.0.1:2202,127.0.0.1:2203 \
//!     LODESTAR_TEST_USER=cam LODESTAR_TEST_KEY=key \
//!     cargo test -p lodestar-core --test config -- --ignored --nocapture
use lodestar_core::config::{self, Camera, Order, Overview, Save};
use lodestar_core::device::Device;
use lodestar_core::ssh::{Login, Session};
use lodestar_core::store::{Store, load_key};
use lodestone_common::sync::State;
use serde_json::{Value, json};
use std::env::var;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

fn git(folder: &Path, args: &[&str]) -> String {
    let mut c = Command::new("git");
    c.arg("-C").arg(folder).args(args);
    let out = c.output().unwrap();
    let why = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "git {args:?}: {why}");
    String::from_utf8(out.stdout).unwrap().trim().into()
}

fn merge(folder: &Path, branch: &str) {
    git(folder, &["merge", "-q", "--no-ff", "-m", "Merge", branch]);
}

/// Changes a setting the way the camera's page does.
async fn change(store: &Store, device: &str, changes: Value) -> String {
    let ssh = store.device(device).unwrap().connect(store).await.unwrap();
    let body = json!({"changes": changes}).to_string();
    let command = "curl -s -o /dev/null -w '%{http_code}' --data-binary @- http://127.0.0.1:5800/api/settings";
    let out = ssh
        .run(command, body.as_bytes(), Duration::from_secs(5))
        .await;
    ssh.close().await;
    out.unwrap().stdout
}

fn states(o: &Overview) -> Vec<State> {
    let state = |c: &Camera| c.comparison.as_ref().expect("connected").state;
    o.cameras.iter().map(state).collect()
}

/// The app's window is JavaScript, where 90.0 is 90.
fn like_javascript(values: &config::Values) -> config::Values {
    let whole = |v: &Value| v.as_f64().filter(|f| v.is_f64() && f.fract() == 0.0);
    let plain = |v: &Value| whole(v).map_or(v.clone(), |f| json!(f as i64));
    values.iter().map(|(k, v)| (k.clone(), plain(v))).collect()
}

fn order(o: &Overview, i: usize) -> Order {
    Order {
        device: o.cameras[i].device.clone(),
        commit: o
            .source
            .as_ref()
            .unwrap()
            .main
            .as_ref()
            .unwrap()
            .commit
            .clone(),
        expect: like_javascript(&o.cameras[i].report.as_ref().unwrap().values),
        anyway: false,
    }
}

#[tokio::test]
#[ignore = "needs three cameras"]
async fn from_first_time_to_the_pits() {
    let dir = std::env::temp_dir().join(format!("lodestar-config-{}", std::process::id()));
    let store = Store::open(dir.join("store")).unwrap();
    let key_path = var("LODESTAR_TEST_KEY").unwrap();
    let key = load_key(Path::new(&key_path)).unwrap();
    let user = var("LODESTAR_TEST_USER").unwrap();
    for (name, at) in ["d-a", "d-b", "d-c"]
        .iter()
        .zip(var("LODESTAR_TEST_CAMERAS").unwrap().split(','))
    {
        let (host, port) = at.split_once(':').unwrap();
        let port = port.parse().unwrap();
        let ssh = Session::connect(host, port, &user, Login::Key(&key), None)
            .await
            .unwrap();
        let host_key = ssh.host_key.clone();
        ssh.close().await;
        let (name, host) = (name.to_string(), host.to_string());
        let user = user.clone();
        let key_path = Some(key_path.clone().into());
        store
            .add_device(Device {
                camera: None,
                name,
                host,
                port,
                user,
                host_key,
                key_path,
            })
            .unwrap();
    }
    let robot = dir.join("robot-code");
    std::fs::create_dir_all(&robot).unwrap();
    git(&robot, &["init", "-q", "-b", "main"]);
    git(&robot, &["config", "user.name", "Someone"]);
    git(&robot, &["config", "user.email", "someone@example.com"]);
    git(
        &robot,
        &["commit", "-q", "--allow-empty", "-m", "Robot code"],
    );
    let look = || async { config::overview(&store).await.unwrap() };

    // First time
    assert!(look().await.source.is_none());
    config::link(&store, &robot).unwrap();
    assert!(look().await.source.unwrap().empty);
    let all = ["d-a", "d-b", "d-c"].map(String::from);
    config::create(&store, "lodestone/first", &all)
        .await
        .unwrap();
    assert!(
        config::create(&store, "lodestone/first", &all)
            .await
            .is_err()
    );
    merge(&robot, "lodestone/first");
    let o = look().await;
    assert_eq!(states(&o), [State::New; 3]);
    let source = o.source.as_ref().unwrap();
    assert!(source.problems.is_empty() && source.missing.is_empty() && source.cameras.len() == 3);
    let names: Vec<_> = o
        .cameras
        .iter()
        .map(|c| c.report.as_ref().unwrap().name.clone())
        .collect();
    for i in 0..3 {
        config::sync(&store, &order(&o, i)).await.unwrap();
    }
    assert_eq!(states(&look().await), [State::InSync; 3]);
    assert_eq!(
        change(&store, "d-a", json!({"analog_gain": 90})).await,
        "423"
    );

    // Trying something on one camera
    config::start_branch(&store, "d-a", "lodestone/try")
        .await
        .unwrap();
    assert_eq!(
        change(&store, "d-a", json!({"analog_gain": 90, "mount_up": 0.5})).await,
        "200"
    );
    let o = look().await;
    assert_eq!(states(&o), [State::OnBranch, State::InSync, State::InSync]);
    let first = o.cameras[0].comparison.as_ref().unwrap();
    assert_eq!(first.unsaved, ["analog_gain", "mount_up"]);
    assert_eq!(
        store.copy(&names[0]).unwrap().unwrap().report.values["analog_gain"],
        90
    );

    // If it breaks now, nothing is lost
    let all = store.devices().unwrap();
    store.remove_device("d-a").unwrap();
    let gone = look().await.gone;
    assert_eq!(
        (gone.len(), gone[0].report.name.as_str()),
        (1, names[0].as_str())
    );
    assert_eq!(gone[0].comparison.changes.len(), 2);
    for d in &all[1..] {
        store.remove_device(&d.name).unwrap();
    }
    for d in all {
        store.add_device(d).unwrap();
    }
    assert!(look().await.gone.is_empty());

    // For all of them, in the pits
    let own = config::own_values(&store, &names[0], &["analog_gain".into()]).unwrap();
    println!("own values: {own:?}");
    let save = Save {
        camera: names[0].clone(),
        branch: "lodestone/try".into(),
        for_all: vec!["analog_gain".into()],
        drop_own: own
            .iter()
            .map(|o| (o.camera.clone(), o.key.clone()))
            .collect(),
        message: "Brighter".into(),
    };
    config::save(&store, &save).await.unwrap();
    let o = look().await;
    assert!(o.cameras[0].comparison.as_ref().unwrap().unsaved.is_empty());
    for i in 1..3 {
        let expect = order(&o, i).expect;
        let r = config::use_branch(&store, &o.cameras[i].device, "lodestone/try", &expect).await;
        assert_eq!(r.unwrap().values["analog_gain"], 90);
    }
    let o = look().await;
    assert_eq!(states(&o), [State::OnBranch; 3]);
    assert_eq!(
        o.cameras[1].report.as_ref().unwrap().values["mount_up"],
        0.0
    );

    // Merged: back to main
    merge(&robot, "lodestone/try");
    let o = look().await;
    assert_eq!(states(&o), [State::Merged; 3]);
    for i in 0..3 {
        config::sync(&store, &order(&o, i)).await.unwrap();
    }
    let o = look().await;
    assert_eq!(states(&o), [State::InSync; 3]);

    // Someone else's change on main, an order that's out of date, and mistakes
    let shared = robot.join("lodestone-config/shared.json");
    let text = std::fs::read_to_string(&shared).unwrap();
    std::fs::write(
        &shared,
        text.replace("\"analog_gain\": 90", "\"analog_gain\": 40"),
    )
    .unwrap();
    assert_eq!(
        states(&look().await),
        [State::InSync; 3],
        "not committed yet"
    );
    git(&robot, &["commit", "-q", "-am", "Darker"]);
    assert!(
        config::sync(&store, &order(&o, 0))
            .await
            .unwrap_err()
            .contains("main changed")
    );
    let o = look().await;
    assert_eq!(states(&o), [State::Outdated; 3]);
    let mut late = order(&o, 0);
    late.expect.insert("analog_gain".into(), json!(91));
    let e = config::sync(&store, &late).await.unwrap_err();
    assert!(e.contains("changed in the meantime"), "{e}");
    config::sync(&store, &order(&o, 0)).await.unwrap();

    // Only code changed: nothing to do
    git(&robot, &["commit", "-q", "--allow-empty", "-m", "Code"]);
    assert_eq!(
        states(&look().await),
        [State::InSync, State::Outdated, State::Outdated]
    );

    // A commit this computer doesn't have
    let commit = git(&robot, &["rev-parse", "HEAD"]);
    std::fs::write(
        &shared,
        text.replace("\"analog_gain\": 90", "\"analog_gain\": 30"),
    )
    .unwrap();
    git(&robot, &["commit", "-q", "-am", "Darkest"]);
    let o = look().await;
    config::sync(&store, &order(&o, 2)).await.unwrap();
    git(&robot, &["reset", "-q", "--hard", &commit]);
    git(&robot, &["reflog", "expire", "--expire=now", "--all"]);
    git(&robot, &["gc", "-q", "--prune=now"]);
    let o = look().await;
    assert_eq!(states(&o)[2], State::Newer);
    let mut newer = order(&o, 2);
    assert!(
        config::sync(&store, &newer)
            .await
            .unwrap_err()
            .contains("Pull first")
    );
    newer.anyway = true;
    config::sync(&store, &newer).await.unwrap();

    std::fs::write(&shared, "{").unwrap();
    git(&robot, &["commit", "-q", "-am", "Oops"]);
    let o = look().await;
    let problems = &o.source.as_ref().unwrap().problems;
    assert_eq!(problems[0].file, "shared.json");
    assert!(o.cameras.iter().all(|c| c.comparison.is_none()));
    std::fs::remove_dir_all(dir).unwrap();
}
