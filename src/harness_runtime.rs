//! Desktop adapter for the installed harness manager. The editable source is a CLI
//! argument and never supplies the Python program that executes a transaction.
mod discovery;
pub(crate) mod inspect;
mod preview;
mod receipts;
mod release_version;
mod retention;
mod storage;
pub(crate) use retention::RetentionPlan;
pub use storage::{DiskSpace, PruneSummary, StorageOverview, TaskUsage};

pub use release_version::{next_release_version, LabelBump, VersionStep, VERSION_PATH};

use anyhow::{anyhow, bail, ensure, Context, Result};
use serde_json::Value;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug)]
pub struct Runtime {
    root: PathBuf,
    home: PathBuf,
    state: PathBuf,
    python: PathBuf,
}

#[derive(Clone, Debug)]
pub struct Identity {
    pub tool: String,
    pub clis: Vec<(String, String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Instructions,
    Skills,
    Configuration,
}

impl Scope {
    fn commands(self, verb: &str) -> Vec<&str> {
        match self {
            Self::Instructions => vec!["instructions", verb],
            Self::Skills => vec!["skills", if verb == "apply" { "sync" } else { verb }],
            Self::Configuration => vec![verb],
        }
    }
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub hash: String,
    pub summary: String,
    pub(crate) change_count: usize,
    pub(crate) warning_count: usize,
    pub can_apply: bool,
    pub scope: Scope,
    pub source: PathBuf,
    release_hash: String,
    clis: Vec<String>,
    manager: PathBuf,
    state: PathBuf,
}

impl Plan {
    pub(crate) fn tool_names(&self) -> String {
        self.clis
            .iter()
            .map(|cli| match cli.as_str() {
                "claude" => "Claude Code",
                "codex" => "Codex",
                "cursor" => "Cursor",
                "antigravity" => "Antigravity",
                other => other,
            })
            .collect::<Vec<_>>()
            .join("、")
    }
}

#[derive(Clone, Debug)]
pub struct Publication {
    pub receipt: Option<PathBuf>,
    pub verification: String,
    pub verified: bool,
}

impl Runtime {
    fn home_command(&self) -> Command {
        let mut command = Command::new(&self.python);
        command
            .args(["-E", "-s", "-B"])
            .arg(self.root.join("tools/harness.py"))
            .arg("--home")
            .arg(&self.home)
            .current_dir(&self.root)
            .env("PATH", discovery::command_path(&self.home))
            .env("HOME", &self.home);
        command
    }

    fn command(&self, source: Option<&Path>) -> Command {
        let mut command = self.home_command();
        command.arg("--state").arg(&self.state);
        if let Some(source) = source {
            command.arg("--source").arg(source);
        }
        command
    }

