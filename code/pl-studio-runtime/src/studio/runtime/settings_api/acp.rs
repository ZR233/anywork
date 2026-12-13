//! ACP 接入的 Settings 命令与认证命令入口。
//!
//! 保存/删除接入属于 Settings 写路径：核对该 ACP 文件的版本并原子提交，成功即
//! 返回 canonical 设置，绝不等待进程或登录。检查连接、登录与取消是独立的认证操作命令，返回
//! 受理身份后由 owner 在后台推进（见 design/20 §20.2、design/28 §28.2）。

use crate::{
    AcpAccountCatalog, AcpAuthCommandReply, AcpAuthSnapshot, CancelAcpAuthRequest,
    CommandEffectPoint, ContinueAcpAuthRequest, RemoveAcpAccountRequest, SettingsCommandReply,
    StartAcpAuthRequest, UpdateAcpAccountRequest,
};
use anyhow::Result;

use crate::config::AcpProvider as ConfigAcpProvider;
use crate::config::acp::{
    AcpLaunch, AcpServiceDefinition, validate_acp_account_id, validate_acp_name,
};

use super::StudioRuntime;
use super::account_edit::invalid_settings_argument;

impl StudioRuntime {
    /// 读取 ACP 接入模板目录；纯读取默认值，不启动程序、不检查凭据。
    pub fn load_acp_account_catalog(&self) -> AcpAccountCatalog {
        super::super::acp_accounts::acp_account_catalog()
    }

    /// 保存（新增或更新）一条 ACP 接入。
    ///
    /// 只写这份接入资源；默认账号、模式/角色路由与 Native 账号都不被重放。这里既不验证也不等待
    /// 受管安装：保存成功不是安装就绪或认证通过的证明，检查时会在 `prepare` 阶段给出类型化失败。
    /// 启动来源和 env 只保存到该接入文件；保存不探测命令、安装模板或恢复退役字段。
    pub fn save_acp_account(
        &self,
        request: UpdateAcpAccountRequest,
    ) -> Result<SettingsCommandReply> {
        self.accounts.save_acp_account(request)
    }

    /// 删除一条 ACP 接入。
    ///
    /// 只移除本地接入并取消其所属操作；不注销官方账号、不删除官方凭据、不影响其它接入。
    pub fn remove_acp_account(
        &self,
        request: RemoveAcpAccountRequest,
    ) -> Result<SettingsCommandReply> {
        self.accounts
            .remove_acp_account(request, self.store.product().paths())
    }

    /// 当前 canonical ACP 认证快照；纯读取，不启动程序。
    pub fn read_acp_auth_state(&self) -> AcpAuthSnapshot {
        self.accounts.read_acp_auth_state()
    }

    pub async fn read_acp_initial_configuration(
        &self,
        account_id: &str,
        expected_connection_revision: u64,
        refresh: bool,
    ) -> Result<crate::AcpConfigCacheState> {
        self.accounts
            .read_acp_initial_configuration(account_id, expected_connection_revision, refresh)
            .await
    }

    /// 受理一次 ACP 认证操作（检查或登录）。
    ///
    /// 命令只校验配置连接身份与操作准入，随后立即返回受理回执；进展与终态经 `acpAuth` topic
    /// 发布，调用方不会因人工登录而挂起。
    pub fn start_acp_auth(&self, request: StartAcpAuthRequest) -> Result<AcpAuthCommandReply> {
        self.accounts.start_acp_auth(request)
    }

    /// 在原连接上继续 ACP 登录。
    ///
    /// 命令只校验配置连接身份与操作准入，随后立即返回受理回执；进展与终态经 `acpAuth` topic
    /// 发布，调用方不会因人工登录而挂起。
    pub fn continue_acp_auth(
        &self,
        request: ContinueAcpAuthRequest,
    ) -> Result<AcpAuthCommandReply> {
        self.accounts.continue_acp_auth(request)
    }

    /// 取消当前 ACP 认证操作；终态仍由 owner 在资源收尾后发布。
    pub fn cancel_acp_auth(&self, request: CancelAcpAuthRequest) -> Result<AcpAuthCommandReply> {
        self.accounts.cancel_acp_auth(request)
    }
}

