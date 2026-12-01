//! The skills a server serves, and the handlers for the extension's requests.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use futures::future::BoxFuture;
use serde_json::{json, Map, Value};

use crate::mcp::extension::{Extension, ExtensionRequest};
use crate::mcp::protocol::JsonRpcError;
pub use crate::mcp::revision::CacheScope;
use crate::mcp::revision::MethodResult;

use super::bundled::{bundled_names, bundled_skill};
use super::skill::{check_skill_path, clip};
use super::{
    RequestError, Skill, SkillError, DIRECTORY_MIME_TYPE, DIRECTORY_READ_METHOD, EXTENSION_ID,
    GET_METHOD, LIST_METHOD, READ_METHOD, SKILL_MD, URI_PREFIX,
};

/// Default `ttlMs` of results: five minutes.
const DEFAULT_TTL_MS: u64 = 300_000;
/// Default page size of `skills/list` and `resources/directory/read`.
const DEFAULT_PAGE_SIZE: usize = 100;

/// The skills a server serves, and pure handlers for the Skills extension:
/// `skills/list`, `skills/get`, `resources/read` of `skill://` URIs and
/// `resources/directory/read`.
///
/// Skills are keyed by path; one skill's directory can't contain another's.
/// Results carry `resultType: "complete"`, `ttlMs` (default five minutes)
/// and `cacheScope` (default [`CacheScope::Public`], since skills are the same
/// for every caller; use [`CacheScope::Private`] when the skills served depend
/// on who's asking); lists are paginated with opaque cursors, 100 entries per
/// page by default.
///
/// It's an [`Extension`]: add it to an [`Extensions`](crate::mcp::Extensions)
/// list to declare it under `capabilities.extensions`, route its requests,
/// and add its `SKILL.md` resources to `resources/list`.
///
/// The registry is plain data (`Clone`, `Send`, `Sync`, contents shared):
/// to change the skills a running server serves (say, when a plugin is
/// enabled), keep it behind a lock, or build a new one and swap it in.
#[derive(Debug, Clone)]
pub struct SkillRegistry {
    skills: BTreeMap<String, Skill>,
    ttl_ms: u64,
    cache_scope: CacheScope,
    page_size: usize,
}

