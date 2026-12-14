//! The files setup mode may edit. From the main file only single top level
//! sections are read and replaced, the rest of it holds passwords

use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    hash::{DefaultHasher, Hash, Hasher},
    io::Write,
    ops::Range,
    path::{Path, PathBuf},
};

use anyhow::{Context, bail};
use serde_yaml::{Mapping, Value};

use crate::config::Config;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Whole,
    EventsSection,
}

#[derive(Debug, Clone)]
pub struct EditableFile {
    pub id: usize,
    pub path: PathBuf,
    pub part: Part,
    pub prefix: Option<String>,
    pub read_only: bool,
}

pub fn editable_files(main: &Path, config: &Config) -> Vec<EditableFile> {
    let main = (main.to_path_buf(), Part::EventsSection, None);
    let groups = config
        .groups
        .iter()
        .map(|(prefix, path)| (path.clone(), Part::Whole, Some(prefix.clone())));
    let event_files = config
        .event_files
        .iter()
        .map(|path| (path.clone(), Part::Whole, None));

    std::iter::once(main)
        .chain(groups)
        .chain(event_files)
        .enumerate()
        .map(|(id, (path, part, prefix))| EditableFile {
            id,
            read_only: path.extension().is_some_and(|e| e == "feature"),
            path,
            part,
            prefix,
        })
        .collect()
}

/// The lines of a top level key written at column 0, up to the next one
pub fn section(text: &str, key: &str) -> Option<Range<usize>> {
    let mut offset = 0;
    let mut start = None;
    let mut end = 0;
    for line in text.split_inclusive('\n') {
        let at = offset;
        offset += line.len();
        let content = line.trim_start_matches('\u{feff}');
        let trimmed = content.trim_end_matches(['\r', '\n']);

        if start.is_none() {
            let is_key = trimmed
                .strip_prefix(key)
                .and_then(|rest| rest.strip_prefix(':'))
                .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']));
            if is_key {
                start = Some(at + line.len() - content.len());
                end = offset;
            }
            continue;
        }

        // blank lines and column 0 comments only belong to the section when
        // more of it follows, otherwise they describe what comes next
        if trimmed.trim().is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let continues = trimmed.starts_with([' ', '\t', '}', ']'])
            || trimmed == "-"
            || trimmed.starts_with("- ");
        if !continues {
            break;
        }
        end = offset;
    }
    start.map(|start| start..end)
}

/// Everything in the main file but the events, which may be broken and are
/// being fixed
pub fn settings(text: &str) -> anyhow::Result<Config> {
    let text = match section(text, "events") {
        Some(range) => format!(
            "{}events: {{}}\n{}",
            &text[..range.start],
            &text[range.end..]
        ),
        None => text.to_string(),
    };
    Ok(serde_yaml::from_str(text.trim_start_matches('\u{feff}'))?)
}

/// `new` with the line endings of `original`, browsers only send `\n`
pub fn with_line_endings(original: &str, new: &str) -> String {
    let new = new.replace("\r\n", "\n");
    if original.contains("\r\n") {
        new.replace('\n', "\r\n")
    } else {
        new
    }
}

fn top_level(text: &str) -> anyhow::Result<Mapping> {
    let value: Value = serde_yaml::from_str(text.trim_start_matches('\u{feff}'))?;
    match value {
        Value::Mapping(map) => Ok(map),
        Value::Null => Ok(Mapping::new()),
        _ => bail!("expected keys with values"),
    }
}

/// Replaces the section of `key`, or appends it, without changing any other key
pub fn replace_section(text: &str, key: &str, new: &str) -> anyhow::Result<String> {
    let mut new = with_line_endings(text, new);
    if !new.ends_with('\n') {
        new = with_line_endings(text, &format!("{new}\n"));
    }
    let replacement = top_level(&new)?;
    if replacement.len() != 1 || !replacement.contains_key(key) {
        bail!("only {key} can be written here");
    }

    let result = match section(text, key) {
        Some(range) => format!("{}{new}{}", &text[..range.start], &text[range.end..]),
        None if text.is_empty() || text.ends_with('\n') => format!("{text}{new}"),
        None => format!("{text}{}{new}", with_line_endings(text, "\n")),
    };

    // a section that does not parse is being fixed, the rest still has to
    let mut before = top_level(text).or_else(|e| match section(text, key) {
        Some(range) => top_level(&format!("{}{}", &text[..range.start], &text[range.end..])),
        None => Err(e),
    })?;
    let mut after = top_level(&result).context("the file would not be valid yaml")?;
    before.remove(key);
    after.remove(key);
    if before != after {
        bail!("saving {key} would change other parts of the file");
    }
    Ok(result)
}

fn item_name(line: &str) -> Option<String> {
    let value = line.trim_start().strip_prefix("- ")?;
    serde_yaml::from_str(value).ok()
}

