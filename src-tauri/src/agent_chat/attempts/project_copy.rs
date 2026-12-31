//! The project's files as they were when an attempt began, so that they can be put back. Git
//! already has the ones without changes; the others are kept here. Files that git ignores are
//! neither looked at nor touched.

use super::*;
use std::collections::BTreeMap;
use std::process::{Command, Stdio};

/// Changes not yet committed that are kept in memory for the length of a turn.
const MAX_KEPT_BYTES: usize = 64 * 1024 * 1024;

type Files = BTreeMap<String, Option<Saved>>;

#[derive(Clone, PartialEq)]
struct Saved {
    bytes: Vec<u8>,
    #[cfg(unix)]
    mode: u32,
}

pub(in super::super) struct ProjectCopy {
    workspace: PathBuf,
    /// Where the paths of git start.
    top: PathBuf,
    head: String,
    index: PathBuf,
    index_bytes: Option<Vec<u8>>,
    /// What differed from the last commit: its content, or `None` if it was deleted. Files with
    /// both kinds of line ending are here too, because git would not give them back the same.
    changed: Files,
    /// Which of the others end their lines with `\r\n`; git may write them otherwise.
    returns: HashMap<String, bool>,
}

impl ProjectCopy {
    pub(in super::super) fn take(workspace: &Path) -> Result<Self, String> {
        let line = |args: &[&str]| {
            let out = git(workspace, args, None)?;
            Ok::<_, String>(String::from_utf8_lossy(&out).trim().to_owned())
        };
        let top = line(&["rev-parse", "--show-toplevel"])
            .map_err(|_| "the project is not in a git repository")?;
        let head = head_of(workspace).map_err(|_| "the repository has no commits yet")?;
        let index = workspace.join(line(&["rev-parse", "--git-path", "index"])?);
        let top = PathBuf::from(top);
        let (returns, mixed) = line_endings(workspace)?;
        let changed = changed_files(workspace, &top)?
            .into_keys()
            .filter(|path| !path.ends_with('/'))
            .chain(mixed)
            .map(|path| {
                let saved = read(&top.join(&path))?;
                Ok((path, saved))
            })
            .collect::<Result<Files, String>>()?;
        let kept: usize = changed
            .values()
            .flatten()
            .map(|file| file.bytes.len())
            .sum();
        if kept > MAX_KEPT_BYTES {
            return Err("there are too many uncommitted changes to keep a copy of them".into());
        }
        Ok(Self {
            workspace: workspace.to_owned(),
            head,
            index_bytes: fs::read(&index).ok(),
            index,
            top,
            changed,
            returns,
        })
    }

    pub(in super::super) fn returns(&self) -> &HashMap<String, bool> {
        &self.returns
    }

    /// Puts in another copy of the last commit what was changed since.
    pub(in super::super) fn write_changes(&self, place: &Path) -> Result<(), String> {
        for (path, saved) in &self.changed {
            let file = place.join(path);
            let written = match saved {
                Some(saved) => write(&file, saved),
                None => fs::remove_file(&file).or_else(|error| match error.kind() {
                    std::io::ErrorKind::NotFound => Ok(()),
                    _ => Err(error),
                }),
            };
            written.map_err(|error| format!("{path}: {error}"))?;
        }
        Ok(())
    }

    /// Puts every file back. What was there goes to `aside`, so nothing written meanwhile, by
    /// the agent or by the user, is lost. Returns the paths that had changed.
    pub(super) fn restore(&self, aside: &Path) -> Result<Vec<String>, String> {
        if head_of(&self.workspace)? != self.head {
            return Err("it made commits or changed the branch".into());
        }
        self.restore_index()?;
        let mut differing = std::collections::BTreeSet::new();
        // A `.gitignore` put back can bring files to light that it was hiding.
        for _ in 0..3 {
            let found = self.differences()?;
            if found.is_empty() {
                return Ok(differing.into_iter().collect());
            }
            for (path, _) in &found {
                set_aside(&self.top.join(path), &aside.join(path))
                    .map_err(|error| format!("{path}: {error}"))?;
            }
            self.put_back(&found)?;
            differing.extend(found.into_iter().map(|(path, _)| path));
        }
        Err("some files are still different".into())
    }

