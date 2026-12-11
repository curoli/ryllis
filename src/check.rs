use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use anyhow::{Result, ensure};
use serde::Serialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranslationReview {
    pub page: String,
    pub language: String,
    pub reviewed_against: String,
}

use serde::Deserialize;

#[derive(Debug, Serialize)]
pub struct StaleTranslation {
    pub page: String,
    pub language: String,
    pub reviewed_against: String,
    pub current_revision: String,
}

pub fn stale_translations(
    reviews: &[TranslationReview],
    default_language: &str,
    revisions: &BTreeMap<String, String>,
    translation_exists: impl Fn(&Path, &str) -> bool,
) -> Result<Vec<StaleTranslation>> {
    let mut keys = BTreeSet::new();
    let mut stale = Vec::new();
    for review in reviews {
        ensure!(
            review.language != default_language
                && translation_exists(Path::new(&review.page), &review.language),
            "translation review for {} ({}) must name an existing non-default translation",
            review.page,
            review.language
        );
        ensure!(
            keys.insert((&review.page, &review.language)),
            "duplicate translation review for {} ({})",
            review.page,
            review.language
        );
        let valid_hash = review
            .reviewed_against
            .strip_prefix("sha256:")
            .is_some_and(|s| {
                s.len() == 64
                    && s.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            });
        ensure!(
            valid_hash,
            "invalid reviewed_against SHA-256 for {} ({})",
            review.page,
            review.language
        );
        let Some(current) = revisions.get(&review.page) else {
            anyhow::bail!(
                "translation review for {} ({}) has no default-language source",
                review.page,
                review.language
            );
        };
        if *current != review.reviewed_against {
            stale.push(StaleTranslation {
                page: review.page.clone(),
                language: review.language.clone(),
                reviewed_against: review.reviewed_against.clone(),
                current_revision: current.clone(),
            });
        }
    }
    stale.sort_by(|a, b| (&a.page, &a.language).cmp(&(&b.page, &b.language)));
    Ok(stale)
}

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct LinkDiagnostic {
    pub page: String,
    pub link: String,
    pub source: String,
    pub line: Option<usize>,
    /// For an internal link to an old URL, its new canonical destination.
    pub redirect_to: Option<String>,
}

impl LinkDiagnostic {
    pub fn print(&self) {
        let line = self.line.map(|line| format!(":{line}")).unwrap_or_default();
        let recommendation = self
            .redirect_to
            .as_ref()
            .map(|to| format!("; link directly to {to}"))
            .unwrap_or_default();
        eprintln!(
            "{} → {} ({}{}{recommendation})",
            self.page, self.link, self.source, line
        );
    }
}
