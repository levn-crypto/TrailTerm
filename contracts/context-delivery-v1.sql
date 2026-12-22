-- Phase 0 P0-08 Context review and delivery attempt state tables (v1).
-- Separates context review revisions from delivery attempts; enforces explicit
-- state transitions and idempotency keys without claiming cross-process exactly-once.
PRAGMA foreign_keys = ON;

CREATE TABLE context_packages (
    context_id TEXT NOT NULL,
    context_revision INTEGER NOT NULL CHECK (context_revision >= 1),
    workspace_id TEXT NOT NULL,
    snapshot_id TEXT NOT NULL,
    source_manifest_hash TEXT NOT NULL,
    auth_revision INTEGER NOT NULL CHECK (auth_revision >= 0),
    content_hash TEXT NOT NULL,
    review_state TEXT NOT NULL CHECK (review_state IN ('DRAFT', 'REVIEWED', 'SUPERSEDED')),
    budget_mode TEXT NOT NULL CHECK (budget_mode IN ('reported', 'estimated', 'package_only')),
    estimated INTEGER NOT NULL CHECK (estimated IN (0, 1)),
    tokenizer_id TEXT NOT NULL,
    estimator_version TEXT NOT NULL,
    token_budget INTEGER NOT NULL CHECK (token_budget >= 0),
    tokens_used INTEGER NOT NULL CHECK (tokens_used >= 0),
    degraded INTEGER NOT NULL CHECK (degraded IN (0, 1)),
    payload_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    reviewed_at TEXT,
    PRIMARY KEY (context_id, context_revision)
);

CREATE INDEX context_packages_workspace ON context_packages (workspace_id, context_id, context_revision);

CREATE TABLE delivery_attempts (
    attempt_id TEXT PRIMARY KEY NOT NULL,
    idempotency_key TEXT NOT NULL UNIQUE,
    context_id TEXT NOT NULL,
    context_revision INTEGER NOT NULL,
    content_hash TEXT NOT NULL,
    session_id TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    auth_revision INTEGER NOT NULL CHECK (auth_revision >= 0),
    transport_mode TEXT NOT NULL CHECK (transport_mode IN ('structured', 'pty', 'manual')),
    state TEXT NOT NULL CHECK (state IN ('PREPARED', 'DISPATCHING', 'CONFIRMED', 'FAILED', 'UNKNOWN', 'CANCELLED')),
    transport_written INTEGER NOT NULL DEFAULT 0 CHECK (transport_written IN (0, 1)),
    confirmation_source TEXT,
    protocol_message_id TEXT,
    error_code TEXT,
    error_message TEXT,
    user_confirmed_resend INTEGER NOT NULL DEFAULT 0 CHECK (user_confirmed_resend IN (0, 1)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY (context_id, context_revision)
        REFERENCES context_packages (context_id, context_revision)
);

CREATE INDEX delivery_attempts_context ON delivery_attempts (context_id, context_revision, session_id);
CREATE INDEX delivery_attempts_state ON delivery_attempts (state, session_id);