    fn restore_index(&self) -> Result<(), String> {
        let Some(bytes) = &self.index_bytes else {
            return Ok(());
        };
        if fs::read(&self.index).ok().as_ref() == Some(bytes) {
            return Ok(());
        }
        // The same lock git takes, so that no other git writes it at once.
        let lock = self.index.with_extension("lock");
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock)
            .map_err(|_| "git is working in the repository")?;
        fs::write(&lock, bytes)
            .and_then(|()| fs::rename(&lock, &self.index))
            .map_err(|error| {
                let _ = fs::remove_file(&lock);
                format!("the staged changes could not be restored: {error}")
            })
    }

    /// The files that are not as they were, with whether git knows them.
    fn differences(&self) -> Result<Vec<(String, bool)>, String> {
        let now = changed_files(&self.workspace, &self.top)?;
        let mut differing = Vec::new();
        for (path, known) in &now {
            let same = match self.changed.get(path) {
                Some(before) => read(&self.top.join(path))? == *before,
                None => false,
            };
            if !same {
                differing.push((path.clone(), *known));
            }
        }
        // Changed then and clean or gone now.
        let missing = self.changed.keys().filter(|path| !now.contains_key(*path));
        for path in missing {
            if read(&self.top.join(path))? != self.changed[path] {
                differing.push((path.clone(), true));
            }
        }
        Ok(differing)
    }

    fn put_back(&self, differing: &[(String, bool)]) -> Result<(), String> {
        let mut committed = Vec::new();
        for (path, known) in differing {
            let file = self.top.join(path);
            match self.changed.get(path) {
                Some(Some(saved)) => write(&file, saved).map_err(|e| format!("{path}: {e}"))?,
                Some(None) => {}
                None if *known => committed.push(path.as_str()),
                None => self.remove_empty_folders(&file),
            }
        }
        if !committed.is_empty() {
            let args = ["checkout-index", "--force", "-z", "--stdin"];
            git(&self.top, &args, Some(committed.join("\0").as_bytes()))?;
        }
        for path in committed {
            if let Some(returns) = self.returns.get(path) {
                end_lines(&self.top.join(path), *returns).map_err(|e| format!("{path}: {e}"))?;
            }
        }
        Ok(())
    }

    /// The folders that a removed file leaves empty were made for it.
    fn remove_empty_folders(&self, file: &Path) {
        let parents = file.ancestors().skip(1);
        for folder in parents.take_while(|folder| *folder != self.top) {
            if folder == self.workspace || fs::remove_dir(folder).is_err() {
                break;
            }
        }
    }
}

/// The commit and the branch.
fn head_of(workspace: &Path) -> Result<String, String> {
    let commit = git(workspace, &["rev-parse", "--verify", "HEAD"], None)?;
    let branch = git(workspace, &["rev-parse", "--abbrev-ref", "HEAD"], None)?;
    Ok(String::from_utf8_lossy(&[commit, branch].concat()).into_owned())
}

/// Paths from the top of the repository that differ from the last commit, and whether git
/// knows them. A folder with a repository of its own comes as a path that ends with `/`.
fn changed_files(workspace: &Path, top: &Path) -> Result<BTreeMap<String, bool>, String> {
    let args = [
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--no-renames",
        "--ignore-submodules=all",
        "--",
        ".",
    ];
    let out = git(workspace, &args, None)?;
    let out = std::str::from_utf8(&out).map_err(|_| "a file name is not valid text")?;
    let mut files = BTreeMap::new();
    for entry in out.split('\0').filter(|entry| entry.len() > 3) {
        let (state, path) = entry.split_at(3);
        let link = fs::symlink_metadata(top.join(path)).is_ok_and(|meta| meta.is_symlink());
        if link {
            return Err(format!("{path} is a link"));
        }
        files.insert(path.to_owned(), state != "?? ");
    }
    Ok(files)
}

