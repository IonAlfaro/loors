//! Variables inside shell commands.
//!
//! A command template is written by the workflow's author, but what a variable brings in may come
//! from an e-mail, a web page or a model, and must never be run as code. Plain words (numbers,
//! paths, identifiers) are inserted as they are. Anything else is assigned to a shell variable as
//! a literal at the top of the script, and the template gets a reference to it, quoted to suit the
//! place it sits in. `{{raw:name}}` inserts the text itself, for authors who mean to run it.
//!
//! This protects the shell that runs the command. A program that is handed text to interpret
//! (`sh -c`, `eval`, `python -c`) still interprets what it receives.

use super::types::ExecutionContext;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dialect {
    Posix,
    PowerShell,
}

impl Dialect {
    /// The shell a command runs in: `sh` in a container and on Unix, PowerShell on Windows.
    pub(crate) fn of(docker_image: &str) -> Self {
        if cfg!(windows) && docker_image.trim().is_empty() {
            Self::PowerShell
        } else {
            Self::Posix
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Quote {
    /// Unquoted text, including the inside of `$( )` and backticks.
    Code {
        closer: Option<char>,
        depth: u32,
        arithmetic: bool,
    },
    Single,
    Double,
    Comment,
    /// Bash's `$'…'`, where `\'` does not end the string.
    AnsiC,
    /// PowerShell's `<# … #>`.
    BlockComment,
}

const TOP: Quote = Quote::Code {
    closer: None,
    depth: 0,
    arithmetic: false,
};

struct Heredoc {
    delimiter: String,
    literal: bool,
}

struct Script<'a> {
    dialect: Dialect,
    resolve: &'a dyn Fn(&str) -> Option<String>,
    /// Values referred to by name, in the order of their names.
    values: Vec<String>,
    out: String,
}

/// Where a value is about to be written.
#[derive(Clone, Copy)]
enum Place {
    Bare,
    DoubleQuoted,
    SingleQuoted,
    Comment,
    Arithmetic,
    AnsiC,
    Heredoc { literal: bool },
}

impl Script<'_> {
    fn is_plain(&self, value: &str) -> bool {
        let punctuation = match self.dialect {
            Dialect::Posix => "_./:@%+=,-",
            Dialect::PowerShell => "_./:\\-",
        };
        value
            .chars()
            .all(|c| c.is_alphanumeric() || punctuation.contains(c))
    }

    fn reference(&mut self, value: &str) -> String {
        let index = match self.values.iter().position(|known| known == value) {
            Some(index) => index,
            None => {
                self.values.push(value.to_string());
                self.values.len() - 1
            }
        };
        format!("${{LOORS_V{}}}", index + 1)
    }

    /// Writes the variable at the start of `rest`, if there is one, and returns its length.
    fn variable(&mut self, rest: &str, place: Place) -> Result<Option<usize>, String> {
        let Some(body) = rest.strip_prefix("{{") else {
            return Ok(None);
        };
        let Some(len) = body.find("}}") else {
            return Ok(None);
        };
        let name = &body[..len];
        let used = len + 4;
        if let Some(raw) = name.strip_prefix("raw:") {
            let Some(value) = (self.resolve)(raw) else {
                return Ok(None);
            };
            self.out.push_str(&value);
            return Ok(Some(used));
        }
        let Some(value) = (self.resolve)(name) else {
            return Ok(None);
        };
        // A NUL cannot be part of a command line.
        let value = value.replace('\0', "");
        let written = match place {
            Place::Arithmetic if value.trim().parse::<i64>().is_err() && !value.is_empty() => {
                return Err(format!(
                    "{{{{{name}}}}} is used in arithmetic but is not a whole number."
                ));
            }
            _ if self.is_plain(&value) => value,
            Place::Arithmetic => value,
            Place::Bare => {
                let reference = self.reference(&value);
                match self.dialect {
                    Dialect::Posix => format!("\"{reference}\""),
                    Dialect::PowerShell => reference,
                }
            }
            Place::DoubleQuoted | Place::Comment | Place::Heredoc { literal: false } => {
                self.reference(&value)
            }
            Place::SingleQuoted => match self.dialect {
                Dialect::Posix => value.replace('\'', "'\\''"),
                Dialect::PowerShell => quote_powershell(&value),
            },
            Place::AnsiC => {
                return Err(format!(
                    "{{{{{name}}}}} sits inside $'…', where it cannot be inserted safely. Use \"…\" \
                     instead."
                ));
            }
            Place::Heredoc { literal: true } => {
                return Err(format!(
                    "{{{{{name}}}}} sits in a here-document that takes its text literally, where \
                     it cannot be inserted safely. Pass it through a file or an argument instead."
                ));
            }
        };
        self.out.push_str(&written);
        Ok(Some(used))
    }

    fn scan(&mut self, template: &str) -> Result<(), String> {
        let posix = self.dialect == Dialect::Posix;
        let escape = if posix { '\\' } else { '`' };
        let mut stack = vec![TOP];
        let mut heredocs: Vec<Heredoc> = Vec::new();
        let mut i = 0;
        while i < template.len() {
            let rest = &template[i..];
            let quote = *stack.last().unwrap_or(&TOP);
            let place = match quote {
                Quote::Code {
                    arithmetic: true, ..
                } => Place::Arithmetic,
                // Bash evaluates the operands of `[[ a -eq b ]]` as arithmetic, which runs
                // `a[$(…)]`: only whole numbers go there.
                Quote::Code { .. } | Quote::Double
                    if posix && in_arithmetic_test(&self.out, rest) =>
                {
                    Place::Arithmetic
                }
                Quote::Code { .. } => Place::Bare,
                Quote::Single => Place::SingleQuoted,
                Quote::Double => Place::DoubleQuoted,
                Quote::Comment | Quote::BlockComment => Place::Comment,
                Quote::AnsiC => Place::AnsiC,
            };
            if let Some(used) = self.variable(rest, place)? {
                i += used;
                continue;
            }
            let c = rest.chars().next().unwrap_or_default();
            let mut used = c.len_utf8();
            match quote {
                Quote::Single => {
                    if c == '\'' {
                        stack.pop();
                    }
                    self.out.push(c);
                }
                Quote::Comment => {
                    if c == '\n' {
                        stack.pop();
                        continue;
                    }
                    self.out.push(c);
                }
                Quote::AnsiC => {
                    self.out.push(c);
                    if c == '\\' {
                        if let Some(n) = rest[used..].chars().next() {
                            self.out.push(n);
                            used += n.len_utf8();
                        }
                    } else if c == '\'' {
                        stack.pop();
                    }
                }
                Quote::BlockComment => {
                    if rest.starts_with("#>") {
                        used = 2;
                        self.out.push_str("#>");
                        stack.pop();
                    } else {
                        self.out.push(c);
                    }
                }
                _ if c == escape => {
                    let next = &rest[used..];
                    if next.starts_with("{{") {
                        // Keep the character itself; it must not escape what is written next.
                        self.out.push(escape);
                        self.out.push(escape);
                    } else {
                        self.out.push(c);
                        if let Some(n) = next.chars().next() {
                            self.out.push(n);
                            used += n.len_utf8();
                        }
                    }
                }
                _ if rest.starts_with("$((") && posix => {
                    used = 3;
                    self.out.push_str("$((");
                    stack.push(Quote::Code {
                        closer: Some(')'),
                        depth: 1,
                        arithmetic: true,
                    });
                }
                _ if rest.starts_with("$(") => {
                    used = 2;
                    self.out.push_str("$(");
                    stack.push(Quote::Code {
                        closer: Some(')'),
                        depth: 0,
                        arithmetic: false,
                    });
                }
                Quote::Double => {
                    if c == '"' {
                        stack.pop();
                    } else if c == '`' && posix {
                        stack.push(Quote::Code {
                            closer: Some('`'),
                            depth: 0,
                            arithmetic: false,
                        });
                    }
                    self.out.push(c);
                }
                Quote::Code {
                    closer,
                    depth,
                    arithmetic,
                } => {
                    let word_start = self
                        .out
                        .chars()
                        .last()
                        .is_none_or(|p| p.is_whitespace() || ";&|(".contains(p));
                    if !posix && (rest.starts_with("@'") || rest.starts_with("@\"")) {
                        used = self.here_string(rest)?;
                    } else if !posix && rest.starts_with("<#") {
                        used = 2;
                        self.out.push_str("<#");
                        stack.push(Quote::BlockComment);
                    } else if posix && rest.starts_with("$'") {
                        used = 2;
                        self.out.push_str("$'");
                        stack.push(Quote::AnsiC);
                    } else if posix && !arithmetic && word_start && rest.starts_with("((") {
                        // Bash's arithmetic command, read like `$(( ))`.
                        used = 2;
                        self.out.push_str("((");
                        stack.push(Quote::Code {
                            closer: Some(')'),
                            depth: 1,
                            arithmetic: true,
                        });
                    } else if posix && rest.starts_with("<<<") {
                        used = 3;
                        self.out.push_str("<<<");
                    } else if posix && !arithmetic && rest.starts_with("<<") {
                        let (len, heredoc) = heredoc_start(rest);
                        used = len;
                        self.out.push_str(&rest[..len]);
                        heredocs.extend(heredoc);
                    } else if c == '\n' && !heredocs.is_empty() {
                        self.out.push('\n');
                        for heredoc in heredocs.drain(..) {
                            used += self.heredoc_body(&rest[used..], &heredoc)?;
                        }
                    } else {
                        match c {
                            '\'' => stack.push(Quote::Single),
                            '"' => stack.push(Quote::Double),
                            '#' if word_start && !arithmetic => stack.push(Quote::Comment),
                            '(' => {
                                if let Some(Quote::Code { depth, .. }) = stack.last_mut() {
                                    *depth += 1;
                                }
                            }
                            ')' if depth > 0 => {
                                if let Some(Quote::Code { depth, .. }) = stack.last_mut() {
                                    *depth -= 1;
                                }
                                // The second `)` of `$(( ))`.
                                if arithmetic && depth == 1 && rest[1..].starts_with(')') {
                                    self.out.push(')');
                                    used += 1;
                                    stack.pop();
                                }
                            }
                            ')' if closer == Some(')') => {
                                stack.pop();
                            }
                            '`' if posix && closer == Some('`') => {
                                stack.pop();
                            }
                            '`' if posix => stack.push(Quote::Code {
                                closer: Some('`'),
                                depth: 0,
                                arithmetic: false,
                            }),
                            _ => {}
                        }
                        self.out.push(c);
                    }
                }
            }
            i += used;
        }
        Ok(())
    }

    /// The body of a here-document, up to and including its delimiter line.
    fn heredoc_body(&mut self, body: &str, heredoc: &Heredoc) -> Result<usize, String> {
        let mut i = 0;
        while i < body.len() {
            let rest = &body[i..];
            if i == 0 || body[..i].ends_with('\n') {
                let line = rest.split('\n').next().unwrap_or_default();
                if line.trim_start_matches('\t') == heredoc.delimiter {
                    let len = line.len() + usize::from(rest.len() > line.len());
                    self.out.push_str(&rest[..len]);
                    return Ok(i + len);
                }
            }
            let place = Place::Heredoc {
                literal: heredoc.literal,
            };
            if let Some(used) = self.variable(rest, place)? {
                i += used;
                continue;
            }
            let c = rest.chars().next().unwrap_or_default();
            self.out.push(c);
            i += c.len_utf8();
            if c == '\\' && !heredoc.literal && body[i..].starts_with("{{") {
                self.out.push('\\');
            }
        }
        Ok(i)
    }

    /// A PowerShell `@' '@` or `@" "@` string, taken whole.
    fn here_string(&mut self, rest: &str) -> Result<usize, String> {
        let literal = rest.starts_with("@'");
        let end = if literal { "\n'@" } else { "\n\"@" };
        let len = rest.find(end).map_or(rest.len(), |at| at + end.len());
        let mut i = 0;
        while i < len {
            let part = &rest[i..len];
            if part.starts_with("{{") {
                let place = if literal {
                    // Only the closing mark could end a literal here-string.
                    Place::Heredoc { literal: true }
                } else {
                    Place::DoubleQuoted
                };
                if literal {
                    if let Some(used) = self.literal_here_value(part)? {
                        i += used;
                        continue;
                    }
                } else if let Some(used) = self.variable(part, place)? {
                    i += used;
                    continue;
                }
            }
            let c = part.chars().next().unwrap_or_default();
            self.out.push(c);
            i += c.len_utf8();
        }
        Ok(len)
    }

    fn literal_here_value(&mut self, rest: &str) -> Result<Option<usize>, String> {
        let Some(len) = rest[2..].find("}}") else {
            return Ok(None);
        };
        let Some(value) = (self.resolve)(&rest[2..2 + len]) else {
            return Ok(None);
        };
        if value.contains("'@") {
            return Err("A value would close the PowerShell here-string it sits in.".into());
        }
        self.out.push_str(&value);
        Ok(Some(len + 4))
    }
}

/// PowerShell also reads typographic apostrophes as quotes.
fn quote_powershell(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        out.push(c);
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
            out.push(c);
        }
    }
    out
}

