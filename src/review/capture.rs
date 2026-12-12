use super::{Language, OwnedDocument};
use crate::authority::{
    CompiledAuthority, ReviewRejection, normalize_relative_path,
};
use crate::model::{DocumentSet, ReviewInput, ReviewMetrics, ReviewedScope};
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::fs;
use std::path::Path;
use walkdir::WalkDir;

/// 已通过路径和语言检查的源码条目
struct AdmittedSource {
    path: String,
    language: Language,
}

type CaptureResult = Result<
    (ReviewedScope, Vec<OwnedDocument>, ReviewMetrics),
    ReviewRejection,
>;

/// 捕获源码并按规范路径排序
pub(super) fn capture(
    authority: &CompiledAuthority,
    input: ReviewInput<'_>,
) -> CaptureResult {
    match input {
        ReviewInput::Documents(set) => capture_documents(authority, set),
        ReviewInput::Workspace(root) => capture_workspace(authority, root),
    }
}

/// 核验文档身份后按规范路径复制源码
fn capture_documents(
    authority: &CompiledAuthority,
    set: DocumentSet<'_>,
) -> CaptureResult {
    if set.revision.is_empty() {
        return Err(ReviewRejection::new(
            "request.revision",
            "document revision must not be empty",
        ));
    }
    let mut sources = BTreeMap::new();
    for document in set.documents {
        let Some(admitted) =
            source_admission(authority, document.relative_path)?
        else {
            return Err(ReviewRejection::new(
                "request.language",
                format!(
                    "document language is not governed: {}",
                    document.relative_path
                ),
            ));
        };
        match sources.entry(admitted.path) {
            Entry::Vacant(entry) => {
                entry.insert((document.bytes, admitted.language));
            }
            Entry::Occupied(entry) => {
                return Err(ReviewRejection::new(
                    "request.path",
                    format!("duplicate document path {}", entry.key()),
                ));
            }
        }
    }
    let files = sources.keys().cloned().collect();
    let documents = sources
        .into_iter()
        .map(|(path, (bytes, language))| OwnedDocument {
            path,
            bytes: bytes.to_vec(),
            language,
            capture_error: None,
        })
        .collect();
    Ok((
        ReviewedScope::Documents {
            revision: set.revision.to_owned(),
            files,
        },
        documents,
        ReviewMetrics {
            files_read: set.documents.len() as u64,
            ..ReviewMetrics::default()
        },
    ))
}

/// 规范化源码路径并确定语言
fn source_admission(
    authority: &CompiledAuthority,
    raw_path: &str,
) -> Result<Option<AdmittedSource>, ReviewRejection> {
    let path = normalize_relative_path(raw_path)?;
    let Some(extension) = Path::new(&path)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
    else {
        return Ok(None);
    };
    let Some(language) = authority.source_profile(extension, &path)? else {
        return Ok(None);
    };
    Ok(Some(AdmittedSource { path, language }))
}

/// 核验工作区路径并读取受管文件
fn capture_workspace(
    authority: &CompiledAuthority,
    root: &Path,
) -> CaptureResult {
    let canonical = root.canonicalize().map_err(|error| {
        ReviewRejection::new(
            "request.workspace",
            format!("cannot open workspace {}: {error}", root.display()),
        )
    })?;
    let scope_root = canonical.to_str().ok_or_else(|| {
        ReviewRejection::new(
            "request.workspace",
            "canonical workspace path is not valid Unicode",
        )
    })?;
    let mut sources = BTreeMap::new();
    for entry in WalkDir::new(&canonical)
        .follow_links(false)
        .sort_by_file_name()
    {
        let entry = entry.map_err(|error| {
            ReviewRejection::new("request.workspace", error.to_string())
        })?;
        if !entry.file_type().is_file() {
            continue;
        }
        let relative =
            entry.path().strip_prefix(&canonical).map_err(|_| {
                ReviewRejection::new(
                    "request.path",
                    "source file escaped workspace",
                )
            })?;
        let relative = relative.to_str().ok_or_else(|| {
            ReviewRejection::new(
                "request.path",
                "workspace source path is not valid Unicode",
            )
        })?;
        let Some(admitted) = source_admission(authority, relative)? else {
            continue;
        };
        let source = (entry.into_path(), admitted.language);
        if sources.insert(admitted.path, source).is_some() {
            return Err(ReviewRejection::new(
                "request.path",
                "distinct source paths collide after normalization",
            ));
        }
    }
    let mut documents = Vec::with_capacity(sources.len());
    for (path, (source_path, language)) in sources {
        let (bytes, capture_error) = match fs::read(source_path) {
            Ok(bytes) => (bytes, None),
            Err(error) => (
                Vec::new(),
                Some(format!("cannot read admitted source {path}: {error}")),
            ),
        };
        documents.push(OwnedDocument {
            path,
            bytes,
            language,
            capture_error,
        });
    }
    let files = documents.iter().map(|item| item.path.clone()).collect();
    let files_read = documents
        .iter()
        .filter(|document| document.capture_error.is_none())
        .count() as u64;
    Ok((
        ReviewedScope::Workspace {
            root: scope_root.replace('\\', "/"),
            files,
        },
        documents,
        ReviewMetrics {
            files_read,
            ..ReviewMetrics::default()
        },
    ))
}
