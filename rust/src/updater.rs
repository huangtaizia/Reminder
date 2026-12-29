use crate::model::{UpdateCheckResult, UpdateManifest, WindowsAssets};
use serde::Deserialize;
use std::time::Duration;

pub const BUILTIN_UPDATE_MANIFEST_URL: &str = "";
pub const BUILTIN_GITHUB_REPO: &str = "huangtaizia/Reminder";

pub fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

fn parse_semver(s: &str) -> [u64; 3] {
    // Manifests may carry the tag as-is (`v2.1.0`), like GitHub releases.
    let trimmed = s.trim().trim_start_matches(['v', 'V']);
    let mut parts = [0u64; 3];
    for (i, piece) in trimmed.split('.').take(3).enumerate() {
        let digits: String = piece.chars().take_while(|c| c.is_ascii_digit()).collect();
        parts[i] = digits.parse().unwrap_or(0);
    }
    parts
}

pub fn compare_semver(a: &str, b: &str) -> i32 {
    let pa = parse_semver(a);
    let pb = parse_semver(b);
    for i in 0..3 {
        if pa[i] != pb[i] {
            return if pa[i] > pb[i] { 1 } else { -1 };
        }
    }
    0
}

fn resolve_manifest_url() -> String {
    let builtin = BUILTIN_UPDATE_MANIFEST_URL.trim();
    if !builtin.is_empty() {
        return builtin.to_string();
    }
    std::env::var("REMINDER_UPDATE_MANIFEST_URL")
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn resolve_github_repo() -> String {
    let env_repo = std::env::var("REMINDER_GITHUB_REPO").unwrap_or_default();
    let env_repo = env_repo.trim();
    if !env_repo.is_empty() {
        return env_repo.to_string();
    }
    BUILTIN_GITHUB_REPO.trim().to_string()
}

#[derive(Deserialize)]
struct GhAsset {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    browser_download_url: Option<String>,
}

#[derive(Deserialize)]
struct GhRelease {
    #[serde(default)]
    tag_name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Option<Vec<GhAsset>>,
}

fn parse_release_notes(body: Option<&str>) -> Vec<String> {
    let Some(body) = body else {
        return Vec::new();
    };
    if body.trim().is_empty() {
        return Vec::new();
    }
    body.split('\n')
        .map(|l| l.trim())
        .map(|l| {
            l.trim_start_matches('-')
                .trim_start_matches('*')
                .trim()
                .to_string()
        })
        .filter(|l| !l.is_empty())
        .take(20)
        .collect()
}

fn http_agent() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(25)))
        .build();
    config.into()
}

fn fetch_text(agent: &ureq::Agent, url: &str, headers: &[(&str, &str)]) -> Result<String, String> {
    let mut req = agent.get(url);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let mut res = req.call().map_err(|e| e.to_string())?;
    res.body_mut().read_to_string().map_err(|e| e.to_string())
}

fn fetch_manifest_from_github(agent: &ureq::Agent, repo: &str) -> Result<UpdateManifest, String> {
    let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let body = fetch_text(
        agent,
        &api_url,
        &[
            ("Accept", "application/vnd.github+json"),
            ("User-Agent", "Reminder-App-Updater"),
            ("X-GitHub-Api-Version", "2022-11-28"),
        ],
    )?;
    manifest_from_github_release(&body, repo)
}

/// Builds the manifest from a GitHub `releases/latest` response.
///
/// The portable `.exe` asset is only wired up for the Windows build; on Linux
/// the manifest carries the release page instead (`release_url`), because a
/// Linux package is updated through the package manager or a manual
/// download. `repo` is only used to build that page URL.
fn manifest_from_github_release(body: &str, repo: &str) -> Result<UpdateManifest, String> {
    let release: GhRelease = serde_json::from_str(body).map_err(|e| e.to_string())?;
    let version = release
        .tag_name
        .unwrap_or_default()
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_string();
    if version.is_empty() {
        return Err("GitHub release thiếu tag_name".to_string());
    }
    let assets = release.assets.unwrap_or_default();
    let windows = if cfg!(windows) {
        let lower_name = |a: &GhAsset| a.name.clone().unwrap_or_default().to_ascii_lowercase();
        let exe_asset = assets
            .iter()
            .find(|a| {
                let n = lower_name(a);
                n.starts_with("reminder-") && n.ends_with(".exe")
            })
            .or_else(|| assets.iter().find(|a| lower_name(a).ends_with(".exe")));
        let download_url = exe_asset
            .and_then(|a| a.browser_download_url.clone())
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty());
        download_url.map(|url| WindowsAssets {
            portable_exe: Some(crate::model::PortableExeAsset { url, sha256: None }),
        })
    } else {
        None
    };
    let repo = repo.trim().trim_matches('/').to_string();
    let release_url = (!repo.is_empty()).then(|| format!("https://github.com/{repo}/releases/latest"));

    Ok(UpdateManifest {
        version,
        notes_lines: Some(parse_release_notes(release.body.as_deref())),
        notes: None,
        windows,
        release_url,
    })
}

