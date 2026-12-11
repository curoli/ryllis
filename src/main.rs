mod check;
mod config;
mod routes;
mod site;

use std::{net::SocketAddr, path::PathBuf};

use anyhow::{Context, Result, bail};
use axum::{
    Router,
    extract::State,
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};
use clap::{Parser, Subcommand, ValueEnum};
use config::Config;
use glob::Pattern;
use site::Site;

#[derive(Parser)]
#[command(about = "Build and preview a multilingual Markdown site")]
struct Args {
    /// Read settings from this file instead of the default configuration file.
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[arg(long, global = true)]
    source: Option<PathBuf>,
    #[arg(long, global = true)]
    default_language: Option<String>,
    #[arg(long, global = true)]
    template: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Write the generated HTML to a new directory.
    Build {
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Preview the site, reloading source files when requested.
    Preview {
        #[arg(long)]
        bind: Option<SocketAddr>,
    },
    /// Report broken internal Markdown links and missing translations.
    Check {
        /// Output format for link, translation and source-revision diagnostics.
        #[arg(long, value_enum, default_value_t = CheckFormat::Text)]
        format: CheckFormat,
    },
    /// Print canonical routes as JSON, or compare them with a previous routes snapshot.
    Routes {
        /// Compare the current site against this saved route manifest.
        #[arg(long)]
        against: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum CheckFormat {
    Text,
    Json,
}

#[derive(Clone)]
struct Source {
    directory: PathBuf,
    default_language: String,
    template: Option<PathBuf>,
    assets: Vec<Pattern>,
    redirects: Vec<routes::Redirect>,
    translation_reviews: Vec<check::TranslationReview>,
}

impl Source {
    fn load(&self) -> Result<Site> {
        Site::load(
            &self.directory,
            &self.default_language,
            self.template.as_deref(),
            &self.assets,
            &self.redirects,
            &self.translation_reviews,
        )
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let config = Config::load(args.config.as_deref())?;
    let source = Source {
        directory: args
            .source
            .or(config.source)
            .unwrap_or_else(|| "content".into()),
        default_language: args
            .default_language
            .or(config.default_language)
            .unwrap_or_else(|| "en".into()),
        template: args.template.or(config.template),
        redirects: config.redirects,
        translation_reviews: config.translation_reviews,
        assets: config
            .assets
            .iter()
            .map(|pattern| {
                Pattern::new(pattern).with_context(|| format!("invalid asset pattern {pattern:?}"))
            })
            .collect::<Result<_>>()?,
    };
    match args.command {
        Command::Build { output } => {
            let output = output
                .or(config.output)
                .unwrap_or_else(|| "target/ryllis-site".into());
            let count = source.load()?.write(&output)?;
            println!("Wrote {count} pages to {}", output.display());
        }
        Command::Preview { bind } => {
            let bind = bind
                .or(config.bind)
                .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 3000)));
            source.load()?;
            let listener = tokio::net::TcpListener::bind(bind)
                .await
                .with_context(|| format!("binding to {bind}"))?;
            println!("Preview at http://{}", listener.local_addr()?);
            let app = Router::new().fallback(get(preview)).with_state(source);
            axum::serve(listener, app).await?;
        }
        Command::Routes { against } => {
            let manifest = source.load()?.manifest();
            let json = if let Some(path) = against {
                serde_json::to_string_pretty(&manifest.diff(&routes::Manifest::read(&path)?))?
            } else {
                serde_json::to_string_pretty(&manifest)?
            };
            println!("{json}");
        }
        Command::Check { format } => {
            let site = source.load()?;
            let diagnostics = site.link_diagnostics();
            let (redirected, broken): (Vec<_>, Vec<_>) = diagnostics
                .iter()
                .partition(|link| link.redirect_to.is_some());
            match format {
                CheckFormat::Text => {
                    for page in site.missing_translations() {
                        eprintln!(
                            "{} is present in {} and missing in {}",
                            page.path.display(),
                            page.present.join(", "),
                            page.missing.join(", "),
                        );
                    }
                    for review in &site.stale_translations {
                        eprintln!(
                            "{} ({}) needs translation review after the source changed",
                            review.page, review.language
                        );
                    }
                    for link in &diagnostics {
                        link.print();
                    }
                }
                CheckFormat::Json => {
                    let report = serde_json::json!({
                        "schema": 1,
                        "broken_links": broken,
                        "redirected_links": redirected,
                        "missing_translations": site.missing_translations(),
                        "stale_translations": site.stale_translations,
                        "source_revisions": site.source_revisions,
                    });
                    println!("{}", serde_json::to_string_pretty(&report)?);
                }
            }
            if !broken.is_empty() {
                bail!("{} broken internal link(s)", broken.len());
            }
            if matches!(format, CheckFormat::Text) {
                println!("All internal page links resolve.");
            }
        }
    }
    Ok(())
}

async fn preview(State(source): State<Source>, uri: Uri) -> Response {
    let response = tokio::task::spawn_blocking(move || -> Result<Response> {
        let site = source.load()?;
        if let Some(to) = site.redirect(uri.path()) {
            let location = match uri.query() {
                Some(query) => format!("{to}?{query}"),
                None => to.to_owned(),
            };
            let location = header::HeaderValue::try_from(location)?;
            return Ok((
                StatusCode::MOVED_PERMANENTLY,
                [(header::LOCATION, location)],
            )
                .into_response());
        }
        Ok(match site.preview(uri.path())? {
            Some((mime, bytes)) => ([(header::CONTENT_TYPE, mime)], bytes).into_response(),
            None => (StatusCode::NOT_FOUND, "Page not found").into_response(),
        })
    })
    .await
    .context("loading preview source")
    .and_then(|result| result);
    match response {
        Ok(response) => response,
        Err(error) => {
            eprintln!("{error:#}");
            (StatusCode::INTERNAL_SERVER_ERROR, "Could not load the site").into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[tokio::test]
    async fn preview_sends_301_to_real_target_and_keeps_query() {
        let directory = tempfile::tempdir().unwrap();
        fs::create_dir(directory.path().join("en")).unwrap();
        fs::write(directory.path().join("en/index.md"), "# Home").unwrap();
        let source = Source {
            directory: directory.path().into(),
            default_language: "en".into(),
            template: None,
            assets: vec![],
            redirects: vec![routes::Redirect {
                from: "old.html".into(),
                to: "new.html".into(),
            }],
            translation_reviews: vec![],
        };
        fs::write(directory.path().join("en/new.md"), "# New").unwrap();
        let response = preview(
            State(source.clone()),
            "/en/old.html?a=x%20y".parse().unwrap(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::MOVED_PERMANENTLY);
        assert_eq!(response.headers()[header::LOCATION], "/en/new.html?a=x%20y");
        let target = preview(State(source), "/en/new.html?a=x%20y".parse().unwrap()).await;
        assert_eq!(target.status(), StatusCode::OK);
    }
}
