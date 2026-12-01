//! A validated skill and its files.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use super::{SkillError, MAX_FILES, MAX_TOTAL_BYTES, SKILL_MD, URI_PREFIX};

/// Agent Skills limits on frontmatter fields, in characters.
const MAX_NAME_CHARS: usize = 64;
const MAX_DESCRIPTION_CHARS: usize = 1024;
const MAX_COMPATIBILITY_CHARS: usize = 500;
/// A sanity limit on file paths and skill paths, in bytes.
const MAX_PATH_BYTES: usize = 512;

/// A validated skill: its path, the frontmatter of its `SKILL.md`, and its
/// files with their manifest entries.
///
/// The skill path is `[prefix/]name`: the final segment is the skill's
/// directory name and must equal the frontmatter `name`; any preceding
/// segments are an organizational prefix (`acme/billing/refunds` is the skill
/// `refunds`). Its `SKILL.md` is served at `skill://<path>/SKILL.md`.
///
/// Cloning is cheap: file contents are shared.
#[derive(Debug, Clone, PartialEq)]
pub struct Skill {
    path: String,
    uri: String,
    frontmatter: Map<String, Value>,
    /// Keyed by the path relative to the skill's root, so ordered by URI.
    files: BTreeMap<String, SkillFile>,
    total_size: u64,
}

/// One file of a skill, with the digest and size of the bytes served.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillFile {
    path: String,
    uri: String,
    mime_type: &'static str,
    digest: String,
    text: Arc<str>,
}

impl Skill {
    /// Build a skill from its files: `(path relative to the skill's root,
    /// content)` pairs, which must include `SKILL.md`.
    ///
    /// `path` is the skill path, `[prefix/]name` (see [`Skill`]). Checks:
    ///
    /// - every name segment: lowercase letters, digits and single hyphens,
    ///   up to 64 characters, not starting or ending with a hyphen; prefix
    ///   segments may also use `.` and `_`;
    /// - file paths are relative, `/`-separated, without `.` or `..` segments
    ///   or hidden (`.`-prefixed) names, and use only ASCII letters, digits,
    ///   `-`, `_`, `.` and `~`, so URIs never need percent-encoding;
    /// - files are text: UTF-8 without control characters other than tab,
    ///   line feed and carriage return;
    /// - `SKILL.md` starts with YAML frontmatter that has a valid `name` equal
    ///   to the directory name and a non-empty `description` of at most 1024
    ///   characters; `compatibility`, `license`, `allowed-tools` and
    ///   `metadata` have the Agent Skills types when present, and any other
    ///   field is kept as written;
    /// - at most [`MAX_FILES`] files and [`MAX_TOTAL_BYTES`] bytes.
    pub fn from_files<I, P, C>(path: &str, files: I) -> Result<Self, SkillError>
    where
        I: IntoIterator<Item = (P, C)>,
        P: Into<String>,
        C: Into<Vec<u8>>,
    {
        let name = check_skill_path(path).map_err(|reason| SkillError::InvalidPath {
            path: clip(path),
            reason,
        })?;
        let skill = || path.to_string();

        let mut map: BTreeMap<String, SkillFile> = BTreeMap::new();
        let mut total_size: u64 = 0;
        for (file_path, content) in files {
            let file_path: String = file_path.into();
            check_file_path(&file_path).map_err(|reason| SkillError::InvalidFilePath {
                skill: skill(),
                path: clip(&file_path),
                reason,
            })?;
            if map.len() == MAX_FILES {
                return Err(SkillError::TooManyFiles { skill: skill() });
            }
            let text = String::from_utf8(content.into()).map_err(|_| SkillError::NotText {
                skill: skill(),
                path: file_path.clone(),
                reason: "not valid UTF-8".to_string(),
            })?;
            check_text(&text).map_err(|reason| SkillError::NotText {
                skill: skill(),
                path: file_path.clone(),
                reason,
            })?;
            total_size += text.len() as u64;
            if total_size > MAX_TOTAL_BYTES {
                return Err(SkillError::TooLarge { skill: skill() });
            }
            if map.contains_key(&file_path) {
                return Err(SkillError::DuplicateFile {
                    skill: skill(),
                    path: file_path,
                });
            }
            let file = SkillFile::new(path, &file_path, text);
            map.insert(file_path, file);
        }

        // A path can't be a file and the parent directory of another file.
        for file_path in map.keys() {
            for (i, _) in file_path.match_indices('/') {
                if map.contains_key(&file_path[..i]) {
                    return Err(SkillError::FileDirectoryConflict {
                        skill: skill(),
                        path: file_path[..i].to_string(),
                    });
                }
            }
        }

        let skill_md = map
            .get(SKILL_MD)
            .ok_or_else(|| SkillError::MissingSkillMd { skill: skill() })?;
        let invalid = |reason: String| SkillError::InvalidFrontmatter {
            skill: skill(),
            reason,
        };
        let frontmatter = parse_frontmatter(skill_md.text()).map_err(invalid)?;
        check_frontmatter(&frontmatter).map_err(invalid)?;
        let fm_name = frontmatter["name"].as_str().unwrap_or_default();
        if fm_name != name {
            return Err(SkillError::NameMismatch {
                skill: skill(),
                name: fm_name.to_string(),
                directory: name.to_string(),
            });
        }

        Ok(Skill {
            uri: format!("{URI_PREFIX}{path}/{SKILL_MD}"),
            path: path.to_string(),
            frontmatter,
            files: map,
            total_size,
        })
    }

