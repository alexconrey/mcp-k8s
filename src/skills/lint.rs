//! Checks for skill authors, stricter than [`Skill::from_files`]. CI runs them
//! on the bundled skills (`tests/skills.rs`); embedders can run them on their
//! own skills in their tests.
//!
//! - [`host_limits`]: common host limits on file and skill sizes, and the
//!   Agent Skills advice to keep `SKILL.md` under 500 lines;
//! - [`frontmatter_fields`]: only the fields the Agent Skills spec defines
//!   (its reference validator rejects others);
//! - [`references`]: relative links resolve to a file or directory inside the
//!   skill;
//! - [`tool_mentions`]: every tool a skill names exists.
//!
//! References and tool names are found in the Markdown files outside fenced
//! code blocks. A reference is the target of an inline link or a link
//! definition (URLs and `#anchors` excluded), or an inline code span holding
//! a relative `.md` path with a `/`. Both resolve against the skill's root,
//! as the Agent Skills format and the extension specify. A tool mention is an
//! inline code span holding a snake_case identifier with at least one `_`
//! (`get_pod_logs`); it must be a tool name or an argument of a tool.

use std::collections::{BTreeSet, HashSet};
use std::fmt;

use serde_json::Value;

use super::{Skill, SKILL_MD};

/// A common host limit on one file of a skill, in bytes ("100 KB").
pub const HOST_MAX_FILE_BYTES: u64 = 100_000;
/// A common host limit on a whole skill, in bytes ("400 KB").
pub const HOST_MAX_SKILL_BYTES: u64 = 400_000;
/// The Agent Skills advice: keep `SKILL.md` under 500 lines.
pub const MAX_SKILL_MD_LINES: usize = 500;
/// The frontmatter fields the Agent Skills spec defines.
pub const AGENT_SKILLS_FIELDS: &[&str] = &[
    "name",
    "description",
    "license",
    "compatibility",
    "metadata",
    "allowed-tools",
];

/// A problem in one file of a skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    /// The file's path relative to the skill's root.
    pub file: String,
    /// What's wrong.
    pub message: String,
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.file, self.message)
    }
}

fn issue(file: &str, message: String) -> Issue {
    Issue {
        file: file.to_string(),
        message,
    }
}

/// Every check. `tools` are tool definitions as `tools/list` returns them
/// (`name` and `inputSchema`); pass all of them, including tools an operator
/// might disable.
pub fn check(skill: &Skill, tools: &[Value]) -> Vec<Issue> {
    let mut issues = host_limits(skill);
    issues.extend(frontmatter_fields(skill));
    issues.extend(references(skill));
    issues.extend(tool_mentions(skill, tools));
    issues
}

/// Files over [`HOST_MAX_FILE_BYTES`], a skill over [`HOST_MAX_SKILL_BYTES`],
/// and a `SKILL.md` of [`MAX_SKILL_MD_LINES`] lines or more.
pub fn host_limits(skill: &Skill) -> Vec<Issue> {
    let mut issues = Vec::new();
    for file in skill.files() {
        if file.size() > HOST_MAX_FILE_BYTES {
            issues.push(issue(
                file.path(),
                format!(
                    "{} bytes, over the common host limit of {HOST_MAX_FILE_BYTES} per file",
                    file.size()
                ),
            ));
        }
    }
    if skill.total_size() > HOST_MAX_SKILL_BYTES {
        issues.push(issue(
            SKILL_MD,
            format!(
                "the skill is {} bytes, over the common host limit of {HOST_MAX_SKILL_BYTES}",
                skill.total_size()
            ),
        ));
    }
    if let Some(file) = skill.file(SKILL_MD) {
        let lines = file.text().lines().count();
        if lines >= MAX_SKILL_MD_LINES {
            issues.push(issue(
                SKILL_MD,
                format!("{lines} lines; keep it under {MAX_SKILL_MD_LINES} and move detail into referenced files"),
            ));
        }
    }
    issues
}

/// Frontmatter fields outside [`AGENT_SKILLS_FIELDS`].
pub fn frontmatter_fields(skill: &Skill) -> Vec<Issue> {
    skill
        .frontmatter()
        .keys()
        .filter(|key| !AGENT_SKILLS_FIELDS.contains(&key.as_str()))
        .map(|key| {
            issue(
                SKILL_MD,
                format!("frontmatter field '{key}' isn't defined by the Agent Skills spec"),
            )
        })
        .collect()
}

/// Relative references that are absolute, leave the skill, or name nothing
/// in it.
pub fn references(skill: &Skill) -> Vec<Issue> {
    let mut issues = Vec::new();
    for file in markdown_files(skill) {
        for target in reference_targets(file.text()) {
            let problem = match resolve(&target) {
                Err(problem) => Some(problem),
                Ok(resolved) if !exists(skill, &resolved) => Some(format!(
                    "'{resolved}' isn't a file or directory of the skill"
                )),
                Ok(_) => None,
            };
            if let Some(problem) = problem {
                issues.push(issue(
                    file.path(),
                    format!("reference '{target}': {problem}"),
                ));
            }
        }
    }
    issues
}

/// Mentions of tools that don't exist: snake_case identifiers in inline code
/// that are neither a tool's name nor one of its arguments.
pub fn tool_mentions(skill: &Skill, tools: &[Value]) -> Vec<Issue> {
    let mut known = HashSet::new();
    for tool in tools {
        if let Some(name) = tool["name"].as_str() {
            known.insert(name.to_string());
        }
        collect_properties(&tool["inputSchema"], &mut known);
    }
    let mut issues = Vec::new();
    for file in markdown_files(skill) {
        for ident in identifiers(file.text()) {
            if !known.contains(&ident) {
                issues.push(issue(
                    file.path(),
                    format!("`{ident}` is not a tool or a tool argument"),
                ));
            }
        }
    }
    issues
}