/// The `start_with` section with only the lines of changed names touched,
/// `None` when it is not written as one name per line
fn edited_list(current: &str, names: &[String]) -> Option<String> {
    let mut lines: Vec<String> = current.split_inclusive('\n').map(String::from).collect();
    let items: Vec<(usize, String)> = lines
        .iter()
        .enumerate()
        .skip(1)
        .filter_map(|(at, line)| Some((at, item_name(line)?)))
        .collect();
    let (last, indent) = items.last().map(|(at, _)| {
        let line = &lines[*at];
        (*at, line.len() - line.trim_start().len())
    })?;
    if names.is_empty() || !lines[0].trim_end().ends_with(':') {
        return None;
    }
    let written = |name: &String| -> Option<String> {
        Some(serde_yaml::to_string(name).ok()?.trim_end().to_string())
    };
    let ending = if current.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };

    let renamed: Vec<usize> = (0..items.len())
        .filter(|&i| names.get(i) != Some(&items[i].1))
        .collect();
    if let ([one], true) = (renamed.as_slice(), items.len() == names.len()) {
        lines[items[*one].0] = format!("{:indent$}- {}{ending}", "", written(&names[*one])?);
        return Some(lines.concat());
    }

    if !lines[last].ends_with('\n') {
        lines[last].push_str(ending);
    }
    let added = names
        .iter()
        .filter(|name| !items.iter().any(|(_, item)| item == *name))
        .map(|name| Some(format!("{:indent$}- {}{ending}", "", written(name)?)))
        .collect::<Option<String>>()?;
    lines.insert(last + 1, added);
    for (at, name) in items.iter().rev() {
        if !names.contains(name) {
            lines.remove(*at);
        }
    }
    Some(lines.concat())
}

/// Writes `names` as the `start_with` list of the main file
pub fn set_start_with(text: &str, names: &[String]) -> anyhow::Result<String> {
    let edited = section(text, "start_with")
        .and_then(|range| edited_list(&text[range], names))
        .and_then(|list| replace_section(text, "start_with", &list).ok())
        .filter(|result| settings(result).is_ok_and(|config| config.start_with == names));
    if let Some(result) = edited {
        return Ok(result);
    }
    let list = serde_yaml::to_string(&HashMap::from([("start_with", names)]))?;
    replace_section(text, "start_with", &list)
}

pub fn version(content: &str) -> String {
    let mut hasher = DefaultHasher::new();
    content.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// A new file belongs to whoever runs setup mode, the service still has to
/// read it. Only root can give a file away, others keep what they may
fn keep_owner(path: &Path, original: &fs::Metadata) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, chown};

        if chown(path, Some(original.uid()), Some(original.gid())).is_err() {
            let _ = chown(path, None, Some(original.gid()));
        }
    }
}

