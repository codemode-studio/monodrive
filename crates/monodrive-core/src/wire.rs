//! Core's types as the Blood desktop reads them, where serde's own JSON
//! doesn't fit.

use crate::overview::Measured;
use serde::Serialize;
use serde::ser::{SerializeStruct, Serializer};
use std::path::{Path, PathBuf};

/// A path as it shows. serde refuses one that isn't UTF-8, and one odd name
/// would fail the whole reply.
pub(crate) fn path<S: Serializer>(path: &Path, to: S) -> Result<S::Ok, S::Error> {
    to.serialize_str(&path.to_string_lossy())
}

pub(crate) fn some_path<S: Serializer>(path: &Option<PathBuf>, to: S) -> Result<S::Ok, S::Error> {
    path.as_ref()
        .map(|path| path.to_string_lossy())
        .serialize(to)
}

pub(crate) fn paths<S: Serializer>(paths: &[PathBuf], to: S) -> Result<S::Ok, S::Error> {
    to.collect_seq(paths.iter().map(|path| path.to_string_lossy()))
}

pub(crate) fn measured_paths<S: Serializer>(
    folders: &[(PathBuf, Measured)],
    to: S,
) -> Result<S::Ok, S::Error> {
    to.collect_seq(
        folders
            .iter()
            .map(|(path, size)| (path.to_string_lossy(), size)),
    )
}

/// The value of a variant that doesn't name it. Blood's derived JSON writes
/// `{"Name":{"0":value}}` where serde writes `{"Name":value}`.
pub(crate) fn unnamed<T: Serialize, S: Serializer>(value: &T, to: S) -> Result<S::Ok, S::Error> {
    let mut fields = to.serialize_struct("", 1)?;
    fields.serialize_field("0", value)?;
    fields.end()
}

pub(crate) fn display<T: std::fmt::Display, S: Serializer>(
    value: &T,
    to: S,
) -> Result<S::Ok, S::Error> {
    to.serialize_str(&value.to_string())
}

/// `path` for a variant that doesn't name it.
pub(crate) fn unnamed_path<S: Serializer>(value: &Path, to: S) -> Result<S::Ok, S::Error> {
    unnamed(&value.to_string_lossy(), to)
}
