//! Start a standalone loopback peer with the model registry compiled into this project.

#[path = "../tests/support/provider_inventory.rs"]
mod provider_inventory;

use pl_provider_fixture::providers::{Behavior, ProviderServer, TOKEN};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let port = std::env::args().nth(1).map(|arg| arg.parse()).transpose()?;
    let deployments = provider_inventory::deployments(Behavior::Text);
    let server =
        ProviderServer::start(provider_inventory::provider_set(&deployments), port).await?;
    println!("Fixture credential {TOKEN}");
    for deployment in &deployments {
        let id = deployment.template.id.as_str();
        let url = server.endpoint(id).expect("configured local provider");
        let models = deployment
            .models
            .iter()
            .map(|model| model.spec.metadata.model_id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        println!("{id}  {url}  {models}");
    }
    tokio::signal::ctrl_c().await?;
    server.shutdown().await?.verify()?;
    Ok(())
}
