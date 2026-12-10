//! 应用拥有活动会话代次；成员资源只由各自会话登记。
//!
//! 唯一的 [`SessionTable`] 属于 `pl-studio-session`：代次生命周期、计划登记与「先检查后
//! 提交」的安装顺序都在那里。本模块只把 Runtime 的会话代次接到该表的窄合同上，不复制表，
//! 也不新增第二份代次状态。
use std::sync::Arc;

use crate::SessionId;
use any_agent::thread::AgentHost;

use super::{SessionPhase, SessionRuntime};
use crate::thread_assembler::{
    AssignmentAdmission, AssignmentGuard, SessionAssignment, ThreadAssemblyError,
};
use pl_studio_session::{
    AssignmentAdmission as GenerationAdmission, AssignmentSlot, SessionGeneration,
};

pub(crate) type SessionTable = pl_studio_session::SessionTable<SessionRuntime>;
pub(crate) type WeakSessionTable = pl_studio_session::WeakSessionTable<SessionRuntime>;

impl SessionGeneration for SessionRuntime {
    type Assignment = SessionAssignment;
    type Error = ThreadAssemblyError;

    fn open(id: SessionId) -> Self {
        SessionRuntime::open(id)
    }

    fn incarnation(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    fn phase(&self) -> SessionPhase {
        SessionRuntime::phase(self)
    }

    fn slot(&self) -> Box<dyn AssignmentSlot<Self::Assignment, Self::Error> + '_> {
        Box::new(self.lock_assignment())
    }

    fn hosts(&self, thread_id: &str) -> bool {
        SessionRuntime::hosts(self, thread_id)
    }

    fn observed_threads(&self) -> Vec<(String, AgentHost)> {
        SessionRuntime::observed_threads(self)
    }

    fn close(
        &self,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Vec<(String, Arc<ThreadAssemblyError>)>> + Send + '_>,
    > {
        Box::pin(async move { self.close_session().await.iter().cloned().collect() })
    }

    fn closed() -> Self::Error {
        ThreadAssemblyError::Closed
    }
}

impl AssignmentSlot<SessionAssignment, ThreadAssemblyError> for AssignmentGuard<'_> {
    fn admission(
        &mut self,
        assignment: &SessionAssignment,
    ) -> GenerationAdmission<ThreadAssemblyError> {
        match AssignmentGuard::admission(&*self, assignment) {
            AssignmentAdmission::Ready => GenerationAdmission::Ready,
            AssignmentAdmission::Skipping => GenerationAdmission::Skipping,
            AssignmentAdmission::Rejected(error) => GenerationAdmission::Rejected(error),
        }
    }

    fn accepts(&mut self, assignment: &SessionAssignment) -> Result<(), ThreadAssemblyError> {
        AssignmentGuard::accepts(&*self, assignment)
    }

    fn commit(&mut self, assignment: &SessionAssignment) {
        AssignmentGuard::commit(self, assignment)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};

    use super::*;

    fn session_id(value: &str) -> SessionId {
        SessionId::new(value).expect("valid session id")
    }

    fn observation_assignment() -> SessionAssignment {
        use futures::FutureExt;
        SessionAssignment::observation(
            |_, _, _| {},
            |_, _| async { Ok(()) }.boxed(),
            None,
            |_, _, _| async { Ok(()) }.boxed(),
            |_| async { Ok(()) }.boxed(),
        )
    }

    fn install_observation(session: &SessionRuntime) -> Result<(), ThreadAssemblyError> {
        use futures::FutureExt;
        session.observe_assembly(
            |_, _, _| {},
            |_, _| async { Ok(()) }.boxed(),
            None,
            |_, _, _| async { Ok(()) }.boxed(),
            |_| async { Ok(()) }.boxed(),
        )
    }

