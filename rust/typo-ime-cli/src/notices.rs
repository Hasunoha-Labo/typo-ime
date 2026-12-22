//! The license notices of the crates the keyboard links, which the app's license screen shows.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use crate::data::Result;

/// The static library the keyboard links, and the platform it is built for.
const LIBRARY: &str = "typo-ime-c";
const TARGET: &str = "aarch64-apple-ios";

pub fn path(root: &Path) -> PathBuf {
    root.join("ios/App/Licenses/rust-crates.txt")
}

/// Every registry crate `typo-ime-c` links on the iPhone, each as a line with its name, version and
/// license expression and then its LICENSE-MIT file. Proc macros and build dependencies run only on
/// the Mac, so they are left out. A crate that offers no MIT license or ships no LICENSE-MIT is an
/// error, since how the app meets its license has to be decided by hand.
pub fn render(root: &Path) -> Result<String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--locked"])
        .args(["--filter-platform", TARGET, "--manifest-path"])
        .arg(root.join("rust/Cargo.toml"))
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let metadata: Value = serde_json::from_slice(&output.stdout)?;
    let packages = by_id(&metadata["packages"]);
    let nodes = by_id(&metadata["resolve"]["nodes"]);
    let start = packages
        .values()
        .find(|p| p["name"] == LIBRARY && p["source"].is_null())
        .and_then(|p| p["id"].as_str())
        .ok_or(format!("no {LIBRARY} package"))?;

    let mut seen = BTreeSet::from([start]);
    let mut queue = vec![start];
    let mut linked = BTreeSet::new();
    while let Some(id) = queue.pop() {
        for dep in list(&nodes[id]["deps"]) {
            let normal = list(&dep["dep_kinds"]).any(|kind| kind["kind"].is_null());
            let Some(dep_id) = dep["pkg"].as_str() else {
                continue;
            };
            let package = packages[dep_id];
            let proc_macro = list(&package["targets"])
                .any(|target| list(&target["kind"]).any(|kind| kind == "proc-macro"));
            if !normal || proc_macro || !seen.insert(dep_id) {
                continue;
            }
            if !package["source"].is_null() {
                linked.insert((text(&package["name"]), text(&package["version"]), dep_id));
            }
            queue.push(dep_id);
        }
    }

    let mut out = String::new();
    for (name, version, id) in linked {
        let license = text(&packages[id]["license"]);
        let offers_mit = license
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '.'))
            .any(|word| word == "MIT");
        if !offers_mit {
            return Err(format!("{name} {version} offers no MIT license ({license})").into());
        }
        let file = Path::new(text(&packages[id]["manifest_path"])).with_file_name("LICENSE-MIT");
        let mit = fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        if !out.is_empty() {
            out.push_str("\n---\n\n");
        }
        out.push_str(&format!("{name} {version} ({license})\n\n"));
        out.push_str(mit.replace("\r\n", "\n").trim());
        out.push('\n');
    }
    Ok(out)
}

fn by_id(items: &Value) -> HashMap<&str, &Value> {
    list(items)
        .filter_map(|item| Some((item["id"].as_str()?, item)))
        .collect()
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}