impl crate::studio::runtime::AccountServices {
    fn save_acp_account(&self, request: UpdateAcpAccountRequest) -> Result<SettingsCommandReply> {
        pl_studio_session::command_receipts::validate_operation_id(&request.operation_id)?;
        let account_id = request.account.account_id;
        validate_acp_account_id(&account_id)
            .map_err(|_| invalid_settings_argument("ACP account id is invalid"))?;
        validate_acp_name(&request.account.name)
            .map_err(|_| invalid_settings_argument("ACP account name is invalid"))?;
        let launch = match (
            request.account.command,
            request.account.args,
            request.account.template,
        ) {
            (Some(command), args, None) => AcpLaunch::Command {
                command,
                args: args.unwrap_or_default(),
            },
            (None, None, Some(template)) => AcpLaunch::Template(config_provider(template)),
            _ => {
                return Err(invalid_settings_argument(
                    "ACP requires command or template exclusively; template cannot specify args",
                ));
            }
        };
        let previous = self.config_runtime.read_acp_definitions();
        let billing_policy = match request.account.billing_policy {
            Some(intent) => intent.value(),
            None => previous
                .definitions
                .get(&account_id)
                .and_then(|entry| entry.definition.billing_policy.clone()),
        };
        let account = AcpServiceDefinition {
            billing_policy,
            id: account_id,
            display_name: request.account.name,
            enabled: request.account.enabled,
            launch,
            env: request.account.env,
        };
        let state = self
            .config_runtime
            .save_acp_definition(&account, request.expected_document_revision)?;
        let changed = previous != state.acp;
        // 连接身份若变化，旧代次在发布前被撤消；设置快照返回新的 connection revision。
        self.settings_command_reply(
            request.operation_id,
            &state,
            changed,
            CommandEffectPoint::FutureSession,
        )
    }

    fn remove_acp_account(
        &self,
        request: RemoveAcpAccountRequest,
        paths: &crate::studio::paths::StudioPaths,
    ) -> Result<SettingsCommandReply> {
        pl_studio_session::command_receipts::validate_operation_id(&request.operation_id)?;
        validate_acp_account_id(&request.account_id)
            .map_err(|_| invalid_settings_argument("ACP account id is invalid"))?;
        let state = self
            .config_runtime
            .delete_acp_definition(&request.account_id, request.expected_document_revision)?;
        self.config_runtime.with_acp_snapshot(|_, config| {
            if !config.definitions.contains_key(&request.account_id)
                && let Err(error) =
                    super::super::acp_accounts::config_cache::remove(paths, &request.account_id)
            {
                tracing::warn!(%error, "unable to remove the deleted ACP account's cache");
            }
        })?;
        let changed = true;
        self.settings_command_reply(
            request.operation_id,
            &state,
            changed,
            CommandEffectPoint::FutureSession,
        )
    }

    fn read_acp_auth_state(&self) -> AcpAuthSnapshot {
        self.acp_accounts.read_state()
    }

    async fn read_acp_initial_configuration(
        &self,
        account_id: &str,
        expected_connection_revision: u64,
        refresh: bool,
    ) -> Result<crate::AcpConfigCacheState> {
        self.acp_accounts
            .initial_configuration(account_id, expected_connection_revision, refresh)
            .await
    }

    fn start_acp_auth(&self, request: StartAcpAuthRequest) -> Result<AcpAuthCommandReply> {
        self.run_acp_command(request.operation_id.clone(), || {
            self.acp_accounts.start(request)
        })
    }

    fn continue_acp_auth(&self, request: ContinueAcpAuthRequest) -> Result<AcpAuthCommandReply> {
        self.run_acp_command(request.operation_id.clone(), || {
            self.acp_accounts.continue_auth(request)
        })
    }

    fn cancel_acp_auth(&self, request: CancelAcpAuthRequest) -> Result<AcpAuthCommandReply> {
        self.run_acp_command(request.operation_id.clone(), || {
            self.acp_accounts.cancel(request)
        })
    }

    fn run_acp_command(
        &self,
        operation_id: String,
        accept: impl FnOnce() -> Result<super::super::acp_accounts::AcpAccountAcceptance>,
    ) -> Result<AcpAuthCommandReply> {
        pl_studio_session::command_receipts::validate_operation_id(&operation_id)?;
        let acceptance = accept()?;
        Ok(AcpAuthCommandReply {
            receipt: pl_studio_session::command_receipts::command_receipt(
                operation_id,
                acceptance.changed,
                vec![self.resource_stamp("acp-auth", acceptance.snapshot.revision)],
                CommandEffectPoint::Immediate,
                false,
            ),
            snapshot: acceptance.snapshot,
        })
    }
}

/// wire 接入类型到配置类型的穷尽映射；两种表示刻意分离，避免协议类型进入配置文件。
fn config_provider(provider: crate::AcpProvider) -> ConfigAcpProvider {
    provider.into()
}