pub fn check_for_updates() -> UpdateCheckResult {
    let current_version = app_version();
    let url = resolve_manifest_url();
    let github_repo = resolve_github_repo();
    if url.is_empty() && github_repo.is_empty() {
        return UpdateCheckResult::Error {
            error: "Chưa cấu hình nguồn cập nhật (manifest URL hoặc GitHub repo) trong bản build."
                .to_string(),
        };
    }

    let agent = http_agent();
    let manifest_result = if !url.is_empty() {
        fetch_text(&agent, &url, &[("Accept", "application/json")])
            .and_then(|body| serde_json::from_str::<UpdateManifest>(&body).map_err(|e| e.to_string()))
    } else {
        fetch_manifest_from_github(&agent, &github_repo)
    };

    match manifest_result {
        Ok(manifest) => {
            let latest_version = manifest.version.trim().to_string();
            if latest_version.is_empty() {
                return UpdateCheckResult::Error {
                    error: "Manifest thiếu trường version".to_string(),
                };
            }
            if compare_semver(&latest_version, &current_version) <= 0 {
                UpdateCheckResult::Latest {
                    current_version,
                    latest_version,
                }
            } else {
                UpdateCheckResult::Available {
                    current_version,
                    latest_version,
                    manifest,
                }
            }
        }
        Err(e) => UpdateCheckResult::Error { error: e },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // `r###` because the body itself starts with `"##`, which would close an `r#"` raw string.
    const RELEASE_JSON: &str = r###"{
        "tag_name": "v2.1.0",
        "body": "## What's new\n- Header\n* Note one\n\n- Note two",
        "assets": [
            {"name": "Reminder-2.1.0.exe", "browser_download_url": "https://example.invalid/Reminder-2.1.0.exe"},
            {"name": "release-notes.txt"}
        ]
    }"###;

    #[test]
    fn github_release_parses_per_platform() {
        let m = manifest_from_github_release(RELEASE_JSON, "huangtaizia/Reminder").unwrap();
        assert_eq!(m.version, "2.1.0");
        assert_eq!(m.note_lines(), vec!["## What's new", "Header", "Note one", "Note two"]);
        assert_eq!(
            m.release_url().as_deref(),
            Some("https://github.com/huangtaizia/Reminder/releases/latest")
        );
        let url = m.download_url();
        if cfg!(windows) {
            assert_eq!(url.as_deref(), Some("https://example.invalid/Reminder-2.1.0.exe"));
        } else {
            // The Windows executable is never offered as a download on Linux.
            assert!(url.is_none());
        }
    }

    #[test]
    fn github_release_without_tag_is_an_error() {
        let err = manifest_from_github_release(r#"{"tag_name": " ", "assets": []}"#, "a/b").unwrap_err();
        assert!(err.contains("tag_name"));
    }

    #[test]
    fn github_release_without_assets_still_has_a_release_page() {
        let m = manifest_from_github_release(r#"{"tag_name": "v3.0.0"}"#, "a/b").unwrap();
        assert!(m.download_url().is_none());
        assert_eq!(m.release_url().as_deref(), Some("https://github.com/a/b/releases/latest"));
    }

    #[test]
    fn custom_manifest_keeps_the_release_page_optional() {
        let m: UpdateManifest = serde_json::from_str(
            r#"{"version":"2.1.0","windows":{"portableExe":{"url":"https://example.invalid/r.exe"}}}"#,
        )
        .unwrap();
        assert!(m.release_url().is_none());
        assert_eq!(m.download_url().is_some(), cfg!(windows));
        let m: UpdateManifest =
            serde_json::from_str(r#"{"version":"2.1.0","releaseUrl":"https://example.invalid/releases"}"#).unwrap();
        assert_eq!(m.release_url().as_deref(), Some("https://example.invalid/releases"));
        assert_eq!(m.download_url(), None);
    }

    #[test]
    fn semver_compares_numerically() {
        assert_eq!(compare_semver("2.0.0", "2.0.0"), 0);
        assert!(compare_semver("2.1.0", "2.0.9") > 0);
        assert!(compare_semver("2.0.10", "2.0.9") > 0);
        assert!(compare_semver("1.9.9", "2.0.0") < 0);
        assert_eq!(compare_semver("2.0", "2.0.0"), 0);
        assert!(compare_semver("v2.0.1", "2.0.0") > 0);
    }
}
