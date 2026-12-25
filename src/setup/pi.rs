//! The recorder of Pi: a package that Pi reads from the marketplace folder.
use super::*;
use std::path::Component as Part;

const RECORDER: &str = "pi/recorder.ts";

/// The folder with the settings of Pi. Pi resolves relative paths from here.
fn agent_home(home: &Path) -> PathBuf {
    env::var_os("PI_CODING_AGENT_DIR")
        .map(|chosen| rc_troll_hooks::pi_home(Path::new(&chosen), home))
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".pi/agent"))
}

fn package(market: &Path) -> PathBuf {
    market.join("plugins/remote-come-troll")
}

/// Pi follows `..` in the text of a path before it looks at links, so this does the same.
fn resolve(base: &Path, source: &str) -> PathBuf {
    let mut path = PathBuf::new();
    for part in base.join(source).components() {
        match part {
            Part::ParentDir => {
                path.pop();
            }
            Part::CurDir => {}
            part => path.push(part),
        }
    }
    path.canonicalize().unwrap_or(path)
}

/// Our entry in the list of packages: a text, or an object with filters.
fn entry<'a>(settings: &'a Value, base: &Path, package: &Path) -> Option<&'a Value> {
    let package = resolve(base, package.to_str()?);
    settings["packages"].as_array()?.iter().find(|entry| {
        entry["source"]
            .as_str()
            .or(entry.as_str())
            .is_some_and(|source| resolve(base, source) == package)
    })
}

/// The rules of `pi config` name one path.
fn is_recorder(path: &str) -> bool {
    path.strip_prefix("./").unwrap_or(path) == RECORDER
}

/// A pattern names the file or its path. With a leading `./` it matches nothing.
fn matches_recorder(pattern: &str) -> bool {
    [RECORDER, "recorder.ts"]
        .iter()
        .any(|name| match pattern.split_once('*') {
            None => pattern == *name,
            Some((start, rest)) => {
                name.starts_with(start) && name.ends_with(rest.trim_start_matches(['*', '/']))
            }
        })
}

/// `pi config` writes `-path` to turn a file off and `+path` to turn it on again. A user can also
/// write `!pattern` for all but this, or a plain pattern for only this. The later rule here wins.
fn records(entry: &Value) -> bool {
    let quiet = entry["autoload"] == false;
    let Some(rules) = entry["extensions"].as_array() else {
        return !quiet;
    };
    let rules: Vec<_> = rules.iter().filter_map(Value::as_str).collect();
    let named = |mark: char, hits: fn(&str) -> bool| {
        let marked = rules.iter().filter_map(|rule| rule.strip_prefix(mark));
        marked.into_iter().any(hits)
    };
    let mut plain = rules
        .iter()
        .filter(|rule| !rule.starts_with(['+', '-', '!']))
        .peekable();
    let all = !quiet && !rules.is_empty() && plain.peek().is_none();
    let chosen = all || plain.any(|rule| matches_recorder(rule));
    let hidden = named('!', matches_recorder);
    ((chosen && !hidden) || named('+', is_recorder)) && !named('-', is_recorder)
}

fn current(package: &Path) -> bool {
    matching_files(package, &["package.json", "pi/", "skills/"])
}

fn registration(base: &Path, package: &Path) -> Result<Value, String> {
    let mut row = json!({"profile":".pi","enabled":false,"current":false,"version":null,
        "direct":false,"legacy":null});
    let file = base.join("settings.json");
    if !file.exists() {
        return Ok(row);
    }
    let settings: Value = serde_json::from_slice(&fs::read(file).map_err(err)?)
        .map_err(|_| "Cannot read the Pi settings")?;
    let Some(entry) = entry(&settings, base, package) else {
        return Ok(row);
    };
    let manifest = fs::read(package.join("package.json")).unwrap_or_default();
    row["enabled"] = json!(records(entry) && package.join(RECORDER).is_file());
    row["current"] = json!(current(package));
    row["version"] =
        serde_json::from_slice::<Value>(&manifest).unwrap_or_default()["version"].take();
    Ok(row)
}