/// Replaces the content in one step and keeps the previous one in `<file>.bak`
pub fn write(path: &Path, content: &str) -> anyhow::Result<()> {
    let context = || format!("Unable to write {}", path.to_string_lossy());
    // a symlink stays one, its target gets the new content
    let path = fs::canonicalize(path).with_context(context)?;
    let metadata = fs::metadata(&path).with_context(context)?;
    let permissions = metadata.permissions();
    let backup = with_suffix(&path, ".bak");
    fs::copy(&path, &backup).with_context(context)?;
    keep_owner(&backup, &metadata);

    let temporary = with_suffix(&path, ".tmp");
    let _ = fs::remove_file(&temporary);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&temporary).with_context(context)?;
    file.write_all(content.as_bytes()).with_context(context)?;
    keep_owner(&temporary, &metadata);
    file.set_permissions(permissions).with_context(context)?;
    file.sync_all().with_context(context)?;
    fs::rename(&temporary, &path).with_context(context)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: &str = "mqtt: {}\nevents:\n  a: {}\n# note\n  b: {}\n\n# http\nhttp: {}\n";

    #[test]
    fn section_keeps_column_zero_comments_inside() {
        let range = section(MAIN, "events").unwrap();
        assert_eq!(&MAIN[range], "events:\n  a: {}\n# note\n  b: {}\n");
    }

    #[test]
    fn section_does_not_take_commented_settings_at_the_end() {
        let text = "events:\n  a: {}\n\n# mqtt:\n#   pass: secret\n";
        assert_eq!(
            &text[section(text, "events").unwrap()],
            "events:\n  a: {}\n"
        );
    }

    #[test]
    fn section_of_a_block_list_and_a_flow_mapping() {
        let text = "start_with:\n- a\n- b\nevents: {\n  a: {}\n}\nmqtt: {}\n";
        assert_eq!(
            &text[section(text, "start_with").unwrap()],
            "start_with:\n- a\n- b\n"
        );
        assert_eq!(
            &text[section(text, "events").unwrap()],
            "events: {\n  a: {}\n}\n"
        );
    }

    #[test]
    fn replace_keeps_the_rest() {
        let replaced = replace_section(MAIN, "events", "events:\n  c: {}\n").unwrap();
        assert_eq!(replaced, "mqtt: {}\nevents:\n  c: {}\n\n# http\nhttp: {}\n");

        let crlf = MAIN.replace('\n', "\r\n");
        let replaced = replace_section(&crlf, "events", "events:\n  c: {}\n").unwrap();
        assert_eq!(
            replaced,
            "mqtt: {}\r\nevents:\r\n  c: {}\r\n\r\n# http\r\nhttp: {}\r\n"
        );

        let flow = "start_with: [a] # first\nmqtt: {}\n";
        let replaced = replace_section(flow, "start_with", "start_with: [b]").unwrap();
        assert_eq!(replaced, "start_with: [b]\nmqtt: {}\n");
    }

    #[test]
    fn replace_cannot_change_other_keys() {
        for new in [
            "events: {}\nmqtt: {a: 1}\n",
            "events: {}\nrestore: /tmp\n",
            "- a\n",
        ] {
            assert!(replace_section(MAIN, "events", new).is_err(), "{new}");
        }
    }

    #[test]
    fn start_with_keeps_its_comments_and_layout() {
        let text =
            "mqtt: {}\nstart_with:\n  # sensors\n  - a # first\n  # - off\n  - \"b\"\n  - c\n";
        let set = |names: &[&str]| {
            let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
            set_start_with(text, &names).unwrap()
        };

        assert_eq!(set(&["a", "b", "c"]), text);
        assert_eq!(set(&["a", "c"]), text.replace("  - \"b\"\n", ""));
        assert_eq!(set(&["a", "b", "c", "d"]), format!("{text}  - d\n"));
        // a renamed event stays where it was
        assert_eq!(set(&["a", "x", "c"]), text.replace("\"b\"", "x"));
    }

    #[test]
    fn start_with_in_other_shapes_is_written_again() {
        let names = vec!["b".to_string(), "on: off".to_string()];
        for text in [
            "start_with: [a]\nmqtt: {}\n",
            "mqtt: {}\n",
            "start_with:\n  - a\nmqtt: {}\n",
        ] {
            let written = set_start_with(text, &names).unwrap();
            assert_eq!(settings(&written).unwrap().start_with, names, "{written}");
        }
        let emptied = set_start_with("start_with:\n  - a\n", &[]).unwrap();
        assert!(
            settings(&emptied).unwrap().start_with.is_empty(),
            "{emptied}"
        );
    }

    #[test]
    fn appends_a_missing_section() {
        let replaced = replace_section("mqtt: {}", "events", "events:\n  a: {}\n").unwrap();
        assert_eq!(replaced, "mqtt: {}\nevents:\n  a: {}\n");
    }

    #[cfg(unix)]
    #[test]
    fn write_follows_symlinks_and_backs_up() {
        use std::{fs, os::unix::fs::PermissionsExt};

        let dir = tempfile::tempdir().unwrap();
        let (target, link) = (dir.path().join("a.yaml"), dir.path().join("link.yaml"));
        fs::write(&target, "old").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        write(&link, "new").unwrap();

        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        assert_eq!(
            fs::read_to_string(dir.path().join("a.yaml.bak")).unwrap(),
            "old"
        );
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }

    // run as root the owner would be lost the same way, the group shows it without root
    #[cfg(unix)]
    #[test]
    fn write_keeps_the_owner_and_group() {
        use std::os::unix::fs::{MetadataExt, chown};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.yaml");
        fs::write(&path, "old").unwrap();
        let own = fs::metadata(&path).unwrap().gid();
        // any other group this user is in, without one there is nothing to see
        let other = std::process::Command::new("id")
            .arg("-G")
            .output()
            .ok()
            .and_then(|out| {
                String::from_utf8_lossy(&out.stdout)
                    .split_whitespace()
                    .filter_map(|g| g.parse::<u32>().ok())
                    .find(|g| *g != own)
            });
        let Some(other) = other else { return };
        chown(&path, None, Some(other)).unwrap();

        write(&path, "new").unwrap();

        assert_eq!(fs::metadata(&path).unwrap().gid(), other);
        let backup = dir.path().join("a.yaml.bak");
        assert_eq!(fs::metadata(backup).unwrap().gid(), other);
    }

    #[test]
    fn version_follows_the_content() {
        assert_eq!(version("a"), version("a"));
        assert_ne!(version("a"), version("b"));
    }

    #[test]
    fn lists_editable_files() {
        let config: Config =
            serde_yaml::from_str("groups: {p: g.yaml}\nevent_files: [e.yaml, f.feature]\n")
                .unwrap();

        let files = editable_files(Path::new("main.yaml"), &config);

        let seen: Vec<_> = files
            .iter()
            .map(|f| {
                (
                    f.id,
                    f.path.to_str().unwrap(),
                    f.part,
                    f.prefix.as_deref(),
                    f.read_only,
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                (0, "main.yaml", Part::EventsSection, None, false),
                (1, "g.yaml", Part::Whole, Some("p"), false),
                (2, "e.yaml", Part::Whole, None, false),
                (3, "f.feature", Part::Whole, None, true),
            ]
        );
    }
}
