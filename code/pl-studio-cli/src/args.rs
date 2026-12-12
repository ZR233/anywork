use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand};
use pl_studio_runtime::mode::ThreadModeId;
use pl_studio_runtime::{
    BuiltinResourcePolicy, NewThreadModelRoute, SkillSearchOptions, StudioConfigurationSource,
    StudioRuntime, StudioRuntimeOptions,
};
use std::{
    num::{NonZeroU32, NonZeroU64},
    path::{Path, PathBuf},
};

#[derive(Parser)]
#[command(name = "anywk", version = pl_studio_update::STUDIO_VERSION.trim(), about = "使用糊来帮配置或临时供应商执行任务")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// 执行任务，清洁关闭后输出最终助手文本。
    Exec(ExecArgs),
    /// 读取 ACP 对端能力与配置，不发送任务或登录。
    AcpOptions(crate::acp::AcpOptionsArgs),
    /// 使用 ACP 对端声明的配置执行任务。
    ExecAcp(crate::acp::ExecAcpArgs),
}

#[derive(Args)]
pub struct HostArgs {
    /// Studio HOME；默认依次使用 ANYWORK_HOME、平台用户的 .anywork。
    #[arg(long, value_name = "PATH")]
    pub studio_home: Option<PathBuf>,
    /// 已存在的任务目录，允许非 Git 目录；默认当前目录。
    #[arg(long, value_name = "PATH", default_value = ".")]
    pub cwd: PathBuf,
    /// 保留已发布的内置资源目录，不重新发布也不修复；缺失或无效时启动失败。
    #[arg(long)]
    pub keep_builtin_resources: bool,
}

impl HostArgs {
    pub fn prepare(self, startup_cwd: &Path) -> Result<(StudioRuntimeOptions, PathBuf)> {
        let explicit = self
            .studio_home
            .as_deref()
            .map(|path| pl_tool::workspace::resolve_absolute_path(startup_cwd, path))
            .transpose()?;
        let mut options = StudioRuntimeOptions::cli(explicit);
        options.studio_home = Some(options.resolved_home()?);
        options.builtin_resources = if self.keep_builtin_resources {
            BuiltinResourcePolicy::Preserve
        } else {
            BuiltinResourcePolicy::Refresh
        };
        let cwd = pl_tool::workspace::resolve_absolute_path(startup_cwd, &self.cwd)?;
        ensure!(
            std::fs::metadata(&cwd)
                .context("无法访问任务目录")?
                .is_dir(),
            "任务路径不是目录"
        );
        std::fs::read_dir(&cwd)
            .context("无法读取任务目录")?
            .next()
            .transpose()?;
        Ok((options, cwd))
    }
}

#[derive(Args)]
#[group(required = true, multiple = false)]
pub struct PromptArgs {
    /// 任务文字；也可用 --prompt-file 从文件或标准输入读取。
    #[arg(value_name = "PROMPT")]
    pub prompt: Option<String>,
    /// UTF-8 任务文件；- 表示从标准输入读到结束。
    #[arg(long, value_name = "PATH")]
    pub prompt_file: Option<PathBuf>,
}

impl PromptArgs {
    pub fn read(self, startup_cwd: &Path, stdin: impl std::io::Read) -> Result<String> {
        let prompt = match (self.prompt, self.prompt_file) {
            (Some(prompt), None) => prompt,
            (None, Some(path)) => {
                let mut input: Box<dyn std::io::Read + '_> = if path == Path::new("-") {
                    Box::new(stdin)
                } else {
                    let path = pl_tool::workspace::resolve_absolute_path(startup_cwd, &path)?;
                    Box::new(std::fs::File::open(path).context("无法打开任务文件")?)
                };
                let mut prompt = String::new();
                input
                    .read_to_string(&mut prompt)
                    .context("任务必须为有效 UTF-8 文本")?;
                prompt
            }
            _ => anyhow::bail!("任务文字与 --prompt-file 必须且只能提供一个"),
        };
        ensure!(!prompt.trim().is_empty(), "任务正文不能为空白");
        Ok(prompt)
    }
}

