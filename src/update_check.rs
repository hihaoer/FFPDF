//! Lightweight GitHub Releases update checker for FFPDF (zero extra HTTP crates).
//!
//! Queries `https://api.github.com/repos/hihaoer/FFPDF/releases/latest` using the
//! OS-bundled `curl` binary (preinstalled on Windows 10/11 and macOS), compares
//! semantic versions against `CARGO_PKG_VERSION`, and matches release assets
//! named `FFPDF_v<version>_win64.zip` (or macOS equivalents).

use std::process::Command;

use serde::Deserialize;

use crate::i18n::Language;

pub const PROJECT_HOMEPAGE: &str = "https://github.com/hihaoer/FFPDF";
pub const RELEASES_PAGE: &str = "https://github.com/hihaoer/FFPDF/releases";
const LATEST_RELEASE_API: &str = "https://api.github.com/repos/hihaoer/FFPDF/releases/latest";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Complete MIT License text bundled into the About dialog for open-source compliance.
pub const MIT_LICENSE_TEXT: &str = include_str!("../LICENSE");

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum UpdateCheckState {
    #[default]
    Idle,
    Checking,
    UpToDate {
        current: String,
    },
    Available {
        latest_version: String,
        release_url: String,
        download_url: Option<String>,
        asset_name: Option<String>,
    },
    Failed(String),
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: String,
}

/// Checks GitHub Releases synchronously (run on a detached worker thread).
pub fn check_latest_release(lang: Language) -> UpdateCheckState {
    let mut cmd = Command::new("curl");
    cmd.args([
        "-fsSL",
        "--max-time",
        "8",
        "-H",
        "Accept: application/vnd.github+json",
        "-H",
        &format!("User-Agent: FFPDF/{CURRENT_VERSION}"),
        LATEST_RELEASE_API,
    ]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = match cmd.output() {
        Ok(o) => o,
        Err(err) => {
            return UpdateCheckState::Failed(match lang {
                Language::Zh => format!("无法检查更新：{err}"),
                Language::En => format!("Could not check for updates: {err}"),
            });
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("404") {
            return UpdateCheckState::UpToDate {
                current: normalize_version(CURRENT_VERSION),
            };
        }
        return UpdateCheckState::Failed(
            lang.pick(
                "连接 GitHub Releases 失败，请检查网络或点击下方手动打开发布页",
                "Could not reach GitHub Releases. Check network or open Releases manually.",
            )
            .to_string(),
        );
    }

    parse_release_json(&output.stdout, CURRENT_VERSION, lang)
}

pub fn parse_release_json(
    json_bytes: &[u8],
    current_version: &str,
    lang: Language,
) -> UpdateCheckState {
    let Ok(release) = serde_json::from_slice::<GithubRelease>(json_bytes) else {
        return UpdateCheckState::Failed(
            lang.pick(
                "解析版本信息失败，请手动访问 GitHub Releases 页面",
                "Failed to parse release metadata. Please visit GitHub Releases.",
            )
            .to_string(),
        );
    };
    let latest_raw = release.tag_name.trim();
    if latest_raw.is_empty() {
        return UpdateCheckState::UpToDate {
            current: normalize_version(current_version),
        };
    }

    let latest_clean = normalize_version(latest_raw);
    let current_clean = normalize_version(current_version);
    if !is_newer_version(&latest_clean, &current_clean) {
        return UpdateCheckState::UpToDate {
            current: current_clean,
        };
    }

    let release_url = if release.html_url.trim().is_empty() {
        RELEASES_PAGE.to_string()
    } else {
        release.html_url.trim().to_string()
    };

    let matched = pick_platform_asset(&release.assets, cfg!(windows));
    UpdateCheckState::Available {
        latest_version: latest_clean,
        release_url,
        download_url: matched.map(|a| a.browser_download_url.clone()),
        asset_name: matched.map(|a| a.name.clone()),
    }
}

fn pick_platform_asset(assets: &[GithubAsset], is_windows: bool) -> Option<&GithubAsset> {
    if is_windows {
        assets
            .iter()
            .find(|a| {
                let lower = a.name.to_ascii_lowercase();
                lower.starts_with("ffpdf_") && lower.ends_with("_win64.zip")
            })
            .or_else(|| {
                assets.iter().find(|a| {
                    let lower = a.name.to_ascii_lowercase();
                    lower.contains("win64") && lower.ends_with(".zip")
                })
            })
            .or_else(|| {
                assets
                    .iter()
                    .find(|a| a.name.to_ascii_lowercase().ends_with(".zip"))
            })
    } else {
        assets
            .iter()
            .find(|a| {
                let lower = a.name.to_ascii_lowercase();
                (lower.contains("mac") || lower.contains("darwin") || lower.contains("arm64"))
                    && (lower.ends_with(".dmg") || lower.ends_with(".zip"))
            })
            .or_else(|| assets.first())
    }
}

pub fn normalize_version(raw: &str) -> String {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    trimmed
        .split_once(' ')
        .map_or(trimmed, |(head, _)| head)
        .to_string()
}

/// Parses `major.minor.patch` tuples for clean semantic version comparison.
pub fn parse_semver(ver: &str) -> Option<(u64, u64, u64)> {
    let clean = normalize_version(ver);
    let core = clean.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer_version(latest: &str, current: &str) -> bool {
    match (parse_semver(latest), parse_semver(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_v_prefix_and_ordering() {
        assert!(is_newer_version("v1.0.1", "1.0.0"));
        assert!(is_newer_version("v1.2.0", "1.0.9"));
        assert!(is_newer_version("2.0.0", "1.9.9"));
        assert!(!is_newer_version("v1.0.0", "1.0.0"));
        assert!(!is_newer_version("v0.9.9", "1.0.0"));
    }

    #[test]
    fn parse_release_json_matches_ffpdf_win64_zip_asset() {
        let json = br#"{
            "tag_name": "v1.1.0",
            "html_url": "https://github.com/hihaoer/FFPDF/releases/tag/v1.1.0",
            "assets": [
                {
                    "name": "FFPDF_v1.1.0_macos.dmg",
                    "browser_download_url": "https://github.com/hihaoer/FFPDF/releases/download/v1.1.0/FFPDF_v1.1.0_macos.dmg"
                },
                {
                    "name": "FFPDF_v1.1.0_win64.zip",
                    "browser_download_url": "https://github.com/hihaoer/FFPDF/releases/download/v1.1.0/FFPDF_v1.1.0_win64.zip"
                }
            ]
        }"#;
        let state = parse_release_json(json, "1.0.0", Language::Zh);
        match state {
            UpdateCheckState::Available {
                latest_version,
                release_url,
                download_url,
                asset_name,
            } => {
                assert_eq!(latest_version, "1.1.0");
                assert_eq!(
                    release_url,
                    "https://github.com/hihaoer/FFPDF/releases/tag/v1.1.0"
                );
                if cfg!(windows) {
                    assert_eq!(asset_name.as_deref(), Some("FFPDF_v1.1.0_win64.zip"));
                    assert_eq!(
                        download_url.as_deref(),
                        Some(
                            "https://github.com/hihaoer/FFPDF/releases/download/v1.1.0/FFPDF_v1.1.0_win64.zip"
                        )
                    );
                }
            }
            other => panic!("expected Available, got {other:?}"),
        }

        let same = parse_release_json(json, "1.1.0", Language::Zh);
        assert_eq!(
            same,
            UpdateCheckState::UpToDate {
                current: "1.1.0".to_string()
            }
        );
    }
}