/// Reads `<<[-] delimiter` and returns its length.
fn heredoc_start(rest: &str) -> (usize, Option<Heredoc>) {
    let after = &rest[2..];
    let word = after
        .strip_prefix('-')
        .unwrap_or(after)
        .trim_start_matches([' ', '\t']);
    let end = word
        .find(|c: char| c.is_whitespace() || ";&|<>()".contains(c))
        .unwrap_or(word.len());
    let token = &word[..end];
    let delimiter: String = token.chars().filter(|c| !"'\"\\".contains(*c)).collect();
    let len = rest.len() - word.len() + end;
    let heredoc = (!delimiter.is_empty()).then(|| Heredoc {
        literal: delimiter != token,
        delimiter,
    });
    (len, heredoc)
}

/// Whether the text about to be written sits in a `[[ … ]]` that compares numbers.
fn in_arithmetic_test(written: &str, rest: &str) -> bool {
    let Some(open) = written.rfind("[[") else {
        return false;
    };
    let before = &written[open..];
    if before.contains("]]") {
        return false;
    }
    let after = rest.split("]]").next().unwrap_or(rest);
    ["-eq", "-ne", "-lt", "-le", "-gt", "-ge"].iter().any(|op| {
        before
            .split_whitespace()
            .chain(after.split_whitespace())
            .any(|w| w == *op)
    })
}

