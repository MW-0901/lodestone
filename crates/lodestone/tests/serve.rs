//! The camera's page over real HTTP, as `lodestone serve --attach` in a throwaway folder.
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

struct Page {
    child: Child,
    port: u16,
    dir: PathBuf,
}

impl Page {
    fn start(name: &str) -> Self {
        Self::start_with(name, &["--attach"], |_| {})
    }

    /// `prepare` gets the folder before the program starts in it.
    fn start_with(name: &str, more: &[&str], prepare: impl FnOnce(&std::path::Path)) -> Self {
        let dir = std::env::temp_dir().join(format!("lodestone-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let settings = dir.join("settings.json");
        fs::write(&settings, json!({"data_dir": dir.join("data")}).to_string()).unwrap();
        prepare(&dir);
        let mut child = Command::new(env!("CARGO_BIN_EXE_lodestone"))
            .args(["serve", "--host", "127.0.0.1", "--port", "0"])
            .args(more)
            .current_dir(&dir)
            .env("LODESTONE_SETTINGS", settings)
            .env("LODESTONE_WEB_SOCK", dir.join("sock"))
            .env("LODESTONE_PREVIEW", dir.join("preview"))
            .env("LODESTONE_LENS_PICTURE", dir.join("lens.jpg"))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port = line.split("port ").nth(1).unwrap();
        let port = port.split(',').next().unwrap().parse().unwrap();
        Self { child, port, dir }
    }

    /// Status, headers and body.
    fn ask(&self, method: &str, path: &str, more: &str, body: &str) -> (u16, String, Vec<u8>) {
        let mut to = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        let length = body.len();
        write!(
            to,
            "{method} {path} HTTP/1.1\r\nHost: cam\r\nConnection: close\r\n{more}\
             Content-Length: {length}\r\n\r\n{body}"
        )
        .unwrap();
        let mut all = Vec::new();
        to.read_to_end(&mut all).unwrap();
        let end = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8(all[..end].to_vec()).unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, head, all[end + 4..].to_vec())
    }

    fn get(&self, path: &str) -> Value {
        let (status, _, body) = self.ask("GET", path, "", "");
        assert_eq!(status, 200, "{path}");
        serde_json::from_slice(&body).unwrap()
    }

    fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let (status, _, body) = self.ask("POST", path, "", &body.to_string());
        (status, serde_json::from_slice(&body).unwrap())
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn settings_and_their_history() {
    let p = Page::start("page-settings");
    let s = p.get("/api/settings");
    assert_eq!(s["values"]["analog_gain"], s["defaults"]["analog_gain"]);
    assert_eq!(
        s["schema"][0]["key"].as_str().map(str::is_empty),
        Some(false)
    );

    let (status, s) = p.post(
        "/api/settings",
        json!({"changes": {"analog_gain": "77", "vblank_rows": 60}}),
    );
    assert_eq!((status, &s["values"]["analog_gain"]), (200, &json!(77)));
    assert_eq!(
        (&s["restart_keys"], &s["commit"]),
        (&json!(["vblank_rows"]), &Value::Null)
    );
    let (status, e) = p.post(
        "/api/settings",
        json!({"changes": {"analog_gain": "x", "nope": 1}}),
    );
    assert_eq!((status, e["errors"].as_object().unwrap().len()), (400, 2));

    let change = json!({"changes": {"analog_gain": 80}, "message": ""});
    let first = p.post("/api/settings", change).1["commit"].clone();
    assert_eq!(
        first["message"],
        Value::Null,
        "the first version already has it"
    );
    let change = json!({"changes": {"analog_gain": 90}, "message": "brighter"});
    let second = p.post("/api/settings", change).1["commit"].clone();
    assert_eq!(second["message"], "brighter");
    let old = p.get("/api/config")["log"][1]["sha"].clone();
    let (status, r) = p.post("/api/config/restore", json!({"sha": old}));
    assert_eq!((status, &r["values"]["analog_gain"]), (200, &json!(80)));
    let diff = p.get(&format!(
        "/api/config/diff?sha={}",
        second["sha"].as_str().unwrap()
    ));
    assert!(diff["text"].as_str().unwrap().contains("brighter"));
    assert_eq!(
        p.post("/api/config/branch", json!({"name": "a b", "create": true}))
            .0,
        409
    );

    // Importing starts from the defaults
    let (status, s) = p.post(
        "/api/settings/import",
        json!({"values": {"analog_gain": 50}}),
    );
    assert_eq!(
        (status, &s["values"]["vblank_rows"]),
        (200, &s["defaults"]["vblank_rows"])
    );
    let (_, head, _) = p.ask("GET", "/api/settings/export", "", "");
    assert!(head.contains("lodestone-settings.json"));

    // Locked: only unlocking works
    assert_eq!(
        p.post(
            "/api/settings",
            json!({"changes": {"competition_lock": true}})
        )
        .0,
        200
    );
    for (path, body) in [
        ("/api/settings", json!({"changes": {"analog_gain": 1}})),
        (
            "/api/settings",
            json!({"changes": {"analog_gain": 1, "competition_lock": false}}),
        ),
        (
            "/api/settings/import",
            json!({"values": {"competition_lock": false}}),
        ),
        ("/api/config/discard", json!({})),
        ("/api/layouts", json!({})),
        ("/api/pipeline", json!({"action": "stop"})),
    ] {
        assert_eq!(p.post(path, body).0, 423, "{path}");
    }
    assert_eq!(
        p.post(
            "/api/settings",
            json!({"changes": {"competition_lock": false}})
        )
        .0,
        200
    );
    assert_eq!(p.get("/api/settings")["values"]["analog_gain"], 50);
    let log = fs::read_to_string(p.dir.join("data/web.log")).unwrap();
    assert!(
        log.contains("settings from 127.0.0.1: {\"analog_gain\":[90,80]}")
            || log.contains("restored"),
        "{log}"
    );
}

#[test]
fn the_rest_of_the_page() {
    let p = Page::start("page-rest");
    let (status, head, body) = p.ask("GET", "/", "", "");
    assert!(
        status == 200 && head.contains("text/html") && body.starts_with(b"<!"),
        "{head}"
    );
    assert_eq!(p.ask("GET", "/../settings.json", "", "").0, 404);
    assert_eq!(p.ask("PUT", "/api/settings", "", "").0, 405);
    assert_eq!(p.ask("POST", "/api/settings", "", "{nope").0, 400);
    // Another site's page, open in the same browser
    let foreign = "Origin: http://elsewhere.example\r\n";
    assert_eq!(p.ask("POST", "/api/settings", foreign, "{}").0, 403);
    assert_eq!(
        p.ask("POST", "/api/settings", "Origin: http://cam\r\n", "{}")
            .0,
        200
    );

    let field = p.get("/api/field");
    let tags = field["tags"].as_array().unwrap();
    assert!(tags.len() > 20 && tags[0]["m"].as_array().unwrap().len() == 16);
    let layout = "ID,X,Y,Z,Z-Rotation,Y-Rotation,X-Rotation\n1,100,100,50,180,0,0\n";
    let (status, r) = p.post(
        "/api/layouts",
        json!({"name": "My event.CSV", "content": layout}),
    );
    assert_eq!((status, &r["name"]), (200, &json!("My event.csv")), "{r}");
    assert_eq!(
        p.post(
            "/api/settings",
            json!({"changes": {"field_layout": "My event.csv"}})
        )
        .0,
        200
    );
    assert_eq!(p.get("/api/field")["tags"].as_array().unwrap().len(), 1);
    for name in ["../x.txt", ".csv", "a/b", "x.csv"] {
        let (status, e) = p.post(
            "/api/layouts",
            json!({"name": name, "content": "not a layout"}),
        );
        assert!(status == 400 && e["error"].is_string(), "{name}: {e}");
    }

    assert_eq!(p.get("/api/rig")["tags"].as_array().unwrap().len(), 3);
    assert_eq!(
        p.post("/api/jobs/mount", json!({"rig": {"tags": []}})).0,
        400
    );
    assert_eq!(
        p.post("/api/jobs/latch", json!({})).0,
        409,
        "only when it runs the pipeline"
    );
    assert_eq!(p.post("/api/pipeline", json!({"action": "start"})).0, 400);

    // The board to print, and no lens picture before the first calibration
    let (status, head, png) = p.ask("GET", "/api/charuco.png", "", "");
    assert!(
        status == 200 && head.contains("charuco-11x8-24mm-DICT_5X5_250.png"),
        "{head}"
    );
    assert!(png.starts_with(b"\x89PNG"));
    assert_eq!(p.ask("GET", "/api/lens/frame.jpg", "", "").0, 404);
    assert_eq!(p.get("/api/pipeline")["supervised"], false);
    assert_eq!(p.get("/api/system")["version"], env!("CARGO_PKG_VERSION"));

    // A recorded run: listed, downloaded, deleted
    let run = p.dir.join("data/sessions/20261224-1");
    fs::create_dir_all(&run).unwrap();
    fs::write(
        run.join("summary.json"),
        r#"{"frames":5,"end_reason":"SIGTERM"}"#,
    )
    .unwrap();
    let list = p.get("/api/telemetry");
    assert_eq!(
        (&list["sessions"][0]["frames"], &list["sessions"][0]["live"]),
        (&json!(5), &json!(false))
    );
    let report = p.get("/api/telemetry/20261224-1/report");
    assert!(report["text"].as_str().unwrap().contains("no frames"));
    assert_eq!(p.ask("GET", "/api/telemetry/../report", "", "").0, 404);
    let (status, _, tar) = p.ask("GET", "/api/telemetry/20261224-1.tar", "", "");
    assert!(status == 200 && tar.starts_with(b"20261224-1") && tar.len() % 512 == 0);
    assert_eq!(p.ask("DELETE", "/api/telemetry/..", "", "").0, 404);
    assert_eq!(p.ask("DELETE", "/api/telemetry/20261224-1", "", "").0, 200);
    assert!(!run.exists());
}

#[test]
fn stops_when_told() {
    let mut p = Page::start("page-stop");
    // SAFETY: our own child, which hasn't been waited for.
    unsafe { libc::kill(p.child.id() as libc::pid_t, libc::SIGTERM) };
    assert!(p.child.wait().unwrap().success());
}

#[test]
fn syncing_with_a_repository() {
    let p = Page::start("page-sync");
    let now = p.get("/api/sync");
    assert_eq!(
        (&now["branch"], &now["link"]),
        (&json!("main"), &Value::Null)
    );
    assert_eq!(now["values"]["field_layout_file"], Value::Null);
    assert!(now["values"].get("cpu_core").is_none() && now["hardware"].is_string());

    let order = |expect: &Value, values: Value, layouts: Value, branch: &str| {
        json!({
            "expect": expect, "values": values, "layouts": layouts, "branch": branch,
            "repository": "abc", "repository_name": "robot-code", "commit": "0123456789",
        })
    };
    let gain = |g: i64| json!({"analog_gain": g, "mount_up": 0.5});
    let sync = |body: Value| p.post("/api/sync", body);
    let change = |c: Value| p.post("/api/settings", json!({"changes": c}));
    assert_eq!(change(json!({"cpu_core": 1})).0, 200);

    // Nothing is taken if anything is wrong
    let (status, e) = sync(order(
        &now["values"],
        json!({"analog_gain": 64, "new": 1}),
        json!({}),
        "main",
    ));
    assert_eq!((status, &e["unknown"]), (400, &json!(["new"])));
    for bad in [
        json!({"cpu_core": 2}),
        json!({"analog_gain": 1}),
        json!({"field_layout": "x.csv"}),
    ] {
        assert_eq!(sync(order(&now["values"], bad, json!({}), "main")).0, 400);
    }
    let stale = sync(order(&json!({}), gain(64), json!({}), "main"));
    assert_eq!(stale.0, 409);
    assert_eq!(p.get("/api/sync")["values"], now["values"]);

    let layout = "ID,X,Y,Z,Z-Rotation,Y-Rotation,X-Rotation\n1,100,100,50,180,0,0\n";
    let mut values = gain(64);
    values["field_layout"] = json!("event.csv");
    let body = order(&now["values"], values, json!({"event.csv": layout}), "main");
    let (status, r) = sync(body);
    assert_eq!((status, &r["restarted"]), (200, &json!(false)), "{r}");
    let linked = p.get("/api/sync");
    assert_eq!(linked["link"]["repository_name"], "robot-code");
    assert_eq!(linked["link"]["values"]["analog_gain"], 64);
    // No lens came with it
    assert!(linked["link"]["values"].get("fx").is_none());
    assert!(linked["values"]["field_layout_file"].is_string());
    let s = p.get("/api/settings");
    assert_eq!(s["values"]["cpu_core"], 1, "stays on the camera");
    assert_eq!(p.get("/api/field")["tags"].as_array().unwrap().len(), 1);

    assert_eq!(p.get("/api/sync/layout")["text"], layout);

    // main is read-only, but not for what belongs to the device
    assert_eq!(change(json!({"analog_gain": 90})).0, 423);
    let (status, e) = p.post("/api/settings/import", json!({"values": {}}));
    assert!(status == 423 && e["error"].as_str().unwrap().contains("robot-code"));
    assert_eq!(p.post("/api/layouts", json!({})).0, 423);
    assert_eq!(change(json!({"cpu_core": 2})).0, 200);
    let (status, _) = p.post(
        "/api/config/branch",
        json!({"name": "try/gain", "create": true}),
    );
    assert_eq!(status, 200);
    assert_eq!(change(json!({"analog_gain": 90})).0, 200);
    let tried = p.get("/api/sync");
    assert_eq!(
        (&tried["branch"], &tried["link"]["branch"]),
        (&json!("try/gain"), &json!("main"))
    );

    // Saved to the repository
    let saved = |branch: &str| {
        json!({"values": tried["values"], "repository": "abc", "repository_name": "robot-code",
               "branch": branch, "commit": "fedcba"})
    };
    assert_eq!(p.post("/api/sync/saved", saved("main")).0, 409);
    let (status, r) = p.post("/api/sync/saved", saved("try/gain"));
    assert_eq!((status, &r["link"]["commit"]), (200, &json!("fedcba")));

    // Back to main, with the layout that's built in
    let shipped = p.get("/api/settings")["defaults"]["field_layout"].clone();
    let values = json!({"analog_gain": 90, "field_layout": shipped, "field_layout_file": null});
    let (status, r) = sync(order(&r["values"], values, json!({}), "main"));
    assert_eq!(
        (status, &r["report"]["branch"]),
        (200, &json!("main")),
        "{r}"
    );
    assert_eq!(
        r["report"]["values"]["mount_up"], 0.5,
        "not mentioned, so not changed"
    );
    assert_eq!(p.get("/api/settings")["values"]["cpu_core"], 2);
    let log = p.get("/api/config")["log"][0]["message"].clone();
    assert_eq!(log, "Sync with main of robot-code (0123456)");

    assert_eq!(change(json!({"competition_lock": true})).0, 200);
    let now = p.get("/api/sync");
    assert_eq!(
        sync(order(&now["values"], gain(20), json!({}), "main")).0,
        423
    );
}

#[test]
fn a_sync_that_breaks_lodestone_is_undone() {
    // Two gray strips instead of a camera
    let options = ["--", "--no-record", "--replay", "gray.ldrp"];
    let p = Page::start_with("page-undo", &options, |dir| {
        let mut replay = b"LDRP\x02\0\0\0".to_vec();
        for y in [100i32, 400] {
            replay.extend(y.to_le_bytes());
            replay.extend(vec![90u8; 1280 * 300]);
        }
        fs::write(dir.join("gray.ldrp"), replay).unwrap();
    });
    let begun = std::time::Instant::now();
    let runs = || p.get("/api/sync")["running"] == true && p.get("/api/pipeline")["restarts"] == 0;
    while !runs() {
        assert!(begun.elapsed().as_secs() < 20);
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    std::thread::sleep(std::time::Duration::from_secs(1));
    let sync = |values: Value| {
        let now = p.get("/api/sync")["values"].clone();
        let body = json!({"expect": now, "values": values, "branch": "main", "commit": "0123456",
                          "repository": "abc", "repository_name": "robot-code"});
        p.post("/api/sync", body)
    };
    let pid = || p.get("/api/pipeline")["pid"].clone();
    let first = pid();
    // Live settings don't need a restart
    let (status, r) = sync(json!({"disabled_tags": [3]}));
    assert_eq!((status, &r["restarted"]), (200, &json!(false)), "{r}");
    assert_eq!(pid(), first);
    let (status, r) = sync(json!({"vblank_rows": 100}));
    assert_eq!((status, &r["restarted"]), (200, &json!(true)), "{r}");
    assert_ne!(pid(), first);

    // From now on it can't start
    fs::remove_file(p.dir.join("gray.ldrp")).unwrap();
    let link = p.get("/api/sync")["link"].clone();
    let (status, e) = sync(json!({"vblank_rows": 200, "disabled_tags": [4]}));
    let why = e["error"].as_str().unwrap();
    assert!(
        status == 500 && why.contains("the old ones are back"),
        "{why}"
    );
    let now = p.get("/api/sync");
    assert_eq!(
        (
            &now["values"]["vblank_rows"],
            &now["values"]["disabled_tags"]
        ),
        (&json!(100), &json!([3]))
    );
    assert_eq!(now["link"], link);
    assert_eq!(p.get("/api/config")["dirty"], json!([]));
}