impl Default for SkillRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl SkillRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        SkillRegistry {
            skills: BTreeMap::new(),
            ttl_ms: DEFAULT_TTL_MS,
            cache_scope: CacheScope::Public,
            page_size: DEFAULT_PAGE_SIZE,
        }
    }

    /// A registry with every skill bundled with this crate (see
    /// [`bundled_names`](super::bundled_names)).
    ///
    /// # Panics
    ///
    /// If a bundled skill is invalid, which the crate's tests rule out.
    pub fn bundled() -> Self {
        let mut registry = Self::new();
        for name in bundled_names() {
            if let Err(e) = registry.add_bundled(name) {
                panic!("bundled skill '{name}' is invalid: {e}");
            }
        }
        registry
    }

    /// Set the `ttlMs` of results: how long a client may treat them as fresh.
    pub fn with_ttl_ms(mut self, ttl_ms: u64) -> Self {
        self.ttl_ms = ttl_ms;
        self
    }

    /// Set the `cacheScope` of results.
    pub fn with_cache_scope(mut self, cache_scope: CacheScope) -> Self {
        self.cache_scope = cache_scope;
        self
    }

    /// Set the page size of `skills/list` and `resources/directory/read`
    /// (at least 1).
    pub fn with_page_size(mut self, page_size: usize) -> Self {
        self.page_size = page_size.max(1);
        self
    }

    /// Serve `skill`. Fails if a skill is already registered at its path, or
    /// if one skill's directory would contain the other's.
    pub fn add(&mut self, skill: Skill) -> Result<(), SkillError> {
        let path = skill.path();
        if self.skills.contains_key(path) {
            return Err(SkillError::AlreadyRegistered(path.to_string()));
        }
        if let Some(other) = self
            .skills
            .keys()
            .find(|other| contains(other, path) || contains(path, other))
        {
            return Err(SkillError::Overlaps {
                path: path.to_string(),
                other: other.clone(),
            });
        }
        self.skills.insert(path.to_string(), skill);
        Ok(())
    }

    /// Serve the bundled skill named `name`.
    pub fn add_bundled(&mut self, name: &str) -> Result<(), SkillError> {
        self.add(bundled_skill(name)?)
    }

    /// Stop serving the skill at `path`, returning it.
    pub fn remove(&mut self, path: &str) -> Option<Skill> {
        self.skills.remove(path)
    }

    /// The skill at `path`.
    pub fn get(&self, path: &str) -> Option<&Skill> {
        self.skills.get(path)
    }

    /// Every skill, ordered by path.
    pub fn skills(&self) -> impl Iterator<Item = &Skill> {
        self.skills.values()
    }

    /// The number of skills.
    pub fn len(&self) -> usize {
        self.skills.len()
    }

    /// Whether there are no skills.
    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
    }

    /// The extension's entry for `capabilities.extensions`:
    /// (`"io.modelcontextprotocol/skills"`, `{"directoryRead": true}`).
    pub fn capability(&self) -> (&'static str, Value) {
        (EXTENSION_ID, json!({ "directoryRead": true }))
    }

    /// Declare the extension in a `capabilities` object (from
    /// `server/discover`), together with the `resources` capability it
    /// depends on. Existing entries are kept.
    pub fn declare_capability(&self, capabilities: &mut Map<String, Value>) {
        if !capabilities.get("resources").is_some_and(Value::is_object) {
            capabilities.insert("resources".into(), json!({}));
        }
        let extensions = capabilities
            .entry("extensions")
            .or_insert_with(|| json!({}));
        if !extensions.is_object() {
            *extensions = json!({});
        }
        let (id, settings) = self.capability();
        if let Some(map) = extensions.as_object_mut() {
            map.insert(id.into(), settings);
        }
    }

    /// Answer a request if it's one of the extension's: `skills/list`,
    /// `skills/get`, `resources/directory/read`, or `resources/read` of a
    /// `skill://` URI. `None` means it isn't, and the caller handles it.
    pub fn handle(&self, method: &str, params: &Value) -> Option<Result<Value, RequestError>> {
        match method {
            LIST_METHOD => Some(self.list_skills(params)),
            GET_METHOD => Some(self.get_skill(params)),
            DIRECTORY_READ_METHOD => Some(self.read_directory(params)),
            READ_METHOD => self.read_resource(params),
            _ => None,
        }
    }

    /// `skills/list`: every skill's entry, ordered by path, a page at a time.
    /// Pass a result's `nextCursor` as `cursor` for the next page.
    pub fn list_skills(&self, params: &Value) -> Result<Value, RequestError> {
        let start = match cursor(params)? {
            Some(after) => {
                check_skill_path(&after).map_err(|_| RequestError::InvalidCursor)?;
                Bound::Excluded(after)
            }
            None => Bound::Unbounded,
        };
        let mut page = self.skills.range((start, Bound::Unbounded));
        let skills: Vec<&Skill> = page.by_ref().take(self.page_size).map(|(_, s)| s).collect();
        let mut result = Map::new();
        result.insert(
            "skills".into(),
            Value::Array(skills.iter().map(|s| s.entry()).collect()),
        );
        if page.next().is_some() {
            if let Some(last) = skills.last() {
                result.insert("nextCursor".into(), encode_cursor(last.path()).into());
            }
        }
        Ok(self.complete(result))
    }

    /// `skills/get`: the entry of the skill whose `SKILL.md` is `params.uri`.
    pub fn get_skill(&self, params: &Value) -> Result<Value, RequestError> {
        let uri = uri_param(params)?;
        let skill = uri
            .strip_prefix(URI_PREFIX)
            .and_then(|rest| rest.strip_suffix(SKILL_MD))
            .and_then(|path| path.strip_suffix('/'))
            .and_then(|path| self.skills.get(path))
            .ok_or_else(|| RequestError::UnknownSkill(clip(uri)))?;
        let mut result = Map::new();
        result.insert("skill".into(), skill.entry());
        Ok(self.complete(result))
    }

    /// `resources/read` for a skill file. `None` when `params.uri` isn't a
    /// `skill://` URI, so the caller can serve its other resources.
    pub fn read_resource(&self, params: &Value) -> Option<Result<Value, RequestError>> {
        let uri = params.get("uri")?.as_str()?;
        let rest = uri.strip_prefix(URI_PREFIX)?;
        let file = self
            .locate(rest)
            .and_then(|(skill, sub)| skill.file(sub))
            .ok_or_else(|| RequestError::ResourceNotFound(clip(uri)));
        Some(file.map(|file| {
            let mut result = Map::new();
            result.insert(
                "contents".into(),
                json!([{ "uri": file.uri(), "mimeType": file.mime_type(), "text": file.text() }]),
            );
            self.complete(result)
        }))
    }

    /// `resources/directory/read`: the direct children of a directory, a page
    /// at a time. Directories are a skill's root (`skill://<path>`), its
    /// subdirectories, and the prefix directories above skills. Children that
    /// are directories have `mimeType` `inode/directory`.
    pub fn read_directory(&self, params: &Value) -> Result<Value, RequestError> {
        let uri = uri_param(params)?;
        let after = cursor(params)?;
        let children = self.children(uri)?;
        let start = match after {
            Some(name) => {
                if name.is_empty() || name.contains('/') {
                    return Err(RequestError::InvalidCursor);
                }
                Bound::Excluded(name)
            }
            None => Bound::Unbounded,
        };
        let mut page = children.range((start, Bound::Unbounded));
        let entries: Vec<(&String, &Value)> = page.by_ref().take(self.page_size).collect();
        let mut result = Map::new();
        result.insert(
            "resources".into(),
            Value::Array(entries.iter().map(|(_, v)| (*v).clone()).collect()),
        );
        if page.next().is_some() {
            if let Some((last, _)) = entries.last() {
                result.insert("nextCursor".into(), encode_cursor(last).into());
            }
        }
        Ok(self.complete(result))
    }

    /// The `SKILL.md` resource of every skill, for `resources/list`.
    pub fn resources(&self) -> Vec<Value> {
        self.skills.values().map(Skill::resource).collect()
    }

    /// The skill whose directory holds `rest` (a `skill://` URI without the
    /// scheme), and the path of `rest` inside it (empty for the root).
    fn locate<'a>(&self, rest: &'a str) -> Option<(&Skill, &'a str)> {
        if let Some(skill) = self.skills.get(rest) {
            return Some((skill, ""));
        }
        rest.match_indices('/').find_map(|(i, _)| {
            self.skills
                .get(&rest[..i])
                .map(|skill| (skill, &rest[i + 1..]))
        })
    }

    /// The children of the directory `uri`, keyed by name.
    fn children(&self, uri: &str) -> Result<BTreeMap<String, Value>, RequestError> {
        let not_found = || RequestError::ResourceNotFound(clip(uri));
        let rest = uri
            .strip_prefix(URI_PREFIX)
            .filter(|rest| !rest.is_empty() && !rest.ends_with('/'))
            .ok_or_else(not_found)?;
        let mut children = BTreeMap::new();

        if let Some((skill, sub)) = self.locate(rest) {
            if skill.file(sub).is_some() {
                return Err(RequestError::NotADirectory(clip(uri)));
            }
            for file in skill.files() {
                let below = if sub.is_empty() {
                    Some(file.path())
                } else {
                    file.path()
                        .strip_prefix(sub)
                        .and_then(|p| p.strip_prefix('/'))
                };
                let Some(below) = below else { continue };
                match below.split_once('/') {
                    Some((dir, _)) => {
                        children
                            .entry(dir.to_string())
                            .or_insert_with(|| directory(uri, dir));
                    }
                    None => {
                        children.insert(
                            below.to_string(),
                            json!({
                                "uri": file.uri(),
                                "name": file.name(),
                                "mimeType": file.mime_type(),
                                "size": file.size(),
                            }),
                        );
                    }
                }
            }
            // A skill's root always has SKILL.md; anything else that's empty
            // isn't a directory of the skill.
            if children.is_empty() {
                return Err(not_found());
            }
            return Ok(children);
        }

        // A prefix directory: the next segment of every skill path below it.
        let prefix = format!("{rest}/");
        let below: BTreeSet<&str> = self
            .skills
            .range::<str, _>((Bound::Included(prefix.as_str()), Bound::Unbounded))
            .map(|(path, _)| path.as_str())
            .take_while(|path| path.starts_with(&prefix))
            .filter_map(|path| path[prefix.len()..].split('/').next())
            .collect();
        if below.is_empty() {
            return Err(not_found());
        }
        for name in below {
            children.insert(name.to_string(), directory(uri, name));
        }
        Ok(children)
    }

    /// Add `resultType`, `ttlMs` and `cacheScope` to a result.
    fn complete(&self, mut result: Map<String, Value>) -> Value {
        result.insert("resultType".into(), "complete".into());
        result.insert("ttlMs".into(), self.ttl_ms.into());
        result.insert("cacheScope".into(), self.cache_scope.as_str().into());
        Value::Object(result)
    }
}