pub(super) fn report(home: &Path, market: &Path) -> Value {
    if local_program("pi").is_none() {
        return json!({"available":false,"profiles":[]});
    }
    let row = registration(&agent_home(home), &package(market))
        .unwrap_or_else(|error| json!({"profile":".pi","error":error}));
    json!({"available":true,"profiles":[row]})
}

pub(super) fn install(bin: &Path, home: &Path, market: &Path) -> Result<(), String> {
    let base = agent_home(home);
    let package = package(market);
    let run = |action: &str| {
        let mut command = Command::new(bin);
        command
            .current_dir(home)
            .env("PATH", local_path())
            .env("PI_CODING_AGENT_DIR", &base)
            .arg(action)
            .arg(&package)
            .stdin(Stdio::null());
        output(&mut command, 20).map_err(|e| format!("pi {action}: {e}"))
    };
    let before = registration(&base, &package)?;
    if before["enabled"] == true {
        return Ok(());
    }
    // A new install keeps the filter that turned the recorder off. Only the user starts this, so
    // the entry can go and come back without the filter.
    if before["version"].is_string() {
        run("remove")?;
    }
    run("install")?;
    let after = registration(&base, &package)?;
    if after["enabled"] != true || after["current"] != true {
        return Err(
            "Pi did not keep the recorder. Check the packages in its settings.json.".into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(list: Value) -> Value {
        json!({"source":"../troll","extensions":list})
    }

    #[test]
    fn the_filters_of_pi_decide_if_the_recorder_runs() {
        for on in [
            json!("../troll"),
            json!({"source":"../troll"}),
            json!({"source":"../troll","skills":[]}),
            rules(json!(["+pi/recorder.ts"])),
            rules(json!(["-pi/other.ts"])),
            rules(json!(["-recorder.ts"])),
            rules(json!(["!./pi/recorder.ts"])),
            rules(json!(["pi/*"])),
            rules(json!(["!pi/*", "+pi/recorder.ts"])),
            json!({"source":"../troll","autoload":false,"extensions":["+pi/recorder.ts"]}),
        ] {
            assert!(records(&on), "{on}");
        }
        for off in [
            rules(json!([])),
            rules(json!(["-pi/recorder.ts"])),
            rules(json!(["-./pi/recorder.ts"])),
            rules(json!(["+pi/recorder.ts", "-pi/recorder.ts"])),
            rules(json!(["!**/recorder.ts"])),
            rules(json!(["pi/other.ts"])),
            rules(json!(["./pi/recorder.ts"])),
            json!({"source":"../troll","autoload":false}),
        ] {
            assert!(!records(&off), "{off}");
        }
    }

    #[test]
    fn the_report_finds_the_package_by_a_relative_or_an_absolute_path() {
        let home = tempfile::tempdir().unwrap();
        let base = home.path().join(".pi/agent");
        let package = home.path().join("market/plugins/remote-come-troll");
        fs::create_dir_all(&base).unwrap();
        let settings = base.join("settings.json");
        let row = || registration(&base, &package).unwrap();
        assert_eq!(row()["enabled"], false, "without settings");
        for (path, bytes) in ASSETS {
            let Some(name) = path.strip_prefix(PLUGIN) else {
                continue;
            };
            deploy(&package.join(name), bytes, 0o600).unwrap();
        }
        let list = |source: &str| {
            let text = json!({"packages":["npm:made-up", source]}).to_string();
            fs::write(&settings, text).unwrap();
        };
        list("../../elsewhere/remote-come-troll");
        assert_eq!(row()["enabled"], false, "another folder");
        for source in [
            "../../market/plugins/remote-come-troll",
            package.to_str().unwrap(),
        ] {
            list(source);
            let row = row();
            assert_eq!(row["enabled"], true, "{source}");
            assert_eq!(row["current"], true, "{source}");
            assert!(row["version"].is_string(), "{source}");
        }
        fs::write(package.join(RECORDER), "an older text").unwrap();
        assert_eq!(row()["current"], false);
        assert_eq!(row()["enabled"], true);
        fs::write(&settings, "not json").unwrap();
        assert!(registration(&base, &package).is_err());
    }
}
