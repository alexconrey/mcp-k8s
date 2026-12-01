//! Agent Skills over MCP: the Skills extension (`io.modelcontextprotocol/skills`).
//!
//! A skill is a directory of text files with a `SKILL.md` at its root, in the
//! [Agent Skills format](https://agentskills.io/specification). The
//! [extension](https://modelcontextprotocol.io/extensions/skills/overview)
//! serves each file as a resource at `skill://<skill-path>/<file-path>` and
//! adds three methods:
//!
//! - `skills/list`: every skill's entry, paginated. An entry is the URI of the
//!   skill's `SKILL.md`, its complete frontmatter, and a manifest of its files
//!   with SHA-256 digests and sizes, computed from the exact bytes served;
//! - `skills/get`: one skill's entry, by the URI of its `SKILL.md`;
//! - `resources/directory/read`: the direct children of a directory.
//!
//! Files are read with the standard `resources/read`.
//!
//! [`SkillRegistry`] holds the skills a server serves and answers those
//! requests with pure functions (no I/O, no global state), so any JSON-RPC
//! dispatcher can route to it. The skills in this crate's top-level `skills/`
//! directory are embedded at build time ([`SkillRegistry::bundled`],
//! [`SkillRegistry::add_bundled`]); embedders add their own from in-memory
//! files ([`Skill::from_files`]).
//!
//! ```
//! use mcp_k8s::skills::{Skill, SkillRegistry};
//!
//! let mut registry = SkillRegistry::new();
//! registry.add_bundled("safe-rollout")?;
//! registry.add(Skill::from_files(
//!     "release-notes",
//!     [(
//!         "SKILL.md",
//!         "---\nname: release-notes\ndescription: Write release notes. Use when tagging a release.\n---\n\n# Release notes\n",
//!     )],
//! )?)?;
//!
//! let page = registry.list_skills(&serde_json::json!({}))?;
//! assert_eq!(page["skills"].as_array().unwrap().len(), 2);
//! assert_eq!(page["skills"][0]["uri"], "skill://release-notes/SKILL.md");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! The extension is defined for protocol revision 2026-07-28. A server
//! serves it as an [`Extension`](crate::mcp::Extension) (`SkillRegistry`
//! implements it; the `mcp-k8s` binary does this), or by hand: declare it in
//! `server/discover` ([`SkillRegistry::declare_capability`]), route the
//! methods to [`SkillRegistry::handle`], and map a [`RequestError`] to a
//! JSON-RPC error with [`RequestError::code`].
//!
//! Every skill is validated when it's built: frontmatter `name` and
//! `description`, the name equal to the directory name, safe relative file
//! paths, text files only, and the spec's limits of [`MAX_FILES`] files and
//! [`MAX_TOTAL_BYTES`] bytes per skill. [`lint`] has the stricter checks CI
//! runs on the bundled skills, for embedders to run on theirs.

mod bundled;
pub mod lint;
mod registry;
mod skill;

pub use bundled::bundled_names;
pub use registry::{CacheScope, SkillRegistry};
pub use skill::{Skill, SkillFile};

/// The extension identifier: the key under `capabilities.extensions`.
pub const EXTENSION_ID: &str = "io.modelcontextprotocol/skills";
/// The URI scheme and separator every skill resource starts with.
pub const URI_PREFIX: &str = "skill://";
/// The file at the root of every skill.
pub const SKILL_MD: &str = "SKILL.md";
/// The `mimeType` of directory resources.
pub const DIRECTORY_MIME_TYPE: &str = "inode/directory";
/// The spec's limit on files per skill.
pub const MAX_FILES: usize = 512;
/// The spec's limit on the total size of a skill's files, in bytes (16 MiB).
pub const MAX_TOTAL_BYTES: u64 = 16 * 1024 * 1024;

