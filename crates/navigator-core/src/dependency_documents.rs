//! Unverified documentation choices for restored packages. This deliberately
//! does not infer an assembly binding, evaluate MSBuild, or execute a helper.
//! All target frameworks are searched; stale restore data is still only a hint.
use anyhow::Result;
use quick_xml::{events::Event, Reader};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

const MAX_ASSETS: usize = 8 * 1024 * 1024;
const MAX_XML: usize = 4 * 1024 * 1024;
const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_FILES: usize = 256;
const MAX_CHOICES: usize = 32;

#[derive(Debug, Default)]
pub(crate) struct Matches {
    pub locations: Vec<Value>,
    pub bytes: usize,
    pub files: usize,
    pub truncated: bool,
}

// Avoid special files, unbounded reads, and symlink escapes from a package root.
fn read(path: &Path, max: usize, bytes_read: &mut usize) -> Option<String> {
    let max = max.min(MAX_BYTES.saturating_sub(*bytes_read));
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > max as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    let result = file.take(max as u64 + 1).read_to_end(&mut bytes);
    *bytes_read += bytes.len();
    result.ok()?;
    if bytes.len() > max {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn relative(text: &str) -> Option<&Path> {
    let path = Path::new(text);
    (!text.is_empty()
        && !text.contains('\\')
        && path.components().all(|c| matches!(c, Component::Normal(_))))
    .then_some(path)
}

fn assets(root: &Path, source: &Path) -> Option<PathBuf> {
    for dir in source.parent()?.ancestors().take(32) {
        if !dir.starts_with(root) {
            break;
        }
        let candidate = dir.join("obj/project.assets.json");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub(crate) fn available(root: &Path, source: &Path) -> bool {
    assets(root, source).is_some()
}

pub(crate) fn find(root: &Path, source: &Path, name: &str) -> Result<Matches> {
    let mut found = Matches::default();
    if name.is_empty() || name.len() > 256 {
        return Ok(found);
    }
    crate::cancellation::check()?;
    let Some(file) = assets(root, source) else {
        return Ok(found);
    };
    let Some(text) = read(&file, MAX_ASSETS, &mut found.bytes) else {
        found.truncated = true;
        return Ok(found);
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Ok(found);
    };
    let (Some(folders), Some(libraries), Some(targets)) = (
        value["packageFolders"].as_object(),
        value["libraries"].as_object(),
        value["targets"].as_object(),
    ) else {
        return Ok(found);
    };
    if folders.len() > 8 || libraries.len() > 4096 || targets.len() > 32 {
        found.truncated = true;
        return Ok(found);
    }
    let roots = folders
        .keys()
        .filter_map(|folder| {
            let path = Path::new(folder);
            path.is_absolute()
                .then(|| path.canonicalize().ok())
                .flatten()
        })
        .collect::<Vec<_>>();
    let mut files = BTreeSet::new();
    let mut visits = 0;
    'targets: for target in targets.values().filter_map(Value::as_object) {
        for (key, entry) in target {
            crate::cancellation::check()?;
            let Some(library) = libraries.get(key) else {
                continue;
            };
            if library["type"] != "package" {
                continue;
            }
            let Some(package) = library["path"].as_str().and_then(relative) else {
                continue;
            };
            let Some(compile) = entry["compile"].as_object() else {
                continue;
            };
            for item in compile.keys() {
                crate::cancellation::check()?;
                visits += 1;
                if visits > 4096 {
                    found.truncated = true;
                    break 'targets;
                }
                let Some(item) =
                    relative(item).filter(|p| p.extension().is_some_and(|e| e == "dll"))
                else {
                    continue;
                };
                for folder in &roots {
                    let path = folder.join(package).join(item).with_extension("xml");
                    let Ok(path) = path.canonicalize() else {
                        continue;
                    };
                    if !path.starts_with(folder) {
                        continue;
                    }
                    files.insert(path);
                    if files.len() >= MAX_FILES {
                        found.truncated = true;
                        break 'targets;
                    }
                }
            }
        }
    }
    for file in files {
        crate::cancellation::check()?;
        let Some(file_name) = file.to_str() else {
            continue;
        };
        let remaining = MAX_BYTES.saturating_sub(found.bytes);
        if remaining == 0 || found.locations.len() == MAX_CHOICES {
            found.truncated = true;
            break;
        }
        let Some(text) = read(&file, MAX_XML.min(remaining), &mut found.bytes) else {
            found.truncated = true;
            continue;
        };
        found.files += 1;
        // Most assemblies cannot contain this spelling. Avoid parsing their XML.
        if !text.contains(name) {
            continue;
        }
        let mut reader = Reader::from_str(&text);
        let mut events = 0;
        loop {
            crate::cancellation::check()?;
            events += 1;
            if events > 200_000 {
                found.truncated = true;
                break;
            }
            let start = reader.buffer_position() as usize;
            match reader.read_event() {
                Ok(Event::Start(tag) | Event::Empty(tag)) if tag.name().as_ref() == "member" => {
                    let id = tag
                        .attributes()
                        .filter_map(|a| a.ok())
                        .find(|a| a.key.as_ref() == "name");
                    let Some(id) = id else { continue };
                    let id = id.value.as_ref();
                    let Some(full) = id.strip_prefix("T:") else {
                        continue;
                    };
                    let leaf = full
                        .rsplit('.')
                        .next()
                        .unwrap_or(full)
                        .split('`')
                        .next()
                        .unwrap_or("");
                    if leaf != name {
                        continue;
                    }
                    let end = reader.buffer_position() as usize;
                    let raw = &text[start..end];
                    let Some(id_start) = raw.find(id) else {
                        continue;
                    };
                    let offset = start + id_start + 2 + full.rfind('.').map_or(0, |i| i + 1);
                    let prefix = &text[..offset];
                    let line = prefix.bytes().filter(|b| *b == b'\n').count();
                    let character = prefix
                        .rsplit('\n')
                        .next()
                        .unwrap_or("")
                        .encode_utf16()
                        .count();
                    let location = json!({"uri":crate::project::uri(file_name),"range":{"start":{"line":line,"character":character},"end":{"line":line,"character":character+name.encode_utf16().count()}}});
                    if !found.locations.contains(&location) {
                        found.locations.push(location);
                    }
                    if found.locations.len() == MAX_CHOICES {
                        found.truncated = true;
                        break;
                    }
                }
                Ok(Event::Eof) => break,
                Err(_) => {
                    found.truncated = true;
                    break;
                }
                _ => {}
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unprepared_external_type_documentation_guards_and_ambiguity() {
        let root = std::env::temp_dir().join(format!(
            "navigator-documents-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(root.join("obj")).unwrap();
        let source = root.join("Use.fs");
        let folders = root.join("packages");
        fs::create_dir_all(folders.join("sdk/1.0/lib")).unwrap();
        let assets = root.join("obj/project.assets.json");
        let mut manifest = json!({"packageFolders":{folders.to_str().unwrap():{}},"libraries":{"SDK/1.0":{"type":"package","path":"sdk/1.0"}},"targets":{"first":{"SDK/1.0":{"compile":{"lib/First.dll":{}}}},"second":{"SDK/1.0":{"compile":{"lib/Second.dll":{}}}}}});
        let first = folders.join("sdk/1.0/lib/First.xml");
        let second = folders.join("sdk/1.0/lib/Second.xml");
        fs::write(&first, "<doc><!-- 😀 -->\n<member name=\"T:One.Widget\"/>\n<member name=\"P:One.Widget\"/>\n<member name=\"T:One.WidgetFactory\"/></doc>").unwrap();
        fs::write(&second, "<doc>😀<member name='T:Two.Widget`1'/></doc>").unwrap();
        fs::write(&assets, manifest.to_string()).unwrap();
        let matches = find(&root, &source, "Widget").unwrap();
        assert_eq!(
            matches.locations.len(),
            2,
            "Preserve both frameworks, exclude property/prefix spellings"
        );
        assert_eq!(
            matches.locations[0]["range"],
            json!({"start":{"line":1,"character":20},"end":{"line":1,"character":26}})
        );
        assert_eq!(
            matches.locations[1]["range"],
            json!({"start":{"line":0,"character":27},"end":{"line":0,"character":33}})
        );
        assert!(!matches.truncated);
        // Even malformed/hostile restore files never permit traversal out of a
        // declared package directory or executing anything from project inputs.
        manifest["libraries"]["SDK/1.0"]["path"] = json!("../outside");
        fs::write(&assets, manifest.to_string()).unwrap();
        assert!(find(&root, &source, "Widget").unwrap().locations.is_empty());
        manifest["libraries"]["SDK/1.0"]["path"] = json!("sdk/1.0");
        fs::write(&assets, manifest.to_string()).unwrap();
        fs::write(&first, vec![b' '; MAX_XML + 1]).unwrap();
        let limited = find(&root, &source, "Widget").unwrap();
        assert!(limited.truncated);
        assert_eq!(limited.locations.len(), 1);
        fs::write(&assets, "not JSON").unwrap();
        assert!(find(&root, &source, "Widget").unwrap().locations.is_empty());
        manifest["libraries"] = json!({});
        fs::write(&assets, manifest.to_string()).unwrap();
        assert!(
            find(&root, &source, "Widget").unwrap().locations.is_empty(),
            "Incomplete restore maps must not panic"
        );
        let cancellation = crate::cancellation::CancellationToken::new();
        let _scope = cancellation.enter();
        cancellation.cancel();
        assert!(find(&root, &source, "Widget")
            .unwrap_err()
            .is::<crate::cancellation::Cancelled>());
        fs::remove_dir_all(root).unwrap();
    }
}
