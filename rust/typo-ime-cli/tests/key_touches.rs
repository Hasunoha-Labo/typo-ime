use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use typo_ime_cli::trials::{Half, half};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        if cfg!(target_os = "macos") {
            let _ = Command::new("/usr/bin/trash")
                .arg("-s")
                .arg(&self.0)
                .status();
        } else {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

fn read_report(root: &Path, name: &str) -> Value {
    let mut value: Value = serde_json::from_slice(&fs::read(root.join(name)).unwrap()).unwrap();
    value.as_object_mut().unwrap().remove("created");
    value
}

#[test]
fn key_touches_do_not_change_trials_fit_or_fit_check() {
    let root = std::env::temp_dir().join(format!("ime-key-touches-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let scratch = Scratch(root);
    let root = &scratch.0;
    fs::create_dir(root.join("data")).unwrap();
    for dir in ["lexicon", "english"] {
        symlink(
            typo_ime_cli::data::root().join("data").join(dir),
            root.join("data").join(dir),
        )
        .unwrap();
    }

    let run = |args: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_typo-ime"))
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    };
    let reports = |with_touches| {
        let ids = (1..=30).map(|i| format!("p{i:03}"));
        let lines: Vec<_> = ids
            .filter(|id| half(id).is_some_and(|h| matches!(h, Half::Fit | Half::Held)))
            .enumerate()
            .map(|(i, id)| {
                let offset = i as f64 / 100.0;
                let mut row = json!({
                    "id": id, "prompt_id": id, "prompt": "か", "reading": "か", "text": "か",
                    "keyboard": "typo", "mode": "fix", "elapsed_ms": 150,
                    "layout": {"name": "iphone-390-ios27", "version": 3},
                    "taps": [
                        {"key":"k","x":7.5 + offset,"y":3.2,"t":0,"down_t":null,"up_t":0},
                        {"key":"a","x":0.6,"y":3.2 + offset,"t":50,"down_t":null,"up_t":50}
                    ],
                    "compositions": [
                        {"text":"か","end":"enter","candidate":null,"keys":2,"typed":2,
                         "backspaces":0,"whole":true,"spaces":1}
                    ]
                });
                if with_touches {
                    row["compositions"][0]["key_touches"] = json!([
                        {"key":"space","phase":"applied","x":5,"y":6.0 + offset,"bottom_y":6.4,"t":100},
                        {"key":"enter","phase":"early","x":9,"y":6.4 + offset,"bottom_y":6.4,"t":125},
                        {"key":"enter","phase":"applied","x":9,"y":6.0 + offset,"bottom_y":6.4,"t":150}
                    ]);
                }
                row.to_string()
            })
            .collect();
        fs::write(root.join("input.jsonl"), lines.join("\n")).unwrap();
        run(&["trials", "input.jsonl", "--name", "replay", "--show", "0"]);
        run(&["fit", "input.jsonl", "--out", "fit.json"]);
        run(&[
            "fit-check",
            "input.jsonl",
            "--name",
            "fit-check",
            "--params",
            "fit.json",
        ]);
        let mut replay = read_report(root, "reports/replay.json");
        replay["decoder"]
            .as_object_mut()
            .unwrap()
            .remove("latency_ms");
        [
            replay,
            read_report(root, "fit.json"),
            read_report(root, "reports/fit-check.json"),
        ]
    };

    let old = reports(false);
    assert_eq!(old[0]["data"]["replayed"], 30);
    assert_eq!(old[1]["fit"]["trials"], 15);
    assert_eq!(old[2]["trials"], 15);
    assert_eq!(reports(true), old);
}