/// `skills/list`: every skill's entry, paginated.
pub const LIST_METHOD: &str = "skills/list";
/// `skills/get`: one skill's entry.
pub const GET_METHOD: &str = "skills/get";
/// `resources/directory/read`: the direct children of a directory resource.
pub const DIRECTORY_READ_METHOD: &str = "resources/directory/read";
/// `resources/read`, which [`SkillRegistry::handle`] answers for `skill://` URIs.
pub const READ_METHOD: &str = "resources/read";

/// Why a skill can't be built or registered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SkillError {
    /// The skill path (`[prefix/]name`) is malformed.
    #[error("invalid skill path '{path}': {reason}")]
    InvalidPath { path: String, reason: String },
    /// A file path is absolute, escapes the skill, or has unsupported characters.
    #[error("skill '{skill}': invalid file path '{path}': {reason}")]
    InvalidFilePath {
        skill: String,
        path: String,
        reason: String,
    },
    /// A file isn't text: not UTF-8, or it has control characters.
    #[error("skill '{skill}': '{path}' is not a text file: {reason}")]
    NotText {
        skill: String,
        path: String,
        reason: String,
    },
    /// The same file path was given twice.
    #[error("skill '{skill}': '{path}' is listed twice")]
    DuplicateFile { skill: String, path: String },
    /// A path is used both as a file and as a directory.
    #[error("skill '{skill}': '{path}' is both a file and a directory")]
    FileDirectoryConflict { skill: String, path: String },
    /// There's no `SKILL.md` at the skill's root.
    #[error("skill '{skill}': no SKILL.md at the skill's root")]
    MissingSkillMd { skill: String },
    /// The `SKILL.md` frontmatter is missing, isn't valid YAML, or breaks the
    /// Agent Skills rules.
    #[error("skill '{skill}': invalid SKILL.md frontmatter: {reason}")]
    InvalidFrontmatter { skill: String, reason: String },
    /// The frontmatter `name` differs from the skill's directory name.
    #[error(
        "skill '{skill}': the frontmatter name '{name}' must equal the directory name '{directory}'"
    )]
    NameMismatch {
        skill: String,
        name: String,
        directory: String,
    },
    /// More files than [`MAX_FILES`].
    #[error("skill '{skill}': more than {MAX_FILES} files")]
    TooManyFiles { skill: String },
    /// More bytes than [`MAX_TOTAL_BYTES`].
    #[error("skill '{skill}': more than {MAX_TOTAL_BYTES} bytes")]
    TooLarge { skill: String },
    /// A skill is already registered at this path.
    #[error("a skill is already registered at '{0}'")]
    AlreadyRegistered(String),
    /// One skill's directory would contain the other's.
    #[error("skill '{path}' would nest with the registered skill '{other}'")]
    Overlaps { path: String, other: String },
    /// [`SkillRegistry::add_bundled`] was given a name that isn't bundled.
    #[error("no bundled skill is named '{0}'")]
    UnknownBundled(String),
}

/// Why a skills request failed. Every variant is a JSON-RPC `-32602`
/// (invalid params), as the extension specifies; [`code`](Self::code) returns
/// it and `to_string()` gives the message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RequestError {
    /// A parameter is missing or has the wrong type.
    #[error("Invalid params: {0}")]
    InvalidParams(String),
    /// The `cursor` wasn't issued by this server.
    #[error("Invalid cursor")]
    InvalidCursor,
    /// `skills/get` for a URI that isn't the `SKILL.md` of a served skill.
    #[error("No skill is served at {0}")]
    UnknownSkill(String),
    /// `resources/read` or `resources/directory/read` for a URI that isn't served.
    #[error("Resource not found: {0}")]
    ResourceNotFound(String),
    /// `resources/directory/read` for a file.
    #[error("{0} is not a directory resource")]
    NotADirectory(String),
}

impl RequestError {
    /// The JSON-RPC error code: `-32602` (invalid params) for every variant.
    pub fn code(&self) -> i32 {
        -32602
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
