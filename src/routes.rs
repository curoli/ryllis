use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};

use crate::site::normalize_url_path;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Redirect {
    pub from: String,
    pub to: String,
}

pub fn redirects(
    rules: &[Redirect],
    languages: &BTreeSet<String>,
    real_pages: &BTreeSet<String>,
    occupied: impl Fn(&str) -> bool,
) -> Result<BTreeMap<String, String>> {
    let mut result = BTreeMap::new();
    for rule in rules {
        let absolute = rule.from.starts_with('/');
        ensure!(
            absolute == rule.to.starts_with('/'),
            "redirect {:?} → {:?} must use two absolute or two language-relative paths",
            rule.from,
            rule.to
        );
        let from = route_path(&rule.from, absolute)?;
        let to = route_path(&rule.to, absolute)?;
        let pairs = if absolute {
            vec![(from, to)]
        } else {
            languages
                .iter()
                .map(|language| (format!("/{language}/{from}"), format!("/{language}/{to}")))
                .collect()
        };
        for (from, to) in pairs {
            ensure!(
                !occupied(&from),
                "redirect source {from} conflicts with an existing page or asset"
            );
            ensure!(
                result.insert(from.clone(), to).is_none(),
                "duplicate redirect source {from}"
            );
        }
    }
    for (from, to) in &result {
        ensure!(
            !result.contains_key(to),
            "redirect {from} → {to} points to another redirect (chains and loops are not allowed)"
        );
        ensure!(
            real_pages.contains(to),
            "redirect {from} → {to} must target a real, canonical page, not a missing page or translation placeholder"
        );
    }
    Ok(result)
}

fn route_path(input: &str, absolute: bool) -> Result<String> {
    let trimmed = if absolute { &input[1..] } else { input };
    ensure!(
        !trimmed.is_empty() && !trimmed.starts_with('/') && !trimmed.contains("//"),
        "invalid redirect path {input:?}"
    );
    for segment in trimmed.trim_end_matches('/').split('/') {
        let decoded = percent_decode_str(segment).decode_utf8()?;
        ensure!(
            decoded != "."
                && decoded != ".."
                && !decoded
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '/' | '\\' | '?' | '#')),
            "invalid redirect path {input:?}"
        );
    }
    normalize_url_path(input).with_context(|| format!("invalid redirect path {input:?}"))
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Route {
    Page,
    Placeholder,
    Asset,
    Redirect { to: String },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    schema: u32,
    routes: BTreeMap<String, Route>,
}

impl Manifest {
    pub fn new(routes: BTreeMap<String, Route>) -> Self {
        Self { schema: 1, routes }
    }

    pub fn read(path: &Path) -> Result<Self> {
        let bytes =
            fs::read(path).with_context(|| format!("reading manifest {}", path.display()))?;
        let manifest: Self = serde_json::from_slice(&bytes)
            .with_context(|| format!("parsing manifest {}", path.display()))?;
        ensure!(
            manifest.schema == 1,
            "unsupported route manifest schema {}",
            manifest.schema
        );
        Ok(manifest)
    }

    pub fn diff(&self, before: &Self) -> Diff {
        let mut diff = Diff::default();
        for (path, previous) in &before.routes {
            match self.routes.get(path) {
                None => diff.removed.push(path.clone()),
                Some(Route::Redirect { to })
                    if matches!(previous, Route::Page | Route::Placeholder | Route::Asset) =>
                {
                    diff.redirected.insert(path.clone(), to.clone());
                }
                Some(current) if previous != current => {
                    diff.changed.insert(
                        path.clone(),
                        Change {
                            before: previous.clone(),
                            after: current.clone(),
                        },
                    );
                }
                _ => {}
            }
        }
        diff.added.extend(
            self.routes
                .keys()
                .filter(|path| !before.routes.contains_key(*path))
                .cloned(),
        );
        diff
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Diff {
    added: Vec<String>,
    removed: Vec<String>,
    redirected: BTreeMap<String, String>,
    changed: BTreeMap<String, Change>,
}

#[derive(Debug, Serialize)]
struct Change {
    before: Route,
    after: Route,
}
