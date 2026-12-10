use pl_model::config::AccountId;
use pl_model::protocol::discovery::{ModelCatalogQuery, ModelCatalogQueryCache};
use tokio_util::sync::CancellationToken;

pub use pl_studio_config::model_catalog::{Observation, SuccessCache};

pub struct CatalogProbe {
    pub account: AccountId,
    pub generation: u64,
    pub query: ModelCatalogQuery,
    pub previous: Option<ModelCatalogQueryCache>,
    pub cancellation: CancellationToken,
}