    /// The skill path, `[prefix/]name`.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The frontmatter `name`, which is also the final segment of the path.
    pub fn name(&self) -> &str {
        self.frontmatter["name"].as_str().unwrap_or_default()
    }

    /// The frontmatter `description`.
    pub fn description(&self) -> &str {
        self.frontmatter["description"].as_str().unwrap_or_default()
    }

    /// The URI of the skill's `SKILL.md`, `skill://<path>/SKILL.md`.
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// The `skill://<path>` URI of the skill's root directory.
    pub fn root_uri(&self) -> &str {
        &self.uri[..self.uri.len() - SKILL_MD.len() - 1]
    }

    /// The `SKILL.md` frontmatter as JSON, every field as written.
    pub fn frontmatter(&self) -> &Map<String, Value> {
        &self.frontmatter
    }

    /// The skill's files, ordered by URI.
    pub fn files(&self) -> impl Iterator<Item = &SkillFile> {
        self.files.values()
    }

    /// A file by its path relative to the skill's root.
    pub fn file(&self, path: &str) -> Option<&SkillFile> {
        self.files.get(path)
    }

    /// Total size of the skill's files, in bytes.
    pub fn total_size(&self) -> u64 {
        self.total_size
    }

    /// The skill's entry, as `skills/list` and `skills/get` return it: `uri`,
    /// `frontmatter`, and `resources`, the manifest of every file with its
    /// `sha256:` digest and size.
    pub fn entry(&self) -> Value {
        let resources: Vec<Value> = self
            .files()
            .map(|f| json!({ "uri": f.uri, "digest": f.digest, "size": f.size() }))
            .collect();
        json!({
            "uri": self.uri,
            "frontmatter": self.frontmatter,
            "resources": resources,
        })
    }

    /// The `SKILL.md` resource, as `resources/list` shows it: named and
    /// described from the frontmatter.
    pub fn resource(&self) -> Value {
        let size = self.files.get(SKILL_MD).map_or(0, SkillFile::size);
        json!({
            "uri": self.uri,
            "name": self.name(),
            "description": self.description(),
            "mimeType": "text/markdown",
            "size": size,
        })
    }
}

impl SkillFile {
    fn new(skill_path: &str, path: &str, text: String) -> Self {
        SkillFile {
            uri: format!("{URI_PREFIX}{skill_path}/{path}"),
            path: path.to_string(),
            mime_type: mime_type_of(path),
            digest: digest_of(text.as_bytes()),
            text: text.into(),
        }
    }