/// The snake_case identifiers in the inline code of a skill's Markdown files:
/// the tools (and arguments) it mentions.
pub fn mentioned_identifiers(skill: &Skill) -> BTreeSet<String> {
    markdown_files(skill)
        .flat_map(|file| identifiers(file.text()))
        .collect()
}

fn markdown_files(skill: &Skill) -> impl Iterator<Item = &super::SkillFile> {
    skill
        .files()
        .filter(|file| file.mime_type() == "text/markdown")
}

/// Every property name anywhere in a JSON schema.
fn collect_properties(schema: &Value, out: &mut HashSet<String>) {
    match schema {
        Value::Object(map) => {
            if let Some(Value::Object(props)) = map.get("properties") {
                out.extend(props.keys().cloned());
            }
            for value in map.values() {
                collect_properties(value, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_properties(item, out);
            }
        }
        _ => {}
    }
}

/// The lines of a Markdown text outside fenced code blocks.
fn prose_lines(text: &str) -> impl Iterator<Item = &str> {
    let mut fence: Option<(char, usize)> = None;
    text.lines().filter(move |line| {
        let trimmed = line.trim_start();
        let marker = trimmed.chars().next().filter(|c| *c == '`' || *c == '~');
        if let Some(c) = marker {
            let run = trimmed.chars().take_while(|x| *x == c).count();
            if run >= 3 {
                match fence {
                    None => {
                        fence = Some((c, run));
                        return false;
                    }
                    Some((open, len)) if open == c && run >= len => {
                        fence = None;
                        return false;
                    }
                    Some(_) => {}
                }
            }
        }
        fence.is_none()
    })
}

/// The inline code spans of one line, and the line with them blanked out.
fn split_code_spans(line: &str) -> (Vec<&str>, String) {
    let bytes = line.as_bytes();
    let mut spans = Vec::new();
    let mut prose = String::with_capacity(line.len());
    let mut i = 0;
    let mut copied = 0;
    while i < bytes.len() {
        if bytes[i] != b'`' {
            i += 1;
            continue;
        }
        let open = i;
        while i < bytes.len() && bytes[i] == b'`' {
            i += 1;
        }
        let ticks = i - open;
        let mut j = i;
        let mut close = None;
        while j < bytes.len() {
            if bytes[j] == b'`' {
                let run = j;
                while j < bytes.len() && bytes[j] == b'`' {
                    j += 1;
                }
                if j - run == ticks {
                    close = Some(run);
                    break;
                }
            } else {
                j += 1;
            }
        }
        if let Some(close) = close {
            spans.push(line[i..close].trim());
            prose.push_str(&line[copied..open]);
            prose.push(' ');
            copied = close + ticks;
            i = copied;
        }
    }
    prose.push_str(&line[copied..]);
    (spans, prose)
}

/// The snake_case identifiers in inline code: `[a-z][a-z0-9]*(_[a-z0-9]+)+`.
fn identifiers(text: &str) -> Vec<String> {
    prose_lines(text)
        .flat_map(|line| split_code_spans(line).0)
        .filter(|span| is_snake_identifier(span))
        .map(str::to_string)
        .collect()
}

fn is_snake_identifier(s: &str) -> bool {
    s.contains('_')
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.split('_').all(|part| {
            !part.is_empty() && part.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9'))
        })
}

/// Link targets and code-span paths that refer to files of the skill.
fn reference_targets(text: &str) -> Vec<String> {
    let mut targets = Vec::new();
    for line in prose_lines(text) {
        let (spans, prose) = split_code_spans(line);
        for span in spans {
            if span.ends_with(".md")
                && span.contains('/')
                && !span.contains("://")
                && !span.contains(char::is_whitespace)
            {
                targets.push(span.to_string());
            }
        }
        // Link definitions: `[label]: target`.
        let trimmed = prose.trim_start();
        if trimmed.starts_with('[') {
            if let Some((_, rest)) = trimmed.split_once("]:") {
                if let Some(target) = rest.split_whitespace().next() {
                    push_link_target(target, &mut targets);
                }
            }
        }
        // Inline links: `[text](target "title")`.
        let mut rest = prose.as_str();
        while let Some(at) = rest.find("](") {
            rest = &rest[at + 2..];
            let end = rest.find(')').unwrap_or(rest.len());
            if let Some(target) = rest[..end].split_whitespace().next() {
                push_link_target(target, &mut targets);
            }
            rest = &rest[end..];
        }
    }
    targets
}

fn push_link_target(target: &str, targets: &mut Vec<String>) {
    let target = target.trim_start_matches('<').trim_end_matches('>');
    if target.contains("://") || target.starts_with("mailto:") || target.starts_with('#') {
        return;
    }
    let target = target.split(['#', '?']).next().unwrap_or_default();
    if !target.is_empty() {
        targets.push(target.to_string());
    }
}

/// Resolve a reference against the skill's root.
fn resolve(target: &str) -> Result<String, String> {
    if target.starts_with('/') {
        return Err("absolute paths don't resolve inside the skill".to_string());
    }
    let mut parts: Vec<&str> = Vec::new();
    for segment in target.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err("it leaves the skill's directory".to_string());
                }
            }
            s => parts.push(s),
        }
    }
    Ok(parts.join("/"))
}

/// Whether `path` is the root, a file or a directory of the skill.
fn exists(skill: &Skill, path: &str) -> bool {
    path.is_empty()
        || skill.file(path).is_some()
        || skill.files().any(|file| {
            file.path()
                .strip_prefix(path)
                .is_some_and(|rest| rest.starts_with('/'))
        })
}