#[derive(Args)]
#[command(
    after_long_help = "同一 HOME 的 anywk、糊来帮桌面和服务端共用运行锁，合计只能运行一个。\n默认沿用用户账号、模型与登录态；--no-user-config 使用临时供应商参数，不保存账号或密钥。\n技能优先级：项目 > 默认用户 > 系统 > 配置 external_dirs > --skill-dir 出现顺序。\n示例：\n  anywk exec \"分析这个项目\"\n  anywk exec --no-user-config --base-url https://example.com/v1 --api-key-env MY_API_KEY --model vendor/model --api responses \"分析这个项目\""
)]
pub struct ExecArgs {
    #[command(flatten)]
    pub host: HostArgs,
    #[command(flatten)]
    pub input: PromptArgs,
    #[command(flatten)]
    pub direct: crate::direct::DirectArgs,
    /// 已有账号 ID；必须同时提供 --model。
    #[arg(long, requires = "model", value_name = "ID")]
    pub account: Option<String>,
    /// 完整模型 ID；省略时沿用当前工作模式的模型。
    #[arg(long, value_name = "ID")]
    pub model: Option<String>,
    /// 显式覆盖模型的推理强度，按所选模型能力校验。
    #[arg(long, value_name = "VALUE")]
    pub reasoning_effort: Option<String>,
    /// 原生工作模式 ID。
    #[arg(long, default_value = "mode.auto", value_name = "ID")]
    pub mode: String,
    /// 收紧根输入的模型步数预算；不是整棵任务树的总预算。
    #[arg(long, value_name = "N")]
    pub max_model_steps: Option<NonZeroU32>,
    /// 禁用本次运行的子智能体派发。
    #[arg(long)]
    pub no_subagents: bool,
    /// 限制整棵任务树的模型请求次数（含重试）。
    #[arg(long, value_name = "N")]
    pub max_inferences: Option<NonZeroU32>,
    /// 按已结算输出词元限制整棵任务树的后续模型请求。
    #[arg(long, value_name = "N")]
    pub max_output_tokens: Option<NonZeroU64>,
    /// 整棵任务树的执行时限，单位秒，超时后仍执行正常回收。
    #[arg(long, value_name = "SECONDS")]
    pub time_limit: Option<NonZeroU32>,
    /// 关闭隐式用户技能来源；仍可用 --skill-dir 显式加入。
    #[arg(long)]
    pub no_default_user_skills: bool,
    /// 追加只读技能集合根，可重复，支持 ~ 展开。
    #[arg(long, value_name = "PATH")]
    pub skill_dir: Vec<PathBuf>,
    /// 运行归档目录，必须不存在或为空可写非符号链接目录。
    #[arg(long, value_name = "PATH")]
    pub output_dir: Option<PathBuf>,
}

pub struct PreparedExport {
    pub output_dir: PathBuf,
    pub run_id: String,
    pub cwd: PathBuf,
    pub studio_home: PathBuf,
    pub account_id: Option<String>,
    pub model_id: Option<String>,
    pub reasoning_effort: Option<String>,
    pub mode: Option<String>,
    pub max_model_steps: Option<u32>,
    pub prompt_sha256: String,
    pub skill_search: SkillSearchOptions,
}

