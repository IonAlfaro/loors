//! The copy of the project that a worker has for itself: a repository of its own with the files
//! as they are now, uncommitted changes included. It borrows what git already keeps, so it is
//! cheap, and nothing that happens in it reaches the project or its repository.

use super::super::attempts::project_copy::{end_lines, git, line_endings, ProjectCopy};
use super::*;

/// The commit with the files as the worker got them.
const BASE: &str = "refs/loors/base";
/// Folders with what is installed, which git ignores and nothing works without.
const DEPENDENCIES: [&str; 3] = ["node_modules", ".venv", "venv"];
const MAX_FILES: usize = 500;

/// A file that a worker changed. `None` is a file that is not there.
pub(super) struct Changed {
    /// From the folder of the project, with `/`.
    pub(super) path: String,
    pub(super) before: Option<Vec<u8>>,
    pub(super) after: Option<Vec<u8>>,
    #[cfg(unix)]
    pub(super) mode: Option<u32>,
}

/// What it takes to put the work of a worker in the project.
#[derive(Default)]
pub(super) struct Merge {
    pub(super) changed: Vec<Changed>,
    /// Files that changed in both places in ways that do not go together.
    pub(super) conflicts: Vec<String>,
    /// Files outside the folder of the project.
    pub(super) outside: Vec<String>,
}

fn text_of(folder: &Path, args: &[&str]) -> Result<String, String> {
    let out = git(folder, args, None)?;
    Ok(String::from_utf8_lossy(&out).trim().to_owned())
}

