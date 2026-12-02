//! Release label rules shared with `tools/harness-deploy.sh` in the harness source.
//! Desktop can publish skills on their own, so the baseline is the newest label
//! among every registered release instead of the instructions release alone.
use super::{discovery::is_hash, Runtime};
use crate::harness_source::{Source, VersionState};
use anyhow::{ensure, Context, Result};
use std::fs;
use std::io::ErrorKind;
use std::process::Command;

pub const VERSION_PATH: &str = "tools/harness_runtime/VERSION";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    /// The source label is newer than every deployment, so it has not been published yet.
    Keep,
    Bump(String),
}

/// What the next publication should do with the source label.
#[derive(Debug, PartialEq, Eq)]
pub enum VersionStep {
    /// Publish as previewed. The note explains the label to the operator.
    Unchanged(String),
    /// Commit a new label first. The release hash then changes, so preview again.
    Bump(LabelBump),
}

#[derive(Debug, PartialEq, Eq)]
pub struct LabelBump {
    /// Raw committed contents, used as the expected original when replacing.
    current: String,
    next: String,
}

impl LabelBump {
    /// Commits the new label and returns a note for the operator.
    pub fn commit(&self, source: &Source) -> Result<String> {
        let commit = source.commit_release_version(&self.current, &self.next)?;
        Ok(format!(
            "發行版號 {} → {}，已提交 {commit}（只含版號檔）。",
            self.current.trim(),
            self.next
        ))
    }
}

/// Parses `YYYY.MM.DD.N` into a comparable (date, serial) pair.
fn parse(text: &str) -> Option<(&str, u64)> {
    let (date, serial) = text.trim().rsplit_once('.')?;
    let is_date = date.len() == 10
        && date.bytes().enumerate().all(|(index, byte)| match index {
            4 | 7 => byte == b'.',
            _ => byte.is_ascii_digit(),
        });
    let is_serial = !serial.is_empty()
        && !serial.starts_with('0')
        && serial.bytes().all(|byte| byte.is_ascii_digit());
    if !(is_date && is_serial) {
        return None;
    }
    serial.parse().ok().map(|number| (date, number))
}

/// Same outcome as `decide_version` in `harness-deploy.sh`, with `deployed`
/// holding the labels of every registered release.
pub(crate) fn decide(source: &str, deployed: &[String], today: &str) -> Result<Decision> {
    let source_version = parse(source);
    let deployed_version = deployed.iter().filter_map(|label| parse(label)).max();
    if let (Some(current), Some(newest)) = (source_version, deployed_version) {
        if current > newest {
            return Ok(Decision::Keep);
        }
    }
    Ok(
        match source_version.into_iter().chain(deployed_version).max() {
            Some((date, serial)) if date >= today => {
                let next = serial.checked_add(1).context("版號流水號過大")?;
                Decision::Bump(format!("{date}.{next}"))
            }
            _ => Decision::Bump(format!("{today}.1")),
        },
    )
}

/// Today's date in the local time zone, matching the shell script.
fn local_today() -> Result<String> {
    let output = Command::new("date")
        .arg("+%Y.%m.%d")
        .output()
        .context("無法取得本機日期")?;
    ensure!(output.status.success(), "無法取得本機日期");
    let today = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    ensure!(
        parse(&format!("{today}.1")).is_some(),
        "本機日期格式無法辨識：{today}"
    );
    Ok(today)
}

impl Runtime {
    /// Valid labels of releases that any CLI uses for instructions or skills.
    /// A release without a label file is skipped; other read errors are reported.
    fn deployed_release_versions(&self) -> Result<Vec<String>> {
        let identity = self.checked(None, ["identity"])?;
        let deployed = identity["deployed"]
            .as_object()
            .context("identity 缺少部署登記")?;
        let releases = self.state.join("releases");
        let mut labels = Vec::new();
        let hashes = deployed
            .values()
            .flat_map(|entry| ["release_hash", "skills_release_hash"].map(|key| &entry[key]))
            .filter_map(|hash| hash.as_str().filter(|hash| is_hash(hash)));
        for hash in hashes {
            let path = releases.join(hash).join(VERSION_PATH);
            // Unreadable text counts the same as a malformed label: skip it.
            match fs::read(&path).map(String::from_utf8) {
                Ok(Ok(label)) if parse(&label).is_some() => labels.push(label.trim().to_owned()),
                Ok(_) => {}
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => {
                    return Err(err).with_context(|| format!("無法讀取 {}", path.display()))
                }
            }
        }
        Ok(labels)
    }
}

