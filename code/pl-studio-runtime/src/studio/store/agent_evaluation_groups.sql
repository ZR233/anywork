-- Schema 27 stored the account selector, not the service or supplier. A saved
-- tariff describes the model price, not which service the account actually reached.
ALTER TABLE agent_evaluations ADD COLUMN evaluation_scope TEXT NOT NULL DEFAULT '';
ALTER TABLE agent_evaluations ADD COLUMN evaluation_model_id TEXT NOT NULL DEFAULT '';
UPDATE agent_evaluations SET evaluation_scope='legacy:' || account_id, evaluation_model_id=model_id;

DROP INDEX idx_agent_evaluations_model_updated;
CREATE INDEX idx_agent_evaluations_group_updated ON agent_evaluations
    (evaluation_scope, evaluation_model_id, updated_at DESC, agent_id DESC);

-- Retain only the information necessary for CAS, original creation time, and permanent deletion.
CREATE TABLE agent_evaluation_watermarks (
    agent_id TEXT PRIMARY KEY NOT NULL,
    parent_agent_id TEXT NOT NULL,
    turn_id TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(revision > 0),
    created_at INTEGER NOT NULL
);
CREATE INDEX idx_agent_evaluation_watermarks_parent ON agent_evaluation_watermarks(parent_agent_id);

CREATE TABLE agent_evaluation_retention (
    singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
    pending INTEGER NOT NULL CHECK(pending IN (0,1)),
    last_run_at_ms INTEGER
);
INSERT INTO agent_evaluation_retention VALUES (1,0,NULL);
