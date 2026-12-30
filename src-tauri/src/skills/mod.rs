//! Skills: folders with instructions an agent loads when it needs them.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillSummary {
    pub name: String,
    pub description: String,
    pub path: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoadedSkill {
    pub name: String,
    pub description: String,
    pub body: String,
    pub path: String,
}

pub fn global_skills_dir() -> PathBuf {
    crate::paths::loors_data_dir().join("skills")
}

#[cfg(target_os = "linux")]
const WORKSPACE_SKILL_ROOTS: &[&str] = &[".loors/skills", ".agents/skills", ".claude/skills"];

#[cfg(target_os = "linux")]
fn isolated_skill_path(root: &Path, path: &Path) -> Result<PathBuf, String> {
    use std::path::Component;
    let relative = if path.is_absolute() {
        path.strip_prefix(root)
            .map_err(|_| "Skill is outside the authorized workspace")?
    } else {
        path
    };
    if relative
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err("Invalid skill path".into());
    }
    for prefix in WORKSPACE_SKILL_ROOTS {
        if let Ok(suffix) = relative.strip_prefix(prefix) {
            if matches!(suffix.components().count(), 1 | 2)
                && suffix
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.eq_ignore_ascii_case("SKILL.md"))
            {
                return Ok(relative.to_owned());
            }
        }
    }
    Err("Skill must be a SKILL.md in an approved project skill directory".into())
}

#[cfg(target_os = "linux")]
fn read_isolated_skill(root: &Path, path: &Path) -> Result<LoadedSkill, String> {
    let relative = isolated_skill_path(root, path)?;
    let raw = crate::tools::isolated_read_text_with_limit(root, &relative, 32 * 1024)?;
    if raw.contains('\0') {
        return Err("Invalid skill content".into());
    }
    let fallback = relative
        .parent()
        .and_then(Path::file_name)
        .and_then(|s| s.to_str())
        .unwrap_or("skill");
    let absolute = root.join(&relative);
    let mut skill = parse_skill_md(
        &raw,
        fallback,
        absolute.to_str().ok_or("Invalid skill path encoding")?,
    );
    if skill.name.chars().any(char::is_control) || skill.name.len() > 128 {
        return Err("Invalid skill name".into());
    }
    skill
        .description
        .truncate(skill.description.floor_char_boundary(512));
    skill.body.truncate(skill.body.floor_char_boundary(8192));
    Ok(skill)
}

#[cfg(target_os = "linux")]
fn discover_isolated_skills(root: &Path) -> Vec<SkillSummary> {
    let mut found = Vec::new();
    let mut attempted = 0usize;
    for prefix in WORKSPACE_SKILL_ROOTS {
        let directory = Path::new(prefix);
        let Ok((entries, _)) = crate::tools::isolated_list_paths(root, directory, false, 128)
        else {
            continue;
        };
        for name in entries {
            if attempted >= 64 {
                break;
            }
            let relative = if let Some(folder) = name.strip_suffix('/') {
                directory.join(folder).join("SKILL.md")
            } else if name.eq_ignore_ascii_case("SKILL.md") {
                directory.join(name)
            } else {
                continue;
            };
            attempted += 1;
            if let Ok(loaded) = read_isolated_skill(root, &relative) {
                found.push(SkillSummary {
                    name: loaded.name,
                    description: loaded.description,
                    path: loaded.path,
                    source: "workspace".into(),
                });
            }
        }
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));
    found.dedup_by(|a, b| a.path == b.path);
    found
}

// Only exact paths chosen by the user are accepted in restrictive mode.
// A matching frontmatter name is not an authorization to load a skill.
pub fn load_workspace_skill(_workspace: &str, path: &Path) -> Result<LoadedSkill, String> {
    if crate::tools::commands::isolated_tools_required() {
        #[cfg(target_os = "linux")]
        {
            return read_isolated_skill(&crate::tools::workspace_root(_workspace)?, path);
        }
        #[cfg(not(target_os = "linux"))]
        {
            return Err("Isolated skills are unavailable on this platform".into());
        }
    }
    load_skill_file(path)
}

