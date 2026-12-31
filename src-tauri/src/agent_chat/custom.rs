//! Commands and agents that a project, or the user for every project, keeps as Markdown files:
//! some fields between `---` lines, then the text.

mod agents;
mod commands;

pub(super) use self::agents::{append_agents, find_agent};
pub(super) use self::commands::expand_command;
pub use self::commands::list_commands;
#[cfg(feature = "desktop")]
pub use self::commands::CommandSummary;

use super::*;
use std::io::Read;

const MAX_FILE: u64 = 64 * 1024;
const MAX_FILES: usize = 200;

pub(super) struct CustomFile {
    /// The path inside its folder without `.md`, such as `review` or `git/tidy`.
    pub(super) name: String,
    pub(super) source: &'static str,
    fields: Vec<(String, String)>,
    pub(super) body: String,
}

impl CustomFile {
    fn field(&self, name: &str) -> Option<&str> {
        let field = self.fields.iter().find(|(key, _)| key == name);
        field
            .map(|(_, value)| value.as_str())
            .filter(|value| !value.is_empty())
    }

    fn description(&self) -> String {
        let said = self.field("description").map(str::to_owned);
        let first = || {
            let line = self.body.lines().find(|line| !line.trim().is_empty());
            line.unwrap_or_default().trim_start_matches('#').trim()
        };
        truncate_chars(&said.unwrap_or_else(|| first().to_owned()), 300)
    }
}

/// The files of the project, and then those of the user; the first with a name is the one used.
/// Under strict isolation nothing of the project is included, so there they are left out.
fn find(workspace: &str, kind: &str) -> Vec<CustomFile> {
    if crate::tools::commands::isolated_tools_required() {
        return Vec::new();
    }
    find_in(workspace, kind, &crate::paths::loors_data_dir())
}

fn find_in(workspace: &str, kind: &str, data_dir: &Path) -> Vec<CustomFile> {
    let mut files = Vec::new();
    let workspace = workspace.trim();
    if !workspace.is_empty() && workspace != "." {
        if let Ok(root) = Path::new(workspace).canonicalize() {
            for tool in [".loors", ".claude", ".opencode"] {
                read_folder(&root, &root.join(tool).join(kind), "project", &mut files);
            }
        }
    }
    if let Ok(root) = data_dir.join(kind).canonicalize() {
        read_folder(&root, &root, "user", &mut files);
    }
    let mut seen = HashSet::new();
    files.retain(|file| seen.insert(file.name.to_ascii_lowercase()));
    files.sort_by(|a, b| a.name.cmp(&b.name));
    files
}

/// Reads the Markdown files of a folder and of the folders right inside it.
fn read_folder(root: &Path, folder: &Path, source: &'static str, files: &mut Vec<CustomFile>) {
    let entries = |folder: &Path| -> Vec<PathBuf> {
        let entries = fs::read_dir(folder).into_iter().flatten().flatten();
        entries.take(MAX_FILES).map(|entry| entry.path()).collect()
    };
    for path in entries(folder) {
        let inside = if path.is_dir() {
            entries(&path)
        } else {
            vec![path]
        };
        for path in inside {
            if files.len() >= MAX_FILES {
                return;
            }
            files.extend(read_file(root, folder, &path, source));
        }
    }
}

/// These files are read without anyone choosing them, so a link out of the project is not
/// followed: it could point at a secret.
fn read_file(root: &Path, folder: &Path, path: &Path, source: &'static str) -> Option<CustomFile> {
    let real = path.canonicalize().ok()?;
    if path.extension()? != "md" || !real.starts_with(root) || !real.is_file() {
        return None;
    }
    let name = path.strip_prefix(folder).ok()?.with_extension("");
    let name = name.to_str()?.replace('\\', "/");
    let plain = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/');
    if name.is_empty() || !name.chars().all(plain) {
        return None;
    }
    let mut bytes = Vec::new();
    let file = fs::File::open(&real).ok()?;
    file.take(MAX_FILE).read_to_end(&mut bytes).ok()?;
    let (fields, body) = parse(&String::from_utf8_lossy(&bytes));
    (!body.is_empty() && !body.contains('\0')).then_some(CustomFile {
        name,
        source,
        fields,
        body,
    })
}

/// Splits a file into its fields and its text. A field that is a list or has fields of its own
/// keeps those lines as its value.
fn parse(raw: &str) -> (Vec<(String, String)>, String) {
    let raw = raw.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let head = raw.strip_prefix("---\n").and_then(|rest| {
        let end = rest.find("\n---")?;
        Some((&rest[..end], &rest[end + 4..]))
    });
    let Some((head, body)) = head else {
        return (Vec::new(), raw.trim().to_owned());
    };
    let mut fields: Vec<(String, String)> = Vec::new();
    for line in head.lines().filter(|line| !line.trim().is_empty()) {
        let nested = line.starts_with([' ', '\t', '-']);
        match (fields.last_mut(), line.split_once(':')) {
            (Some((_, value)), _) if nested => {
                value.push('\n');
                value.push_str(line.trim());
            }
            (_, Some((key, value))) if !nested => {
                let value = value.trim().trim_matches(['"', '\'']);
                fields.push((key.trim().to_ascii_lowercase(), value.to_owned()));
            }
            _ => {}
        }
    }
    (fields, body.trim().to_owned())
}

#[cfg(test)]
pub(super) fn write_custom(folder: &Path, path: &str, text: &str) {
    let file = folder.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_project_comes_before_the_user_and_each_tool_has_its_folder() {
        let (project, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let folder = project.path();
        write_custom(folder, ".loors/commands/test.md", "Ours");
        write_custom(folder, ".claude/commands/test.md", "Theirs");
        write_custom(
            folder,
            ".claude/commands/git/tidy.md",
            "---\r\ndescription: \"Tidy up\"\r\ntools:\r\n  - Read\r\n---\r\nBody",
        );
        write_custom(folder, ".claude/commands/notes.txt", "no");
        write_custom(data.path(), "commands/test.md", "Mine");
        write_custom(data.path(), "commands/mine.md", "# Mine\ntext");
        let files = find_in(folder.to_str().unwrap(), "commands", data.path());
        let names: Vec<_> = files
            .iter()
            .map(|file| (file.name.as_str(), file.source))
            .collect();
        assert_eq!(
            names,
            [
                ("git/tidy", "project"),
                ("mine", "user"),
                ("test", "project")
            ]
        );
        assert_eq!(files[0].description(), "Tidy up");
        assert_eq!(files[0].field("tools"), Some("\n- Read"));
        assert_eq!(files[0].body, "Body");
        assert_eq!(files[1].description(), "Mine");
        assert_eq!(files[2].body, "Ours");
        assert_eq!(find_in("", "commands", data.path()).len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_project_is_not_read() {
        let (project, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        write_custom(other.path(), "secret.md", "secret");
        let folder = project.path().join(".loors/commands");
        fs::create_dir_all(&folder).unwrap();
        std::os::unix::fs::symlink(other.path().join("secret.md"), folder.join("a.md")).unwrap();
        let files = find_in(project.path().to_str().unwrap(), "commands", other.path());
        assert!(files.is_empty());
    }
}