/// A path as every program takes it, without the prefix that Windows gives to resolved ones.
fn plain(path: &Path) -> String {
    let path = path.to_string_lossy();
    path.strip_prefix(r"\\?\")
        .unwrap_or(&path)
        .replace('\\', "/")
}

/// Makes the copy in `place` and returns the folder of the project in it.
pub(super) fn make(project: &Path, place: &Path) -> Result<PathBuf, String> {
    let now = ProjectCopy::take(project)?;
    fs::create_dir_all(place).map_err(|error| error.to_string())?;
    let commit = text_of(project, &["rev-parse", "HEAD"])?;
    let inside = text_of(project, &["rev-parse", "--show-prefix"])?;
    git(place, &["init", "-q", "--template="], None)?;
    borrow_objects(project, place)?;
    copy_settings(project, place)?;
    git(place, &["update-ref", "HEAD", &commit], None)?;
    git(place, &["reset", "-q", "--hard"], None)?;
    same_line_ends(&now, place)?;
    now.write_changes(place)?;
    let folder = place.join(&inside);
    fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    link_dependencies(project, &folder, place, &inside);
    git(place, &["add", "-A"], None)?;
    let message = "The project as the worker got it";
    let commit = [
        "-c",
        "user.name=Loors",
        "-c",
        "user.email=loors@localhost",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        message,
    ];
    git(place, &commit, None)?;
    git(place, &["update-ref", BASE, "HEAD"], None)?;
    Ok(folder)
}

fn borrow_objects(project: &Path, place: &Path) -> Result<(), String> {
    let path = |name: &str| {
        let path = text_of(project, &["rev-parse", "--git-path", name])?;
        Ok::<_, String>(project.join(path))
    };
    let kept = place.join(".git");
    let objects = path("objects")?;
    let objects = objects.canonicalize().map_err(|error| error.to_string())?;
    let list = kept.join("objects/info/alternates");
    let written = fs::create_dir_all(kept.join("objects/info"))
        .and_then(|()| fs::write(list, format!("{}\n", plain(&objects))));
    written.map_err(|error| error.to_string())?;
    let shallow = path("shallow")?;
    if shallow.is_file() {
        fs::copy(shallow, kept.join("shallow")).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// The settings that decide how files are written, and who signs what the worker commits.
fn copy_settings(project: &Path, place: &Path) -> Result<(), String> {
    for key in [
        "core.autocrlf",
        "core.eol",
        "core.symlinks",
        "core.filemode",
        "user.name",
        "user.email",
    ] {
        if let Ok(value) = text_of(project, &["config", "--get", key]) {
            git(place, &["config", key, &value], None)?;
        }
    }
    git(place, &["config", "core.longpaths", "true"], None)?;
    Ok(())
}

/// Git may write files with other ends of lines than the ones they have in the project.
fn same_line_ends(project: &ProjectCopy, place: &Path) -> Result<(), String> {
    let (written, _) = line_endings(place)?;
    for (path, returns) in project.returns() {
        if written.get(path).is_some_and(|here| here != returns) {
            end_lines(&place.join(path), *returns).map_err(|error| format!("{path}: {error}"))?;
        }
    }
    Ok(())
}

/// Links the installed packages of the project, which are too many to copy. Without them the
/// worker still works, so a link that cannot be made is not a failure.
fn link_dependencies(project: &Path, folder: &Path, place: &Path, inside: &str) {
    let args = [
        "ls-files",
        "--others",
        "--ignored",
        "--exclude-standard",
        "--directory",
        "-z",
        "--",
        ".",
    ];
    let found = git(project, &args, None).unwrap_or_default();
    let found = String::from_utf8_lossy(&found);
    let mut hidden = String::new();
    for path in found.split('\0').filter_map(|path| path.strip_suffix('/')) {
        let name = path.rsplit('/').next().unwrap_or(path);
        let link = folder.join(path);
        if DEPENDENCIES.contains(&name)
            && !link.exists()
            && link.parent().is_some_and(Path::is_dir)
            && link_folder(&project.join(path), &link)
        {
            hidden.push_str(&format!("/{inside}{path}\n"));
        }
    }
    // Git takes a link for a file, which `node_modules/` does not ignore.
    let info = place.join(".git/info");
    let _ = fs::create_dir_all(&info).and_then(|()| fs::write(info.join("exclude"), hidden));
}

#[cfg(unix)]
fn link_folder(target: &Path, link: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

/// A junction, because Windows does not let everybody make links.
#[cfg(windows)]
fn link_folder(target: &Path, link: &Path) -> bool {
    use std::os::windows::process::CommandExt;
    let [target, link] = [target, link].map(|path| plain(path).replace('/', "\\"));
    if [&target, &link]
        .iter()
        .any(|path| path.contains(['%', '"']))
    {
        return false;
    }
    std::process::Command::new("cmd")
        .raw_arg(format!("/d /c mklink /J \"{link}\" \"{target}\""))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(0x0800_0000)
        .status()
        .is_ok_and(|status| status.success())
}

/// What the worker has changed, as `git diff` tells it: the files and then the lines.
pub(super) fn difference(place: &Path) -> Result<(Vec<String>, String), String> {
    git(place, &["add", "-A"], None)?;
    let args = ["diff", "--cached", "--no-color", "--no-renames"];
    let numbers = git(place, &[&args[..], &["--numstat", BASE]].concat(), None)?;
    let numbers = String::from_utf8_lossy(&numbers);
    let files = numbers.lines().filter_map(|line| {
        let mut parts = line.splitn(3, '\t');
        let (added, removed, path) = (parts.next()?, parts.next()?, parts.next()?);
        Some(format!("{path} (+{added} -{removed})"))
    });
    let lines = git(place, &[&args[..], &[BASE]].concat(), None)?;
    Ok((
        files.collect(),
        String::from_utf8_lossy(&lines).into_owned(),
    ))
}

/// Works out how to put the changes in the project, which may have changed as well.
pub(super) fn merge(place: &Path, project: &Path) -> Result<Merge, String> {
    git(place, &["add", "-A"], None)?;
    let args = ["diff", "--cached", "--no-renames", "--name-only", "-z"];
    let listed = git(place, &[&args[..], &[BASE]].concat(), None)?;
    let listed = String::from_utf8(listed).map_err(|_| "a file name is not valid text")?;
    let inside = text_of(project, &["rev-parse", "--show-prefix"])?;
    let paths: Vec<_> = listed.split('\0').filter(|path| !path.is_empty()).collect();
    if paths.len() > MAX_FILES {
        return Err(format!("it changed {} files, too many", paths.len()));
    }
    let mut merge = Merge::default();
    for full in paths {
        let Some(path) = full.strip_prefix(inside.as_str()) else {
            merge.outside.push(full.to_owned());
            continue;
        };
        let read = |file: PathBuf| match fs::read(&file) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("{path}: {error}")),
        };
        let theirs = read(place.join(full))?;
        let ours = read(project.join(path))?;
        // It fails when the file is new.
        let base = git(
            place,
            &["cat-file", "blob", &format!("{BASE}:{full}")],
            None,
        )
        .ok();
        match combined(base.as_deref(), ours.as_deref(), theirs.as_deref())? {
            Combined::Same => {}
            Combined::Conflict => merge.conflicts.push(path.to_owned()),
            Combined::Becomes(after) => merge.changed.push(Changed {
                #[cfg(unix)]
                mode: {
                    use std::os::unix::fs::PermissionsExt;
                    let meta = fs::metadata(place.join(full)).ok();
                    meta.map(|meta| meta.permissions().mode() & 0o777)
                },
                path: path.to_owned(),
                before: ours,
                after,
            }),
        }
    }
    Ok(merge)
}

#[derive(Debug, PartialEq)]
enum Combined {
    Same,
    Conflict,
    Becomes(Option<Vec<u8>>),
}

/// Lines are compared without the way they end, which git may keep otherwise than the files
/// have it. The result ends them as the project does.
fn combined(
    base: Option<&[u8]>,
    ours: Option<&[u8]>,
    theirs: Option<&[u8]>,
) -> Result<Combined, String> {
    let [base, mine, other] = [base, ours, theirs].map(|bytes| bytes.map(unix_ends));
    if mine == other {
        return Ok(Combined::Same);
    }
    let returns = ours.is_some_and(|bytes| bytes.windows(2).any(|pair| pair == b"\r\n"));
    let as_ours = |bytes: Vec<u8>| match returns && !bytes.contains(&0) {
        true => String::from_utf8_lossy(&bytes)
            .replace('\n', "\r\n")
            .into_bytes(),
        false => bytes,
    };
    if mine == base {
        let after = match ours {
            Some(_) => other.map(as_ours),
            None => theirs.map(<[u8]>::to_vec),
        };
        return Ok(Combined::Becomes(after));
    }
    let (Some(base), Some(mine), Some(other)) = (base, mine, other) else {
        return Ok(Combined::Conflict);
    };
    if [&base, &mine, &other]
        .iter()
        .any(|text| text.contains(&0) || std::str::from_utf8(text).is_err())
    {
        return Ok(Combined::Conflict);
    }
    Ok(match merge_lines(&base, &mine, &other)? {
        Some(merged) => Combined::Becomes(Some(as_ours(merged))),
        None => Combined::Conflict,
    })
}

fn unix_ends(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    for (at, byte) in bytes.iter().enumerate() {
        if *byte != b'\r' || bytes.get(at + 1) != Some(&b'\n') {
            out.push(*byte);
        }
    }
    out
}

/// Both changes together, or `None` when they are about the same lines.
fn merge_lines(base: &[u8], mine: &[u8], other: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    for (name, text) in [("mine", mine), ("base", base), ("other", other)] {
        fs::write(dir.path().join(name), text).map_err(|error| error.to_string())?;
    }
    // Its exit code is the number of conflicts.
    Ok(git(
        dir.path(),
        &["merge-file", "-p", "mine", "base", "other"],
        None,
    )
    .ok())
}

/// Removes a copy. What it links to belongs to the project, so the links go first.
pub(super) fn remove(place: &Path) {
    fn unlink(folder: &Path, depth: usize) {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            let linked = path.read_link().is_ok();
            if linked {
                let _ = fs::remove_dir(&path).or_else(|_| fs::remove_file(&path));
            } else if depth > 0 && path.is_dir() && !path.ends_with(".git") {
                unlink(&path, depth - 1);
            }
        }
    }
    unlink(place, 6);
    let _ = fs::remove_dir_all(place);
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in super::super) fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let file = dir.path().join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        let run = |args: &[&str]| git(dir.path(), args, None).unwrap();
        run(&["init", "-q"]);
        run(&["add", "-A"]);
        let who = ["-c", "user.name=t", "-c", "user.email=t@t"];
        run(&[&who[..], &["commit", "-qm", "x"]].concat());
        dir
    }

    fn read(folder: &Path, name: &str) -> String {
        fs::read_to_string(folder.join(name)).unwrap()
    }

    #[test]
    fn a_copy_has_the_files_as_they_are_now_and_leaves_the_project_alone() {
        let dir = project(&[
            (".gitignore", "node_modules/\nout/\n"),
            ("app/a.txt", "a\r\n"),
            ("app/gone.txt", "x\n"),
            ("b.txt", "b\n"),
        ]);
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("app/new.txt"), "new\n").unwrap();
        fs::remove_file(root.join("app/gone.txt")).unwrap();
        fs::create_dir_all(root.join("app/node_modules/x")).unwrap();
        fs::write(root.join("app/node_modules/x/index.js"), "1").unwrap();
        fs::create_dir(root.join("out")).unwrap();
        let state = git(&root, &["status", "-s"], None).unwrap();

        let places = tempfile::tempdir().unwrap();
        let place = places.path().join("w1");
        let folder = make(&root.join("app"), &place).unwrap();
        assert_eq!(folder, place.join("app"));
        assert_eq!(read(&folder, "a.txt"), "a\r\n");
        assert_eq!(read(&folder, "new.txt"), "new\n");
        assert!(!folder.join("gone.txt").exists());
        assert_eq!(read(&folder, "node_modules/x/index.js"), "1");
        assert_eq!(difference(&place).unwrap(), (Vec::new(), String::new()));

        fs::write(folder.join("a.txt"), "a\r\nmore\r\n").unwrap();
        let (files, lines) = difference(&place).unwrap();
        assert_eq!(files, ["app/a.txt (+1 -0)"]);
        assert!(lines.contains("+more"));

        remove(&place);
        assert!(!place.exists());
        assert_eq!(read(&root, "app/node_modules/x/index.js"), "1");
        assert_eq!(git(&root, &["status", "-s"], None).unwrap(), state);
        assert!(make(places.path(), &place).is_err(), "it needs git");
    }

    #[test]
    fn changes_go_together_unless_they_are_about_the_same_lines() {
        let lines = |text: &str| text.replace(' ', "\n").into_bytes();
        let base = lines("1 2 3 4 5 6 7 8 9 ");
        let mine = String::from_utf8(lines("one 2 3 4 5 6 7 8 9 ")).unwrap();
        let mine = mine.replace('\n', "\r\n").into_bytes();
        let other = lines("1 2 3 4 5 6 7 8 nine ");
        let both = String::from_utf8(lines("one 2 3 4 5 6 7 8 nine ")).unwrap();
        let both = both.replace('\n', "\r\n").into_bytes();
        let of = |base: &[u8], ours: &[u8], theirs: Option<&[u8]>| {
            combined(Some(base), Some(ours), theirs).unwrap()
        };
        assert_eq!(
            of(&base, &mine, Some(&other)),
            Combined::Becomes(Some(both))
        );
        let clash = lines("uno 2 3 4 5 6 7 8 9 ");
        assert_eq!(of(&base, &mine, Some(&clash)), Combined::Conflict);
        assert_eq!(of(&base, &mine, None), Combined::Conflict);
        assert_eq!(of(&base, &base, None), Combined::Becomes(None));
        assert_eq!(of(&base, &mine, Some(&mine)), Combined::Same);
        let new = combined(None, None, Some(b"x\r\n")).unwrap();
        assert_eq!(new, Combined::Becomes(Some(b"x\r\n".to_vec())));
    }
}