    #[test]
    fn closing_generation_is_not_reused() {
        let table = SessionTable::new();
        let id = session_id("closing");
        let session = table.materialize(&id).unwrap();
        session.test_enter_closing();
        assert!(matches!(
            table.materialize(&id),
            Err(ThreadAssemblyError::Closed)
        ));
        assert_eq!(table.get(&id).unwrap().phase(), SessionPhase::Closing);
    }

    #[tokio::test]
    async fn closed_generation_reopen_receives_registered_assignment() {
        let table = SessionTable::new();
        table.push_assignment(observation_assignment()).unwrap();
        let id = session_id("replaced");
        let first = table.materialize(&id).unwrap();
        assert!(first.test_has_observation());
        assert!(first.close_session().await.is_empty());
        assert_eq!(first.phase(), SessionPhase::Closed);
        let second = table.materialize(&id).unwrap();
        assert_eq!(second.phase(), SessionPhase::Open);
        assert!(!Arc::ptr_eq(&first.0, &second.0));
        assert!(
            second.test_has_observation(),
            "reopened generation must receive plans registered for its SessionId"
        );
    }

    #[test]
    fn rejected_assignment_writes_nothing_and_is_not_registered() {
        let table = SessionTable::new();
        table
            .push_assignment(SessionAssignment::child_factory(
                crate::thread_assembler::children::TestChildFactory,
            ))
            .unwrap();
        let first = session_id("session-a");
        let second = session_id("session-b");
        let left = table.materialize(&first).unwrap();
        let right = table.materialize(&second).unwrap();
        install_observation(&left).unwrap();
        let error = table
            .push_assignment(observation_assignment())
            .expect_err("one generation already has observation");
        assert!(matches!(error, ThreadAssemblyError::Closed));
        assert!(left.test_has_observation());
        assert!(left.test_has_child_factory());
        assert!(!right.test_has_observation());
        assert!(right.test_has_child_factory());
        let late = table.materialize(&session_id("session-c")).unwrap();
        assert!(!late.test_has_observation());
        assert!(late.test_has_child_factory());
    }

    #[test]
    fn concurrent_assignments_do_not_overwrite_each_other() {
        let table = SessionTable::new();
        let id = session_id("shared");
        table.materialize(&id).unwrap();
        let barrier = Arc::new(Barrier::new(2));
        let observation = {
            let table = table.clone();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                table.push_assignment(observation_assignment())
            })
        };
        let factory = {
            let table = table.clone();
            std::thread::spawn(move || {
                barrier.wait();
                table.push_assignment(SessionAssignment::child_factory(
                    crate::thread_assembler::children::TestChildFactory,
                ))
            })
        };
        assert!(observation.join().expect("observation thread").is_ok());
        assert!(factory.join().expect("factory thread").is_ok());
        let session = table.get(&id).unwrap();
        assert!(session.test_has_observation());
        assert!(session.test_has_child_factory());
        let later = table.materialize(&session_id("later")).unwrap();
        assert!(later.test_has_observation());
        assert!(later.test_has_child_factory());
    }

    #[test]
    fn concurrent_materialize_publishes_one_generation() {
        let table = SessionTable::new();
        let id = session_id("shared");
        let barrier = Arc::new(Barrier::new(2));
        let left = {
            let table = table.clone();
            let id = id.clone();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                table.materialize(&id).unwrap()
            })
        };
        let right = std::thread::spawn(move || {
            barrier.wait();
            table.materialize(&id).unwrap()
        });
        let left = left.join().expect("left materialize");
        let right = right.join().expect("right materialize");
        assert!(Arc::ptr_eq(&left.0, &right.0));
    }

    #[test]
    fn closing_table_does_not_publish_or_register() {
        let table = SessionTable::new();
        let _published = table.begin_close();
        let id = session_id("late");
        assert!(matches!(
            table.materialize(&id),
            Err(ThreadAssemblyError::Closed)
        ));
        assert!(table.get(&id).is_none());
        assert!(matches!(
            table.push_assignment(observation_assignment()),
            Err(ThreadAssemblyError::Closed)
        ));
    }
}
