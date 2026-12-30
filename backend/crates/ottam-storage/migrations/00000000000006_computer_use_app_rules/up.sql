-- Each app the user answered "Always allow" or a lasting deny for, by bundle
-- id. Ottam's own apps and the terminals' default deny are core constants,
-- not rows; a row here overrides a default but never Ottam's own deny.
CREATE TABLE computer_use_app_rules (
    bundle_id TEXT PRIMARY KEY NOT NULL,
    rule TEXT NOT NULL CHECK (rule IN ('allow', 'deny')),
    decided_at BIGINT NOT NULL CHECK (decided_at >= 0)
);