pub(crate) fn render(
    template: &str,
    dialect: Dialect,
    resolve: &dyn Fn(&str) -> Option<String>,
) -> Result<String, String> {
    let mut script = Script {
        dialect,
        resolve,
        values: Vec::new(),
        out: String::with_capacity(template.len()),
    };
    script.scan(template)?;
    let mut prelude = String::new();
    for (index, value) in script.values.iter().enumerate() {
        let n = index + 1;
        prelude.push_str(&match dialect {
            Dialect::Posix => format!("LOORS_V{n}='{}'\n", value.replace('\'', "'\\''")),
            Dialect::PowerShell => format!("$LOORS_V{n} = '{}'\n", quote_powershell(value)),
        });
    }
    Ok(prelude + &script.out)
}

impl ExecutionContext {
    /// `render_template` for a command line: see the module documentation.
    pub(crate) fn render_command(
        &self,
        template: &str,
        dialect: Dialect,
        extra: impl Fn(&str) -> Option<String>,
    ) -> Result<String, String> {
        render(template, dialect, &|name| {
            self.lookup(name).or_else(|| extra(name))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    const HOSTILE: &str =
        "a'b\"c $(touch pwned) `touch pwned` ; touch pwned\n| touch pwned \\ {{x}} *";

    fn render_one(template: &str, value: &str, dialect: Dialect) -> Result<String, String> {
        render(template, dialect, &|name| {
            (name == "v").then(|| value.to_string())
        })
    }

    #[test]
    fn plain_values_are_inserted_as_before() {
        assert_eq!(
            render_one("cat {{v}}.txt", "report-2", Dialect::Posix).unwrap(),
            "cat report-2.txt"
        );
        assert_eq!(render_one("ls {{v}}", "", Dialect::Posix).unwrap(), "ls ");
        assert_eq!(
            render_one("echo {{raw:v}} {{other}}", "a; b", Dialect::Posix).unwrap(),
            "echo a; b {{other}}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_hostile_value_stays_text_wherever_it_is_written() {
        let templates = [
            "printf %s {{v}}",
            "printf %s \"{{v}}\"",
            "printf %s '{{v}}'",
            "printf %s \"$(printf %s \"{{v}}\")\"",
            "printf %s \"$(printf %s '{{v}}')\"",
            "x={{v}}; printf %s \"$x\" # {{v}}",
            "cat <<EOF\n{{v}}\nEOF",
            "(printf %s {{v}})",
            "printf %s \"$((1 + 1))\" >/dev/null; printf %s {{v}}",
        ];
        for template in templates {
            let dir = tempfile::tempdir().unwrap();
            let script = render_one(template, HOSTILE, Dialect::Posix).unwrap();
            let out = std::process::Command::new("/bin/sh")
                .args(["-c", &script])
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8_lossy(&out.stdout).trim_end_matches('\n'),
                HOSTILE,
                "{template}\n{script}"
            );
            assert!(!dir.path().join("pwned").exists(), "{template}\n{script}");
        }
    }

    #[test]
    fn places_that_cannot_be_made_safe_are_refused() {
        let quoted = "cat <<'EOF'\n{{v}}\nEOF";
        assert!(render_one(quoted, "a b", Dialect::Posix).is_err());
        assert_eq!(
            render_one(quoted, "ok", Dialect::Posix).unwrap(),
            "cat <<'EOF'\nok\nEOF"
        );
        assert!(render_one("echo $(({{v}} + 1))", "a[$(id)]", Dialect::Posix).is_err());
        for template in ["printf %s $'{{v}}'", "printf %s $'it\\'s {{v}}'"] {
            assert!(
                render_one(template, "a b", Dialect::Posix).is_err(),
                "{template}"
            );
        }
        for template in [
            "(( {{v}} > 1 )) && echo big",
            "[[ {{v}} -eq 1 ]] && echo one",
            "[[ \"{{v}}\" -gt 1 ]] && echo big",
        ] {
            assert!(
                render_one(template, "a[$(id)]", Dialect::Posix).is_err(),
                "{template}"
            );
            assert!(
                render_one(template, "3", Dialect::Posix).is_ok(),
                "{template}"
            );
        }
        // A string comparison takes any text.
        assert!(render_one("[[ \"{{v}}\" == x ]]", "a b", Dialect::Posix).is_ok());
        assert_eq!(
            render_one("echo $(({{v}} + 1))", "41", Dialect::Posix).unwrap(),
            "echo $((41 + 1))"
        );
    }

    #[test]
    fn powershell_values_are_referred_to_or_escaped() {
        let value = "a'; Remove-Item x; '";
        assert_eq!(
            render_one("echo {{v}} \"{{v}}\"", value, Dialect::PowerShell).unwrap(),
            "$LOORS_V1 = 'a''; Remove-Item x; '''\necho ${LOORS_V1} \"${LOORS_V1}\""
        );
        assert_eq!(
            render_one("echo '{{v}}'", value, Dialect::PowerShell).unwrap(),
            "echo 'a''; Remove-Item x; '''"
        );
        // An apostrophe in a block comment opens nothing.
        let rendered = render_one(
            "<# don't touch #>\nWrite-Output {{v}}",
            "x; Remove-Item -Recurse C:\\data",
            Dialect::PowerShell,
        )
        .unwrap();
        assert!(rendered.ends_with("Write-Output ${LOORS_V1}"), "{rendered}");
    }
}