    fn run<I>(&self, source: Option<&Path>, args: I) -> Result<(Value, bool)>
    where
        I: IntoIterator,
        I::Item: AsRef<OsStr>,
    {
        let output = self
            .command(source)
            .args(args)
            .output()
            .context("無法執行 harness 管理工具")?;
        let value = serde_json::from_slice(&output.stdout).map_err(|_| {
            anyhow!(
                "管理工具未傳回有效 JSON（{}）\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )
        })?;
        Ok((value, output.status.success()))
    }

    fn checked<I>(&self, source: Option<&Path>, args: I) -> Result<Value>
    where
        I: IntoIterator,
        I::Item: AsRef<OsStr>,
    {
        let (value, success) = self.run(source, args)?;
        ensure!(success, "{}", diagnostic(&value));
        Ok(value)
    }

    pub fn identity(&self) -> Result<Identity> {
        let identity = self.checked(None, ["identity"])?;
        // The JSON contract exposes full hashes. Older managers may lack human
        // labels. Match optional labels back to their hash instead of relying on
        // a locale or the registry remaining unchanged between the two reads.
        let display = self
            .command(None)
            .args(["identity", "--human"])
            .output()
            .ok()
            .filter(|output| output.status.success());
        preview::identity(
            &identity,
            display
                .as_ref()
                .map(|out| out.stdout.as_slice())
                .unwrap_or_default(),
        )
    }

    pub fn plan(&self, source: &Path, scope: Scope) -> Result<Plan> {
        let source = source.canonicalize().context("找不到 harness 來源目錄")?;
        ensure!(
            source.join("profiles/harness.json").is_file(),
            "來源缺少 profiles/harness.json"
        );
        ensure!(
            !source.starts_with(&self.state) && !source.join("release.json").exists(),
            "請選擇可編輯的來源 checkout，該目錄為部署狀態或發行快照"
        );
        let (value, success) = self.run(Some(&source), scope.commands("plan"))?;
        if !success {
            let reason = diagnostic(&value);
            if scope == Scope::Skills
                && reason.contains("requires a healthy initialized deployment")
            {
                // The skill planner only returns a generic failure. Read-only verify
                // identifies the managed paths that prevent this particular preview.
                if let Ok((health, _)) = self.run(None, ["verify"]) {
                    if health["status"] == "drift" {
                        bail!("技能發布需要完整的受管部署。下列路徑與部署登記不符，請核對後重新預覽。\n{}", diagnostic(&health));
                    }
                }
            }
            bail!("{reason}");
        }
        let (preview, summary) = preview::summarize(&value)?;
        Ok(Plan {
            change_count: preview.change_count(),
            warning_count: preview.warning_count(),
            hash: preview.plan_hash,
            release_hash: preview.release_hash,
            clis: preview.clis,
            can_apply: !preview.noop,
            summary,
            scope,
            source,
            manager: self.root.clone(),
            state: self.state.clone(),
        })
    }

    pub fn publish(&self, plan: &Plan) -> Result<Publication> {
        ensure!(
            plan.manager == self.root && plan.state == self.state,
            "管理工具或部署目標已變更，請重新預覽"
        );
        ensure!(plan.can_apply, "此預覽沒有可發布的變更");
        let mut args = plan.scope.commands("apply");
        args.extend(["--expected-plan", &plan.hash]);
        let (result, success) = self.run(Some(&plan.source), args)?;
        let receipt = result["receipt_path"]
            .as_str()
            .or_else(|| result["receipt"].as_str())
            .map(PathBuf::from);
        // skills sync can commit a transaction and exit nonzero when its postcheck
        // fails. Keep the receipt available to the operator in that case.
        if !success {
            let error = diagnostic(&result);
            if receipt.is_none() {
                bail!("{error}");
            }
            return Ok(Publication {
                receipt,
                verified: false,
                verification: format!("交易已有收據，請核對結果。{error}"),
            });
        }
        ensure!(
            matches!(result["status"].as_str(), Some("applied" | "unchanged")),
            "無法確認套用結果。{}",
            diagnostic(&result)
        );
        let verification = self.verify(plan);
        Ok(match verification {
            Ok(message) => Publication {
                receipt,
                verified: true,
                verification: message,
            },
            Err(error) => Publication {
                receipt,
                verified: false,
                verification: format!("已套用，發布後驗證未通過。{error:#}"),
            },
        })
    }

    fn verify(&self, plan: &Plan) -> Result<String> {
        match plan.scope {
            Scope::Instructions => {
                let result = self.checked(Some(&plan.source), plan.scope.commands("plan"))?;
                ensure!(
                    result["noop"].as_bool() == Some(true),
                    "指令預覽仍有待發布變更"
                );
                Ok("四個 CLI 的指令均已核對，沒有待發布變更。".into())
            }
            Scope::Skills => {
                let result = self.checked(Some(&plan.source), plan.scope.commands("verify"))?;
                ensure!(result["status"] == "healthy", "{}", diagnostic(&result));
                Ok("技能部署已通過 skills verify。".into())
            }
            Scope::Configuration => {
                let result = self.checked(Some(&plan.source), ["verify"])?;
                ensure!(
                    matches!(
                        result["status"].as_str(),
                        Some("ok" | "healthy" | "applied" | "verified")
                    ),
                    "{}",
                    diagnostic(&result)
                );
                // Full apply registers this snapshot for instructions and skills.
                // Read both from this verify response so a later transaction cannot
                // substitute a different but healthy release.
                for cli in &plan.clis {
                    let entry = &result["clis"][cli];
                    for field in ["release_hash", "skills_release_hash"] {
                        ensure!(
                            entry[field].as_str() == Some(&plan.release_hash),
                            "{cli} 的 {field} 與此次預覽版本不符，請重新整理部署總覽"
                        );
                    }
                }
                Ok("完整配置已通過部署驗證。".into())
            }
        }
    }

    pub fn rollback(&self, scope: Scope, receipt: &Path) -> Result<()> {
        ensure!(
            scope != Scope::Configuration,
            "目前管理工具只支援回退最新一筆完整配置交易，無法依指定收據回退"
        );
        let mut args: Vec<&OsStr> = scope
            .commands("rollback")
            .into_iter()
            .map(OsStr::new)
            .collect();
        args.extend([OsStr::new("--receipt"), receipt.as_os_str()]);
        let result = self.checked(None, args)?;
        ensure!(result["status"] == "rolled_back", "{}", diagnostic(&result));
        Ok(())
    }
}

fn diagnostic(value: &Value) -> String {
    let error = value["error"]
        .as_str()
        .or(value["status"].as_str())
        .unwrap_or("無法辨識管理工具結果");
    let drift = value
        .get("blocking_drift")
        .or_else(|| value.get("drift"))
        .or_else(|| value.pointer("/verification/blocking_drift"));
    let paths = drift
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>();
    if paths.is_empty() {
        error.to_owned()
    } else {
        format!("{error}\n{}", paths.join("\n"))
    }
}

#[cfg(test)]
mod tests;