#[derive(Default)]
pub struct ModelSelection {
    pub account: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl ModelSelection {
    pub fn resolve(
        self,
        runtime: &StudioRuntime,
        mode: &ThreadModeId,
    ) -> Result<NewThreadModelRoute> {
        let mut route = runtime.default_model_route(mode)?;
        if let Some(model) = self.model {
            route.model_id = model;
            route.effort = None;
        }
        if let Some(account) = self.account {
            route.account_id = account;
        }
        if let Some(effort) = self.effort {
            route.effort = Some(effort);
        }
        Ok(route)
    }
}

pub struct PreparedExec {
    pub runtime: StudioRuntimeOptions,
    pub cwd: PathBuf,
    pub route: ModelSelection,
    pub mode: ThreadModeId,
    pub prompt: String,
    pub max_model_steps: Option<NonZeroU32>,
    pub max_inferences: Option<NonZeroU32>,
    pub max_output_tokens: Option<NonZeroU64>,
    pub time_limit: Option<NonZeroU32>,
    pub export: Option<PreparedExport>,
}

impl ExecArgs {
    /// Resolves input before acquiring product resources; authoritative startup loads configuration.
    pub fn prepare(self, startup_cwd: &Path, stdin: impl std::io::Read) -> Result<PreparedExec> {
        let (mut runtime, cwd) = self.host.prepare(startup_cwd)?;
        runtime.disable_subagents = self.no_subagents;
        let studio_home = runtime.resolved_home()?;
        if self.direct.no_user_config {
            let config = self.direct.prepare(
                self.model.as_deref().context("必须指定 --model")?,
                self.reasoning_effort.as_deref(),
            )?;
            runtime.configuration = StudioConfigurationSource::Transient(Box::new(config));
        } else {
            std::fs::File::open(studio_home.join("config.toml")).context(
                "未找到已有 config.toml；可先在糊来帮配置账号，或使用 --no-user-config 临时直连",
            )?;
        }
        let prompt = self.input.read(startup_cwd, stdin)?;
        let output_dir = self
            .output_dir
            .as_deref()
            .map(|path| pl_tool::workspace::resolve_absolute_path(startup_cwd, path))
            .transpose()?;
        if let Some(dir) = &output_dir {
            pl_studio_run_export::validate_output_dir_preflight(dir)
                .context("输出目录必须不存在或为空可写非符号链接目录")?;
        }
        runtime.skill_search =
            SkillSearchOptions::resolve(!self.no_default_user_skills, self.skill_dir, startup_cwd)?;
        let export = output_dir.map(|output_dir| PreparedExport {
            output_dir,
            run_id: uuid::Uuid::new_v4().to_string(),
            cwd: cwd.clone(),
            studio_home,
            account_id: self.account.clone(),
            model_id: self.model.clone(),
            reasoning_effort: self.reasoning_effort.clone(),
            mode: Some(self.mode.clone()),
            max_model_steps: self.max_model_steps.map(NonZeroU32::get),
            prompt_sha256: pl_studio_run_export::sha256_hex(prompt.as_bytes()),
            skill_search: runtime.skill_search.clone(),
        });
        Ok(PreparedExec {
            runtime,
            cwd,
            route: ModelSelection {
                account: self.account,
                model: self.model,
                effort: self.reasoning_effort,
            },
            mode: ThreadModeId::new(self.mode)?,
            prompt,
            max_model_steps: self.max_model_steps,
            max_inferences: self.max_inferences,
            max_output_tokens: self.max_output_tokens,
            time_limit: self.time_limit,
            export,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_sources_and_account_sources_are_unambiguous() {
        for arguments in [
            vec!["exec", "hello"],
            vec![
                "exec",
                "--no-subagents",
                "--max-inferences",
                "3",
                "--max-output-tokens",
                "20",
                "--time-limit",
                "15",
                "hello",
            ],
            vec!["exec", "--prompt-file", "-"],
            vec!["exec", "--model", "model-id", "hello"],
            vec!["exec", "--account", "saved", "--model", "model-id", "hello"],
            vec![
                "exec",
                "--no-user-config",
                "--base-url",
                "http://localhost/v1",
                "--model",
                "model-id",
                "hello",
            ],
            vec!["exec-acp", "--account", "peer", "hello"],
            vec!["acp-options", "--account", "peer"],
        ] {
            assert!(
                Cli::try_parse_from(std::iter::once("anywk").chain(arguments.iter().copied()))
                    .is_ok(),
                "{arguments:?}"
            );
        }
        for arguments in [
            vec!["exec"],
            vec!["exec", "--max-inferences", "0", "hello"],
            vec!["exec", "--max-output-tokens", "0", "hello"],
            vec!["exec", "--time-limit", "0", "hello"],
            vec!["exec", "hello", "--prompt-file", "-"],
            vec!["exec", "--account", "saved", "hello"],
            vec![
                "exec",
                "--provider",
                "deepseek",
                "--model",
                "model-id",
                "hello",
            ],
            vec!["exec", "--no-user-config", "hello"],
            vec![
                "exec",
                "--no-user-config",
                "--account",
                "saved",
                "--model",
                "model-id",
                "hello",
            ],
            vec![
                "exec",
                "--no-user-config",
                "--api-key",
                "key",
                "--api-key-env",
                "KEY",
                "--model",
                "model-id",
                "hello",
            ],
            vec!["exec-acp", "--no-user-config", "--account", "peer", "hello"],
        ] {
            assert!(
                Cli::try_parse_from(std::iter::once("anywk").chain(arguments.iter().copied()))
                    .is_err(),
                "{arguments:?}"
            );
        }
    }

    #[test]
    fn direct_credentials_and_native_provider_binding_reach_the_same_model_owner() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let cli = Cli::try_parse_from([
            "anywk",
            "exec",
            "--no-user-config",
            "--provider",
            "deepseek",
            "--api-key",
            "synthetic-key",
            "--model",
            "deepseek-flash",
            "hello",
        ])?;
        let Command::Exec(mut args) = cli.command else {
            unreachable!()
        };
        args.host.studio_home = Some(temporary.path().join("profile"));
        let prepared = args.prepare(temporary.path(), std::io::empty())?;
        let StudioConfigurationSource::Transient(config) = &prepared.runtime.configuration else {
            panic!("direct source")
        };
        let route = config.mode_model_route(&ThreadModeId::auto())?;
        let account = &config.models.accounts[&route.account_id];
        assert_eq!(
            account.protocol,
            pl_model::protocol::providers::deepseek::ID
        );
        assert_eq!(
            account.to_endpoint()?.bearer_token.as_deref(),
            Some("synthetic-key")
        );
        assert_eq!(account.selectable_catalog(None)?.len(), 1);
        assert!(
            config
                .models
                .routes
                .values()
                .all(|child| child.account_id == route.account_id
                    && child.model_id == route.model_id)
        );
        assert!(!format!("{:?}", prepared.runtime).contains("synthetic-key"));
        assert!(!temporary.path().join("config.toml").exists());
        Ok(())
    }
}
