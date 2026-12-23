#[path = "../tests/support/config.rs"]
mod support_config;
use support_config::config_store;
#[path = "../tests/support/environment.rs"]
mod environment;
use environment::{Environment, PROMPT};
#[path = "../tests/support/long_run.rs"]
mod long_run;
use std::time::Duration;

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let started = std::time::Instant::now();
    let mut child_steps = [209; 11];
    child_steps[10] = 208;
    assert_eq!(
        3 + child_steps.len() + child_steps.iter().sum::<usize>(),
        2_312
    );
    long_run::scenario(&child_steps, 30_000, Duration::from_secs(600)).await?;
    println!(
        "inferences=2312 elapsed_s={}",
        started.elapsed().as_secs_f64()
    );
    Ok(())
}