/// Which files end their lines with `\r\n`, and which in more than one way when git keeps them
/// otherwise. Paths are from the top of the repository.
pub(in super::super) fn line_endings(
    workspace: &Path,
) -> Result<(HashMap<String, bool>, Vec<String>), String> {
    let args = ["ls-files", "--eol", "--full-name", "-z", "--", "."];
    let out = git(workspace, &args, None)?;
    let out = std::str::from_utf8(&out).map_err(|_| "a file name is not valid text")?;
    let (mut returns, mut mixed) = (HashMap::new(), Vec::new());
    for (state, path) in out.split('\0').filter_map(|entry| entry.split_once('\t')) {
        let mut state = state.split_whitespace();
        match (state.next(), state.next()) {
            (Some(kept), Some("w/mixed")) if kept != "i/mixed" => mixed.push(path.to_owned()),
            (_, Some(here @ ("w/lf" | "w/crlf"))) => {
                returns.insert(path.to_owned(), here == "w/crlf");
            }
            _ => {}
        }
    }
    Ok((returns, mixed))
}

/// Makes every line of a file end in the same way.
pub(in super::super) fn end_lines(file: &Path, returns: bool) -> std::io::Result<()> {
    let bytes = fs::read(file)?;
    let mut ended = Vec::with_capacity(bytes.len() + bytes.len() / 16);
    for (at, byte) in bytes.iter().enumerate() {
        match byte {
            b'\r' if bytes.get(at + 1) == Some(&b'\n') => {}
            b'\n' if returns => ended.extend_from_slice(b"\r\n"),
            byte => ended.push(*byte),
        }
    }
    if ended != bytes {
        fs::write(file, ended)?;
    }
    Ok(())
}

fn read(file: &Path) -> Result<Option<Saved>, String> {
    let bytes = match fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", file.display())),
    };
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::metadata(file).map_err(|error| error.to_string())?;
        meta.permissions().mode()
    };
    Ok(Some(Saved {
        bytes,
        #[cfg(unix)]
        mode,
    }))
}

fn write(file: &Path, saved: &Saved) -> std::io::Result<()> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    fs::write(file, &saved.bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(file, fs::Permissions::from_mode(saved.mode))?;
    }
    Ok(())
}

/// Moves a file, or a folder with a repository of its own, out of the project.
fn set_aside(from: &Path, to: &Path) -> std::io::Result<()> {
    let Ok(meta) = fs::symlink_metadata(from) else {
        return Ok(());
    };
    if let Some(folder) = to.parent() {
        fs::create_dir_all(folder)?;
    }
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    if meta.is_dir() {
        // On another disk; its files are told apart one by one there.
        return Err(std::io::Error::other("a new repository could not be moved"));
    }
    fs::copy(from, to)?;
    fs::remove_file(from)
}