/// The Skills extension as an [`Extension`]: declared as
/// `io.modelcontextprotocol/skills` with `{"directoryRead": true}`, serving
/// [`SkillRegistry::handle`]'s requests and listing the `SKILL.md` resources.
/// A [`RequestError`] becomes a `-32602` error, with `data.uri` when the
/// request named one.
impl Extension for SkillRegistry {
    fn id(&self) -> &str {
        EXTENSION_ID
    }

    fn settings(&self) -> Value {
        self.capability().1
    }

    fn resources(&self) -> Vec<Value> {
        SkillRegistry::resources(self)
    }

    fn handle<'a>(
        &'a self,
        request: ExtensionRequest<'a>,
    ) -> BoxFuture<'a, Option<Result<MethodResult, JsonRpcError>>> {
        let handled = SkillRegistry::handle(self, request.method, request.params).map(|outcome| {
            outcome
                // The result already has resultType, ttlMs and cacheScope.
                .map(MethodResult::new)
                .map_err(|e| {
                    let error = JsonRpcError::new(e.code(), e.to_string());
                    match request.uri() {
                        Some(uri) => error.with_data(json!({ "uri": uri })),
                        None => error,
                    }
                })
        });
        Box::pin(std::future::ready(handled))
    }
}

/// Whether skill path `outer`'s directory contains skill path `inner`'s.
fn contains(outer: &str, inner: &str) -> bool {
    inner.len() > outer.len() && inner.starts_with(outer) && inner.as_bytes()[outer.len()] == b'/'
}

