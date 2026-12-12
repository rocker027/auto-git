//! Edits the selected harness source checkout. The deployed release is read-only.
mod checkout;
mod release_version;

pub use release_version::VersionState;

use anyhow::{bail, ensure, Context, Result};
use checkout::Checkout;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

const PROFILE: &str = "profiles/harness.json";

/// Notes share the same directory-relative atomic exchange and metadata preservation
/// as configuration files. No Harness discovery or source management is involved.
#[cfg(target_os = "macos")]
pub(crate) fn replace_note(path: &Path, original: &str, updated: &str) -> Result<Option<String>> {
    let dir = Checkout::open(path.parent().context("缺少筆記目錄")?)?;
    let name = Path::new(path.file_name().context("缺少筆記檔名")?);
    dir.replace(name, original, updated)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentKind {
    Profile,
    Instruction,
    Skill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SkillRouting {
    Profile,
    Metadata,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub relative: PathBuf,
    pub kind: DocumentKind,
}

#[derive(Debug, Clone)]
pub struct Source {
    checkout: Checkout,
    root: PathBuf,
}

impl Source {
    pub fn open(path: &Path) -> Result<Self> {
        let root = path.canonicalize().context("找不到來源目錄")?;
        ensure!(
            !root.ancestors().any(is_release_directory),
            "部署版本僅供讀取，請選擇可編輯的 Git 來源專案"
        );
        let checkout = Checkout::open(&root)?;
        checkout.check_source(&root)?;
        ensure!(
            crate::git_ops::outer_repo_root(Path::new("git"), &root)
                .context("來源必須是 Git 工作樹根目錄")?
                .is_none(),
            "請選擇 Git 工作樹的根目錄"
        );
        checkout
            .file(Path::new("tools/harness.py"))
            .context("來源缺少 tools/harness.py")?;
        let source = Self { checkout, root };
        source.instruction_paths()?;
        Ok(source)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Confirm the path still names the checkout selected by the operator.
    pub fn ensure_current(&self) -> Result<()> {
        self.checkout.check_source(&self.root)
    }

    pub fn documents(&self) -> Result<Vec<Document>> {
        self.checkout.check_source(&self.root)?;
        let mut docs = vec![Document {
            relative: PROFILE.into(),
            kind: DocumentKind::Profile,
        }];
        for relative in self
            .instruction_paths()?
            .into_iter()
            .filter(|p| editable_instruction(p))
        {
            docs.push(Document {
                relative,
                kind: DocumentKind::Instruction,
            });
        }
        for relative in self.checkout.skill_paths()? {
            docs.push(Document {
                relative,
                kind: DocumentKind::Skill,
            });
        }
        Ok(docs)
    }

    pub fn read(&self, doc: &Document) -> Result<String> {
        self.check_document(doc)?;
        self.checkout.text(&doc.relative)
    }

    pub(crate) fn read_for_comparison(&self, doc: &Document, limit: u64) -> Result<String> {
        use std::io::Read;
        self.check_document(doc)?;
        let file = self.checkout.file(&doc.relative)?;
        ensure!(file.metadata()?.len() <= limit, "來源檔案超過比較上限");
        let mut data = String::new();
        file.take(limit + 1).read_to_string(&mut data)?;
        ensure!(data.len() as u64 <= limit, "讀取時來源檔案已變大");
        self.ensure_current()?;
        Ok(data)
    }

    pub fn save(&self, doc: &Document, original: &str, updated: &str) -> Result<()> {
        self.save_with_notice(doc, original, updated).map(|_| ())
    }

    /// A successful write may include the location of a retained external version.
    pub fn save_with_notice(
        &self,
        doc: &Document,
        original: &str,
        updated: &str,
    ) -> Result<Option<String>> {
        // Serialize independent app instances before checking the current profile and file.
        let _lock = self.checkout.lock()?;
        self.check_document(doc)?;
        if doc.kind == DocumentKind::Profile {
            self.validate_profile_edit(original, updated)?;
        }
        self.checkout.replace(&doc.relative, original, updated)
    }

    fn check_document(&self, doc: &Document) -> Result<()> {
        self.checkout.check_source(&self.root)?;
        let allowed = match doc.kind {
            DocumentKind::Profile => doc.relative == Path::new(PROFILE),
            DocumentKind::Instruction => {
                editable_instruction(&doc.relative)
                    && self.instruction_paths()?.contains(&doc.relative)
            }
            DocumentKind::Skill => is_skill_path(&doc.relative),
        };
        ensure!(allowed, "此檔案不屬於所選來源的可編輯設定");
        Ok(())
    }

    fn profile(&self) -> Result<Value> {
        let raw = self.checkout.text(Path::new(PROFILE))?;
        serde_json::from_str(&raw).context("無法解析 profiles/harness.json")
    }

    pub(crate) fn skill_routing(&self) -> Result<SkillRouting> {
        Ok(match &self.profile()?["skill_routing"] {
            Value::Null => SkillRouting::Profile,
            Value::String(mode) if mode == "metadata" => SkillRouting::Metadata,
            _ => SkillRouting::Unknown,
        })
    }

    fn instruction_paths(&self) -> Result<BTreeSet<PathBuf>> {
        take_instructions(&mut self.profile()?, |_| Ok(()))
    }

    fn validate_profile_edit(&self, original: &str, updated: &str) -> Result<()> {
        let mut before: Value = serde_json::from_str(original).context("原始 profile JSON 無效")?;
        let mut after: Value =
            serde_json::from_str(updated).context("修改後的 profile JSON 無效")?;
        let previous = take_instructions(&mut before, |_| Ok(()))?;
        let paths = take_instructions(&mut after, |path| {
            if editable_instruction(path) {
                self.checkout.check_spelling(path)?;
            }
            Ok(())
        })?;
        ensure!(
            before == after,
            "這個編輯器只支援變更既有角色的 instructions 清單"
        );
        for path in paths.difference(&previous) {
            ensure!(
                editable_instruction(path),
                "請選擇 .md、.mdc 或 .txt 指令檔：{}",
                path.display()
            );
            validate_new_instruction(self.root(), path)?;
        }
        for path in paths.iter().filter(|p| editable_instruction(p)) {
            self.checkout
                .file(path)
                .with_context(|| format!("指令檔必須存在於此來源內：{}", path.display()))?;
        }
        Ok(())
    }
}

// These directories are collected for every scope of the manager's snapshot.
// Skill subtrees depend on the selected roles and are not general instruction roots.
fn validate_new_instruction(root: &Path, path: &Path) -> Result<()> {
    let roots = [
        "ai_guide",
        "rules",
        "docs",
        "tools",
        "agents",
        "codex_agents",
        "cursor",
        "commands",
    ];
    let in_snapshot = roots.iter().any(|dir| path.starts_with(dir))
        && !path.starts_with("ai_guide/omp")
        && !path.iter().any(|part| {
            let name = part.to_string_lossy();
            name.contains(".bak")
                || matches!(&*name, "node_modules" | "__pycache__" | "_deprecated")
        });
    let excluded_evaluation = [
        "grading-eval",
        "model-qualification",
        "knowledge-eval",
        "policy-audit-pilot",
        "requirement-revision-eval",
    ]
    .iter()
    .any(|dir| {
        let tool = Path::new("tools").join(dir);
        path.starts_with(&tool) && path != tool.join("README.md")
    });
    ensure!(
        in_snapshot && !excluded_evaluation,
        "此路徑不在固定部署內容內，請選擇 ai_guide、rules 或其他受管目錄中的指令檔：{}",
        path.display()
    );
    let result = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["check-ignore", "--quiet", "--"])
        .arg(path)
        .status()?;
    match result.code() {
        Some(1) => Ok(()),
        Some(0) => bail!("此檔案已被 Git 忽略，無法用於部署：{}", path.display()),
        _ => bail!("無法檢查指令檔是否可納入 Git 來源：{}", path.display()),
    }
}

fn editable_instruction(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("md" | "mdc" | "txt")
    ) && path.components().all(
        |part| matches!(part, Component::Normal(name) if !name.to_string_lossy().starts_with('.')),
    )
}

fn take_instructions(
    profile: &mut Value,
    validate_path: impl Fn(&Path) -> Result<()>,
) -> Result<BTreeSet<PathBuf>> {
    let roles = profile
        .get_mut("roles")
        .and_then(Value::as_object_mut)
        .context("profile 缺少 roles 物件")?;
    ensure!(!roles.is_empty(), "profile 未宣告任何角色");
    let mut paths = BTreeSet::new();
    for (role, config) in roles {
        let list = config
            .as_object_mut()
            .and_then(|config| config.remove("instructions"));
        let Some(Value::Array(items)) = list else {
            bail!("roles.{role}.instructions 必須是檔案路徑清單");
        };
        for item in items {
            let path = Path::new(item.as_str().context("指令檔路徑必須是字串")?);
            ensure!(
                !path.as_os_str().is_empty()
                    && path
                        .components()
                        .all(|part| matches!(part, Component::Normal(_))),
                "指令檔必須是來源內的相對路徑：{}",
                path.display()
            );
            validate_path(path)?;
            paths.insert(path.to_owned());
        }
    }
    Ok(paths)
}

fn is_release_directory(path: &Path) -> bool {
    path.parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == "releases")
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
}

pub(crate) fn is_skill_path(path: &Path) -> bool {
    let mut parts = path.components();
    if parts.next() != Some(Component::Normal("skills".as_ref())) {
        return false;
    }
    let Some(Component::Normal(name)) = parts.next() else {
        return false;
    };
    name.to_str().is_some_and(valid_skill_id)
        && parts.next() == Some(Component::Normal("SKILL.md".as_ref()))
        && parts.next().is_none()
}

pub(crate) fn valid_skill_id(name: &str) -> bool {
    name.as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[cfg(all(test, unix))]
mod tests;