pub fn discover_skills(workspace: &str) -> Vec<SkillSummary> {
    if crate::tools::commands::isolated_tools_required() {
        #[cfg(target_os = "linux")]
        {
            return crate::tools::workspace_root(workspace)
                .map(|root| discover_isolated_skills(&root))
                .unwrap_or_default();
        }
        #[cfg(not(target_os = "linux"))]
        {
            return Vec::new();
        }
    }
    let mut roots: Vec<(PathBuf, &str)> = vec![(global_skills_dir(), "global")];

    let ws = if workspace.trim().is_empty() || workspace == "." {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    } else {
        PathBuf::from(workspace)
    };

    roots.push((ws.join(".loors").join("skills"), "workspace"));
    roots.push((ws.join(".agents").join("skills"), "workspace"));
    roots.push((ws.join(".claude").join("skills"), "workspace"));

    let mut found = Vec::new();
    for (root, source) in roots {
        if !root.exists() {
            continue;
        }
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let skill_file = if path.is_dir() {
                path.join("SKILL.md")
            } else if path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case("SKILL.md"))
                .unwrap_or(false)
            {
                path
            } else {
                continue;
            };

            if skill_file.is_file() {
                if let Ok(loaded) = load_skill_file(&skill_file) {
                    found.push(SkillSummary {
                        name: loaded.name,
                        description: loaded.description,
                        path: loaded.path,
                        source: source.to_string(),
                    });
                }
            }
        }
    }

    found.sort_by(|a, b| a.name.cmp(&b.name));
    found.dedup_by(|a, b| a.path == b.path);
    found
}

pub fn load_skill_file(path: &Path) -> Result<LoadedSkill, String> {
    if crate::tools::commands::isolated_tools_required() {
        return Err("Use the workspace-scoped skill loader in isolated mode".into());
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Could not read SKILL.md '{}': {e}", path.display()))?;
    let fallback_name = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("skill")
        .to_string();
    Ok(parse_skill_md(
        &raw,
        &fallback_name,
        &path.to_string_lossy(),
    ))
}

pub fn parse_skill_md(raw: &str, fallback_name: &str, path: &str) -> LoadedSkill {
    let normalized = raw.replace("\r\n", "\n");
    let mut name = fallback_name.to_string();
    let mut description = String::new();
    let mut body = normalized.clone();

    if let Some(rest) = normalized.strip_prefix("---\n") {
        if let Some(end_idx) = rest.find("\n---") {
            let frontmatter = &rest[..end_idx];
            body = rest[end_idx + 4..].trim_start().to_string();

            for line in frontmatter.lines() {
                let trimmed = line.trim();
                if let Some(val) = trimmed.strip_prefix("name:") {
                    let v = val.trim().trim_matches('"').trim_matches('\'');
                    if !v.is_empty() {
                        name = v.to_string();
                    }
                } else if let Some(val) = trimmed.strip_prefix("description:") {
                    let v = val.trim().trim_matches('"').trim_matches('\'');
                    if !v.is_empty() {
                        description = v.to_string();
                    }
                }
            }
        }
    }

    LoadedSkill {
        name,
        description,
        body,
        path: path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn isolated_skills_require_approved_locations_and_reject_links() {
        use std::os::unix::fs::symlink;
        let project = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let root = project.path().canonicalize().unwrap();
        fs::create_dir_all(root.join(".agents/skills/local")).unwrap();
        fs::write(
            root.join(".agents/skills/local/SKILL.md"),
            "---\nname: local\n---\nProject instructions",
        )
        .unwrap();
        fs::write(external.path().join("SKILL.md"), "external instructions").unwrap();
        symlink(external.path(), root.join(".agents/skills/escape")).unwrap();
        fs::write(root.join("SKILL.md"), "unapproved location").unwrap();
        let skills = discover_isolated_skills(&root);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "local");
        assert!(read_isolated_skill(&root, Path::new(".agents/skills/local/SKILL.md")).is_ok());
        assert!(read_isolated_skill(&root, Path::new(".agents/skills/escape/SKILL.md")).is_err());
        assert!(read_isolated_skill(&root, Path::new("SKILL.md")).is_err());
    }

    #[test]
    fn parses_skill_md_frontmatter_and_body() {
        let raw = "---\nname: android-tdd\ndescription: \"Reglas de testing Android\"\n---\n\n# Pasos\n1. Ejecuta gradlew test\n";
        let skill = parse_skill_md(raw, "fallback", "/tmp/SKILL.md");
        assert_eq!(skill.name, "android-tdd");
        assert_eq!(skill.description, "Reglas de testing Android");
        assert!(skill.body.contains("gradlew test"));
    }
}