    /// The path relative to the skill's root.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The file's name: the last segment of its path.
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    /// The resource URI, `skill://<skill-path>/<path>`.
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// The `mimeType` it's served with, from the file extension.
    pub fn mime_type(&self) -> &'static str {
        self.mime_type
    }

    /// `sha256:` and the lowercase hex SHA-256 of [`bytes`](Self::bytes).
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// Size in bytes.
    pub fn size(&self) -> u64 {
        self.text.len() as u64
    }

    /// The content, exactly as served.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The content's bytes, which the digest and size cover.
    pub fn bytes(&self) -> &[u8] {
        self.text.as_bytes()
    }
}

/// `sha256:` followed by the lowercase hex SHA-256 of `bytes`.
pub(crate) fn digest_of(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(7 + 64);
    out.push_str("sha256:");
    for byte in Sha256::digest(bytes).iter() {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// `mimeType` by extension. Every skill file is text, so anything unknown is
/// `text/plain`.
fn mime_type_of(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let extension = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase());
    match extension.as_deref() {
        Some("md" | "markdown") => "text/markdown",
        Some("json") => "application/json",
        Some("yaml" | "yml") => "application/yaml",
        Some("toml") => "application/toml",
        Some("xml") => "application/xml",
        Some("csv") => "text/csv",
        Some("html" | "htm") => "text/html",
        Some("sh") => "application/x-sh",
        Some("py") => "text/x-python",
        Some("js" | "mjs") => "text/javascript",
        _ => "text/plain",
    }
}

/// Check a skill path and return its final segment, the skill's name.
pub(crate) fn check_skill_path(path: &str) -> Result<&str, String> {
    if path.is_empty() {
        return Err("empty".to_string());
    }
    if path.len() > MAX_PATH_BYTES {
        return Err(format!("longer than {MAX_PATH_BYTES} bytes"));
    }
    let mut segments: Vec<&str> = path.split('/').collect();
    let name = segments.pop().unwrap_or_default();
    for segment in segments {
        if segment.is_empty() {
            return Err("empty segment (leading, trailing or double '/')".to_string());
        }
        if segment.starts_with('.') {
            return Err(format!("prefix segment '{segment}' starts with '.'"));
        }
        if !segment
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_'))
        {
            return Err(format!(
                "prefix segment '{segment}' may only contain lowercase letters, digits, '-', '.' and '_'"
            ));
        }
    }
    check_name(name)?;
    Ok(name)
}

/// The Agent Skills `name` rules.
pub(crate) fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("the skill name is empty".to_string());
    }
    if name.len() > MAX_NAME_CHARS {
        return Err(format!(
            "the skill name '{}' is longer than {MAX_NAME_CHARS} characters",
            clip(name)
        ));
    }
    if !name
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
    {
        return Err(format!(
            "the skill name '{name}' may only contain lowercase letters, digits and hyphens"
        ));
    }
    if name.starts_with('-') || name.ends_with('-') {
        return Err(format!(
            "the skill name '{name}' must not start or end with a hyphen"
        ));
    }
    if name.contains("--") {
        return Err(format!(
            "the skill name '{name}' must not contain consecutive hyphens"
        ));
    }
    Ok(())
}

/// Check a file path relative to the skill's root.
pub(crate) fn check_file_path(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("empty".to_string());
    }
    if path.len() > MAX_PATH_BYTES {
        return Err(format!("longer than {MAX_PATH_BYTES} bytes"));
    }
    if path.starts_with('/') {
        return Err("absolute paths are not allowed".to_string());
    }
    if path.contains('\\') {
        return Err("use '/' as the separator".to_string());
    }
    for segment in path.split('/') {
        match segment {
            "" => return Err("empty segment (trailing or double '/')".to_string()),
            "." | ".." => return Err("'.' and '..' segments are not allowed".to_string()),
            s if s.starts_with('.') => {
                return Err("hidden names (starting with '.') are not allowed".to_string())
            }
            s if !s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~')) =>
            {
                return Err(
                    "names may only contain ASCII letters, digits, '-', '_', '.' and '~'"
                        .to_string(),
                )
            }
            _ => {}
        }
    }
    Ok(())
}

