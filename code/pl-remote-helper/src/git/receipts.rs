//! A foreground helper belongs to exactly one transport. A stream reset can
//! query that connection's result. A fresh connection has no recovery authority.
use super::{ExecutionError, Executor, Request};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

const LIMIT: usize = 32;
type Outcome = Result<Vec<u8>, ExecutionError>;
struct Receipt {
    id: u64,
    result: watch::Receiver<Option<Outcome>>,
}

#[derive(Default, Clone)]
pub(crate) struct Receipts(Arc<Mutex<VecDeque<Receipt>>>);

impl Receipts {
    pub(crate) async fn handle(&self, path: &str, bytes: &[u8], executor: &Executor) -> Outcome {
        let invalid = |e: serde_json::Error| ExecutionError::InvalidInput(e.to_string());
        let mut result = if path == "/git" {
            let (id, request): (u64, Request) = serde_json::from_slice(bytes).map_err(invalid)?;
            let (tx, rx) = watch::channel(None);
            {
                let mut table = self
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if table.iter().any(|item| item.id == id) {
                    return Err(ExecutionError::InvalidInput("duplicate Git request".into()));
                }
                if table.len() == LIMIT {
                    let completed = table
                        .iter()
                        .position(|entry| entry.result.borrow().is_some())
                        .ok_or_else(|| {
                            ExecutionError::InvalidInput("Git operation capacity reached".into())
                        })?;
                    table.remove(completed);
                }
                table.push_back(Receipt {
                    id,
                    result: rx.clone(),
                });
            }
            let owner = executor.clone();
            executor.inner.tasks.spawn(async move {
                let outcome = owner.native_git(request).await.and_then(|reply| {
                    let bytes = serde_json::to_vec(&reply)
                        .map_err(|e| ExecutionError::Protocol(e.to_string()))?;
                    if bytes.len() > crate::stream::DESCRIPTOR_LIMIT {
                        return Err(ExecutionError::Protocol(
                            "Git result exceeds transport limit".into(),
                        ));
                    }
                    Ok(bytes)
                });
                tx.send_replace(Some(outcome));
            });
            rx
        } else {
            let id: u64 = serde_json::from_slice(bytes).map_err(invalid)?;
            let table = self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            table
                .iter()
                .find(|item| item.id == id)
                .ok_or_else(unknown)?
                .result
                .clone()
        };
        result
            .wait_for(Option::is_some)
            .await
            .map_err(|_| unknown())?
            .clone()
            .ok_or_else(unknown)?
    }
}

fn unknown() -> ExecutionError {
    ExecutionError::Disconnected("Git outcome unknown".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::Action;
    use pl_git::{Commit, Init, Operation};

    #[tokio::test]
    async fn lost_commit_result_is_observed_without_replaying_on_a_new_connection() {
        let dir = tempfile::tempdir().unwrap();
        let executor = Executor::local().unwrap();
        let root = dir.path().to_str().unwrap().to_owned();
        let target = executor.path(&root).unwrap();
        executor
            .git(
                &target,
                Action::Tool(Operation::Init(Init {
                    initial_branch: None,
                })),
            )
            .await
            .unwrap()
            .unwrap();
        let mut config = std::fs::OpenOptions::new()
            .append(true)
            .open(dir.path().join(".git/config"))
            .unwrap();
        std::io::Write::write_all(
            &mut config,
            b"\n[user]\n name = Test\n email = test@example.org\n",
        )
        .unwrap();
        let table = Receipts::default();
        let request = Request {
            root,
            operation: Action::Tool(Operation::Commit(Commit {
                message: "once".into(),
                allow_empty: true,
            })),
        };
        let bytes = serde_json::to_vec(&(7u64, request)).unwrap();
        let result = table.handle("/git", &bytes, &executor).await.unwrap();
        let reply: super::super::Reply = serde_json::from_slice(&result).unwrap();
        let crate::git::Response::Tool(data) = reply.unwrap() else {
            panic!()
        };
        assert_eq!(
            table.handle("/git/result", b"7", &executor).await.unwrap(),
            result
        );
        assert!(table.handle("/git", &bytes, &executor).await.is_err());
        assert!(
            Receipts::default()
                .handle("/git/result", b"7", &executor)
                .await
                .is_err()
        );
        let current = pl_git::Checkout::open(dir.path())
            .unwrap()
            .head_id()
            .unwrap()
            .unwrap();
        assert_eq!(current.to_string(), data["commit"]);
    }
}
