use pl_model_wire::protocol::{BearerKeyGuard, ProtocolEndpoint, ProtocolId};

pub const ID: ProtocolId = ProtocolId::from_static("minimax");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Region {
    Global,
    China,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountKind {
    Api,
    MPlan,
}

impl AccountKind {
    pub const fn bearer_key_guard(self) -> BearerKeyGuard {
        match self {
            Self::Api => BearerKeyGuard::rejecting(
                "sk-cp-",
                "MiniMax API accounts cannot use an M Plan Key; select an API Key for this account",
            ),
            Self::MPlan => BearerKeyGuard::rejecting(
                "sk-api-",
                "MiniMax M Plan accounts cannot use a pay-as-you-go API Key; select an M Plan Key for this account",
            ),
        }
    }
}

/// Resolve the product's exact MiniMax template identity; neither host nor key implies a kind.
pub fn account_template(template: &str) -> Option<(Region, AccountKind)> {
    [Region::Global, Region::China]
        .into_iter()
        .flat_map(|region| {
            [AccountKind::Api, AccountKind::MPlan]
                .into_iter()
                .map(move |kind| (region, kind))
        })
        .find(|(region, kind)| template == region.template_id(*kind))
}

impl Region {
    pub const fn catalog_id(self) -> &'static str {
        self.template_id(AccountKind::Api)
    }

    pub const fn template_id(self, kind: AccountKind) -> &'static str {
        match (self, kind) {
            (Self::Global, AccountKind::Api) => "minimax",
            (Self::China, AccountKind::Api) => "minimax-cn",
            (Self::Global, AccountKind::MPlan) => "minimax-m-plan",
            (Self::China, AccountKind::MPlan) => "minimax-cn-m-plan",
        }
    }

    pub const fn base_url(self) -> &'static str {
        match self {
            Self::Global => "https://api.minimax.io/v1",
            Self::China => "https://api.minimax.cn/v1",
        }
    }

    pub fn endpoint(self) -> ProtocolEndpoint {
        let name = match self {
            Self::Global => "MiniMax",
            Self::China => "MiniMax (China)",
        };
        let mut endpoint = ProtocolEndpoint::new(ID, name, self.base_url());
        endpoint.service_capabilities.files = crate::upload::FILE_UPLOAD.id.clone();
        endpoint
    }

    pub fn matches_base_url(self, base_url: &str) -> bool {
        base_url.trim_end_matches('/') == self.base_url()
    }
}