/// The committed label Desktop may bump, or why the source label stays as is.
fn bumpable_label(state: VersionState) -> std::result::Result<String, VersionStep> {
    let reason = match state {
        VersionState::Committed(raw) => return Ok(raw),
        VersionState::Missing => "來源沒有版號檔，未自動更新版號。".into(),
        VersionState::Uncommitted(label) => {
            format!("版號檔有未提交的修改，沿用 {}，未自動更新。", label.trim())
        }
        VersionState::Detached => {
            "來源是 detached HEAD，版號 commit 不會留在分支上，未自動更新版號。".into()
        }
    };
    Err(VersionStep::Unchanged(reason))
}

/// Decides whether the next publication would reuse a deployed label. Nothing is
/// written here; the caller commits a [`LabelBump`] after confirming its preview.
pub fn next_release_version(runtime: &Runtime, source: &Source) -> Result<VersionStep> {
    let current = match bumpable_label(source.release_version_state()?) {
        Ok(raw) => raw,
        Err(step) => return Ok(step),
    };
    let label = current.trim();
    let deployed = runtime.deployed_release_versions()?;
    // Without a readable deployed label every press would bump again and never publish.
    if deployed.is_empty() {
        let note = format!("部署中找不到可辨識的版號，沿用來源版號 {label}。");
        return Ok(VersionStep::Unchanged(note));
    }
    Ok(match decide(label, &deployed, &local_today()?)? {
        Decision::Keep => {
            VersionStep::Unchanged(format!("發行版號 {label}（比目前部署的新，沿用）。"))
        }
        Decision::Bump(next) => VersionStep::Bump(LabelBump {
            current: current.clone(),
            next,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TODAY: &str = "2026.11.20";

    fn bump(source: &str, deployed: &[&str]) -> Decision {
        let deployed: Vec<String> = deployed.iter().map(|label| (*label).to_owned()).collect();
        decide(source, &deployed, TODAY).unwrap()
    }

    fn next(label: &str) -> Decision {
        Decision::Bump(label.into())
    }

    #[test]
    fn follows_the_deploy_script_rules() {
        // Older day starts today's first batch; the same day increments the serial.
        assert_eq!(
            bump("2026.11.19.4", &["2026.11.19.4"]),
            next("2026.11.20.1")
        );
        assert_eq!(
            bump("2026.11.20.1", &["2026.11.20.1"]),
            next("2026.11.20.2")
        );
        // An unpublished source label is reused instead of bumped again.
        assert_eq!(bump("2026.11.20.2", &["2026.11.20.1"]), Decision::Keep);
        // A label dated in the future never goes backwards.
        assert_eq!(
            bump("2026.12.31.3", &["2026.12.31.3"]),
            next("2026.12.31.4")
        );
        // A source older than the deployment continues from the deployment.
        assert_eq!(
            bump("2026.11.19.1", &["2026.11.20.3"]),
            next("2026.11.20.4")
        );
        assert_eq!(bump("garbage", &["garbage"]), next("2026.11.20.1"));
        assert_eq!(
            bump("2026.11.20.1\n", &["2026.11.20.1\n"]),
            next("2026.11.20.2")
        );
    }

    #[test]
    fn serials_compare_as_numbers() {
        assert_eq!(bump("2026.11.20.10", &["2026.11.20.9"]), Decision::Keep);
        assert_eq!(
            bump("2026.11.20.9", &["2026.11.20.10"]),
            next("2026.11.20.11")
        );
        assert_eq!(parse("2026.11.20.01"), None);
        assert_eq!(parse("2026.11.20.0"), None);
        assert_eq!(parse("2026-11-20.1"), None);
    }

    #[test]
    fn skills_release_label_counts_as_deployed() {
        // Skills were published alone as .1 while instructions still carry the older label.
        // Publishing skills again must not reuse .1.
        assert_eq!(
            bump("2026.11.20.1", &["2026.11.19.2", "2026.11.20.1"]),
            next("2026.11.20.2")
        );
    }

    #[test]
    fn a_bumped_label_is_kept_on_the_next_press() {
        // Desktop commits the bump, previews again, and expects the second press to publish.
        let cases = [
            ("2026.11.19.4", vec!["2026.11.19.4"]),
            ("2026.11.20.1", vec!["2026.11.20.1", "garbage"]),
            ("garbage", vec!["2026.11.20.3"]),
            ("2026.12.31.3", vec!["2026.12.31.3"]),
        ];
        for (source, deployed) in cases {
            let Decision::Bump(label) = bump(source, &deployed) else {
                panic!("{source} should bump");
            };
            assert_eq!(
                bump(&label, &deployed),
                Decision::Keep,
                "{source} → {label}"
            );
        }
    }

    #[test]
    fn serial_overflow_is_an_error() {
        let label = format!("2026.11.20.{}", u64::MAX);
        assert!(decide(&label, std::slice::from_ref(&label), TODAY).is_err());
    }

    #[test]
    fn local_today_is_a_valid_label_date() {
        let today = local_today().unwrap();
        assert!(parse(&format!("{today}.1")).is_some(), "{today}");
    }
}