pub(in super::super) fn git(
    folder: &Path,
    args: &[&str],
    input: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    let mut command = crate::host_env::host(Command::new("git"));
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
    ] {
        command.env_remove(name);
    }
    command
        .current_dir(folder)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["-c", "core.fsmonitor=false", "-c", "core.hooksPath="])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let failed = |error: std::io::Error| format!("git could not be used: {error}");
    let mut child = command.spawn().map_err(failed)?;
    let mut stdin = child.stdin.take().expect("it is piped");
    let input = input.unwrap_or_default().to_vec();
    let writer = std::thread::spawn(move || {
        use std::io::Write;
        let _ = stdin.write_all(&input);
    });
    let out = child.wait_with_output().map_err(failed)?;
    let _ = writer.join();
    if out.status.success() {
        return Ok(out.stdout);
    }
    let error = String::from_utf8_lossy(&out.stderr);
    Err(format!("git {}: {}", args[0], error.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repository() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| git(dir.path(), args, None).unwrap();
        run(&["init", "-q"]);
        for (name, text) in [
            (".gitignore", "out/\n"),
            ("a.txt", "a\n"),
            ("b.txt", "b\r\n"),
            ("sub/c.txt", "c\n"),
            ("d.txt", "d\n"),
            ("mixed.txt", "1\r\n2\n"),
        ] {
            let file = dir.path().join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        run(&["add", "-A"]);
        commit(dir.path());
        dir
    }

    fn commit(folder: &Path) {
        let who = ["-c", "user.name=t", "-c", "user.email=t@t"];
        git(folder, &[&who[..], &["commit", "-qam", "x"]].concat(), None).unwrap();
    }

    fn contents(folder: &Path) -> BTreeMap<String, String> {
        let names = walkdir(folder);
        names
            .into_iter()
            .map(|name| (name.clone(), fs::read_to_string(folder.join(name)).unwrap()))
            .collect()
    }

    fn walkdir(folder: &Path) -> Vec<String> {
        let mut found = Vec::new();
        let mut pending = vec![folder.to_owned()];
        while let Some(next) = pending.pop() {
            for entry in fs::read_dir(next).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    pending.extend((!path.ends_with(".git")).then_some(path));
                } else {
                    let name = path.strip_prefix(folder).unwrap().to_string_lossy();
                    found.push(name.replace('\\', "/"));
                }
            }
        }
        found
    }

    #[test]
    fn everything_an_attempt_did_is_undone_and_kept_aside() {
        let dir = repository();
        let root = dir.path();
        let aside = tempfile::tempdir().unwrap();
        // The user has work of their own: changed, staged, new and deleted files.
        fs::write(root.join("a.txt"), "mine\n").unwrap();
        fs::write(root.join("new.txt"), "mine too\n").unwrap();
        fs::write(root.join("sub/c.txt"), "staged\n").unwrap();
        git(root, &["add", "sub/c.txt"], None).unwrap();
        fs::remove_file(root.join("d.txt")).unwrap();
        fs::create_dir(root.join("out")).unwrap();
        fs::write(root.join("out/built"), "1").unwrap();
        let (before, state) = (contents(root), git(root, &["status", "-s"], None).unwrap());
        let copy = ProjectCopy::take(root).unwrap();
        assert!(copy.restore(aside.path()).unwrap().is_empty());

        fs::write(root.join("a.txt"), "agent\n").unwrap();
        fs::write(root.join("b.txt"), "agent\n").unwrap();
        fs::write(root.join("mixed.txt"), "agent\n").unwrap();
        fs::remove_file(root.join("new.txt")).unwrap();
        fs::remove_file(root.join("sub/c.txt")).unwrap();
        fs::write(root.join("d.txt"), "back\n").unwrap();
        fs::create_dir_all(root.join("deep/er")).unwrap();
        fs::write(root.join("deep/er/e.txt"), "agent\n").unwrap();
        fs::write(root.join("hidden.log"), "agent\n").unwrap();
        fs::write(root.join(".gitignore"), "out/\n*.log\n").unwrap();
        git(root, &["add", "-A"], None).unwrap();

        let differing = copy.restore(aside.path()).unwrap();
        assert_eq!(
            differing,
            [
                ".gitignore",
                "a.txt",
                "b.txt",
                "d.txt",
                "deep/er/e.txt",
                "hidden.log",
                "mixed.txt",
                "new.txt",
                "sub/c.txt"
            ]
        );
        assert_eq!(contents(root), before);
        assert_eq!(git(root, &["status", "-s"], None).unwrap(), state);
        assert!(!root.join("deep").exists());
        let kept = contents(aside.path());
        assert_eq!(kept["a.txt"], "agent\n");
        assert_eq!(kept["deep/er/e.txt"], "agent\n");
    }

    #[test]
    fn only_the_folder_of_the_project_is_touched() {
        let dir = repository();
        let aside = tempfile::tempdir().unwrap();
        let copy = ProjectCopy::take(&dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("a.txt"), "someone else\n").unwrap();
        fs::write(dir.path().join("sub/c.txt"), "agent\n").unwrap();
        fs::write(dir.path().join("sub/new.txt"), "agent\n").unwrap();
        copy.restore(aside.path()).unwrap();
        let now = contents(dir.path());
        assert_eq!(now["a.txt"], "someone else\n");
        assert_eq!(now["sub/c.txt"], "c\n");
        assert!(!now.contains_key("sub/new.txt"));
    }

    #[test]
    fn commits_and_projects_without_git_are_left_alone() {
        let dir = repository();
        let copy = ProjectCopy::take(dir.path()).unwrap();
        fs::write(dir.path().join("a.txt"), "agent\n").unwrap();
        commit(dir.path());
        assert!(copy.restore(dir.path()).is_err());
        assert_eq!(contents(dir.path())["a.txt"], "agent\n");
        let plain = tempfile::tempdir().unwrap();
        assert!(ProjectCopy::take(plain.path()).is_err());
    }
}
