ALTER TABLE agent_instances ADD COLUMN claimed_at BIGINT;

CREATE TRIGGER claim_run_agent_instance AFTER INSERT ON conversation_runs BEGIN
    UPDATE agent_instances SET claimed_at = COALESCE(claimed_at, NEW.queued_at)
    WHERE id = NEW.engine_id;
END;

CREATE TRIGGER claim_session_agent_instance AFTER INSERT ON agent_sessions BEGIN
    UPDATE agent_instances SET claimed_at = COALESCE(claimed_at, NEW.created_at)
    WHERE id = NEW.engine_id;
END;
