-- An instance's layout is fixed at creation, so nothing reads whether it has
-- run. Startup retires the baseline's unused seeds by reading
-- conversation_runs and agent_sessions directly (agent::seed_retirement).
DROP TRIGGER claim_run_agent_instance;
DROP TRIGGER claim_session_agent_instance;
ALTER TABLE agent_instances DROP COLUMN claimed_at;