/// Text means no control characters other than tab, line feed and carriage
/// return (UTF-8 is checked by the caller).
fn check_text(text: &str) -> Result<(), String> {
    match text
        .char_indices()
        .find(|(_, c)| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
    {
        Some((at, c)) => Err(format!(
            "control character U+{:04X} at byte {at}",
            u32::from(c)
        )),
        None => Ok(()),
    }
}

/// The YAML frontmatter of a `SKILL.md`, as a JSON object.
///
/// The file must start with a `---` line, and the frontmatter ends at the
/// next `---` line. Booleans follow YAML 1.2 (`yes` stays a string), and
/// merge keys and custom tags are refused, so the JSON matches what a host's
/// YAML 1.2 parser reads from the same bytes.
pub(crate) fn parse_frontmatter(text: &str) -> Result<Map<String, Value>, String> {
    let mut lines = text.split_inclusive('\n');
    let first = lines.next().unwrap_or_default();
    if first.trim_end() != "---" {
        return Err("SKILL.md must start with a '---' line that opens the YAML frontmatter".into());
    }
    let start = first.len();
    let mut end = start;
    for line in lines {
        if line.trim_end() == "---" {
            return parse_yaml_mapping(&text[start..end]);
        }
        end += line.len();
    }
    Err("the frontmatter has no closing '---' line".into())
}

fn parse_yaml_mapping(yaml: &str) -> Result<Map<String, Value>, String> {
    let mut options = serde_saphyr::Options::default();
    options.strict_booleans = true;
    options.merge_keys = serde_saphyr::MergeKeyPolicy::Error;
    options.duplicate_keys = serde_saphyr::DuplicateKeyPolicy::Error;
    options.reject_unsupported_tags = true;
    options.with_snippet = false;
    if yaml.trim().is_empty() {
        return Err("the frontmatter is empty".into());
    }
    // The frontmatter starts on the file's second line: a leading empty line
    // makes the parser's line numbers match the file's.
    let value: Value = serde_saphyr::from_str_with_options(&format!("\n{yaml}"), options)
        .map_err(|e| format!("invalid YAML: {e}"))?;
    match value {
        Value::Object(map) => Ok(map),
        _ => Err("the frontmatter must be a YAML mapping".into()),
    }
}

/// The Agent Skills rules for the fields it defines. Other fields pass.
fn check_frontmatter(fm: &Map<String, Value>) -> Result<(), String> {
    let string = |field: &str| -> Result<Option<&str>, String> {
        match fm.get(field) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s)),
            Some(_) => Err(format!("'{field}' must be a string")),
        }
    };
    let name = string("name")?.ok_or("missing the required field 'name'")?;
    check_name(name)?;

    let description = string("description")?.ok_or("missing the required field 'description'")?;
    if description.trim().is_empty() {
        return Err("'description' must not be empty".into());
    }
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(format!(
            "'description' is longer than {MAX_DESCRIPTION_CHARS} characters"
        ));
    }
    if let Some(compatibility) = string("compatibility")? {
        let chars = compatibility.chars().count();
        if chars == 0 || chars > MAX_COMPATIBILITY_CHARS {
            return Err(format!(
                "'compatibility' must be 1 to {MAX_COMPATIBILITY_CHARS} characters"
            ));
        }
    }
    string("license")?;
    string("allowed-tools")?;
    match fm.get("metadata") {
        None => {}
        Some(Value::Object(map)) => {
            if let Some((key, _)) = map.iter().find(|(_, v)| !v.is_string()) {
                return Err(format!(
                    "'metadata' values must be strings ('{key}' isn't; quote it)"
                ));
            }
        }
        Some(_) => return Err("'metadata' must be a mapping of strings".into()),
    }
    Ok(())
}

/// At most 200 characters of `s`, for error messages.
pub(crate) fn clip(s: &str) -> String {
    const MAX: usize = 200;
    match s.char_indices().nth(MAX) {
        Some((at, _)) => format!("{}…", &s[..at]),
        None => s.to_string(),
    }
}
