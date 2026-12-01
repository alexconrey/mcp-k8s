//! The skills in the crate's top-level `skills/` directory, embedded by
//! `build.rs`.

use super::{Skill, SkillError};

/// `(path below skills/, bytes)` for every embedded file, sorted by path.
pub(crate) static FILES: &[(&str, &[u8])] =
    include!(concat!(env!("OUT_DIR"), "/bundled_skills.rs"));

/// The names of the skills bundled with this crate: the directories under
/// its top-level `skills/`, in order.
pub fn bundled_names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = FILES
        .iter()
        .filter_map(|(path, _)| path.split_once('/').map(|(dir, _)| dir))
        .collect();
    names.dedup();
    names
}

/// The bundled skill named `name`.
pub(crate) fn bundled_skill(name: &str) -> Result<Skill, SkillError> {
    let files: Vec<(&str, &[u8])> = FILES
        .iter()
        .filter_map(|(path, bytes)| {
            path.strip_prefix(name)
                .and_then(|rest| rest.strip_prefix('/'))
                .map(|rest| (rest, *bytes))
        })
        .collect();
    if files.is_empty() {
        return Err(SkillError::UnknownBundled(name.to_string()));
    }
    Skill::from_files(name, files)
}
