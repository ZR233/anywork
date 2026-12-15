use anyhow::Result;

use super::super::StudioAccountsHandle;

impl StudioAccountsHandle<'_> {
    pub async fn check_usage(self, account_id: &str) -> Result<()> {
        self.runtime.accounts.account_usage.check(account_id).await
    }
}
