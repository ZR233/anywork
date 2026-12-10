use super::StudioStore;
use pl_studio_storage::agent_evaluations::AgentEvaluations;

impl StudioStore {
    pub(crate) fn evaluations(&self) -> AgentEvaluations<'_> {
        AgentEvaluations::new(self.database())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_conflict_reports_saved_revision_and_same_content_is_unchanged() {
        let saved = AgentEvaluation {
            agent_id: "child".into(),
            parent_agent_id: "parent".into(),
            model: crate::NewThreadModelRoute {
                account_id: "account".into(),
                model_id: "model".into(),
                effort: None,
            },
            profile_id: "profile".into(),
            mode: crate::DelegationMode::Profile,
            preference: crate::DelegationPreference::Balanced,
            turn_id: "turn".into(),
            revision: 7,
            task_category: crate::AgentTaskCategory::Coding,
            outcome: crate::AgentEvaluationOutcome::Passed,
            quality: Some(4),
            instruction_following: Some(5),
            comment: "saved evaluation comment".into(),
            created_at: 1,
            updated_at: 2,
        };
        let request = |comment: &str, expected_revision| EvaluateAgentRequest {
            target: "child".into(),
            evaluation: crate::AgentEvaluationInput {
                expected_turn_id: "turn".into(),
                expected_revision,
                task_category: crate::AgentTaskCategory::Coding,
                outcome: crate::AgentEvaluationOutcome::Passed,
                quality: Some(4),
                instruction_following: Some(5),
                comment: comment.into(),
            },
        };

        let error = replay_receipt(saved.clone(), &request("changed retry comment", 0))
            .expect_err("different content for the same final Turn must conflict");
        let message = error.to_string();
        assert!(message.contains(&format!("already exists at revision {}", saved.revision)));
        assert!(!message.contains("saved evaluation comment"));

        let replay = replay_receipt(saved.clone(), &request(&saved.comment, saved.revision))
            .expect("same content may replay unchanged");
        assert_eq!(replay.write, crate::AgentEvaluationWrite::Unchanged);
        assert_eq!(replay.evaluation.revision, saved.revision);
    }
}