/// A directory child of `parent`.
fn directory(parent: &str, name: &str) -> Value {
    json!({
        "uri": format!("{parent}/{name}"),
        "name": name,
        "mimeType": DIRECTORY_MIME_TYPE,
    })
}

/// The required `uri` parameter.
fn uri_param(params: &Value) -> Result<&str, RequestError> {
    params
        .get("uri")
        .and_then(Value::as_str)
        .ok_or_else(|| RequestError::InvalidParams("'uri' must be a string".into()))
}

/// The decoded `cursor` parameter, if any.
fn cursor(params: &Value) -> Result<Option<String>, RequestError> {
    match params.get("cursor") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(c)) => decode_cursor(c).map(Some),
        Some(_) => Err(RequestError::InvalidParams(
            "'cursor' must be a string".into(),
        )),
    }
}

/// Cursors are the hex encoding of the last key returned: opaque to clients,
/// and stable when skills are added or removed between pages.
fn encode_cursor(key: &str) -> String {
    key.bytes().map(|b| format!("{b:02x}")).collect()
}

fn decode_cursor(cursor: &str) -> Result<String, RequestError> {
    // ASCII hex digits only, so the byte slicing below is on char boundaries.
    if cursor.is_empty()
        || !cursor.len().is_multiple_of(2)
        || cursor.len() > 2048
        || !cursor.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(RequestError::InvalidCursor);
    }
    let bytes = (0..cursor.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&cursor[i..i + 2], 16))
        .collect::<Result<Vec<u8>, _>>()
        .map_err(|_| RequestError::InvalidCursor)?;
    String::from_utf8(bytes).map_err(|_| RequestError::InvalidCursor)
}
