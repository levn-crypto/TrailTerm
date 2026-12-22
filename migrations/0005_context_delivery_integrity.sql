-- Upgrade an existing or freshly created context-delivery-v1 database.
-- The migration runner rolls back the transaction on the first error.
PRAGMA foreign_keys = ON;
BEGIN IMMEDIATE;

ALTER TABLE delivery_attempts ADD COLUMN allow_stale INTEGER NOT NULL DEFAULT 0
    CHECK (allow_stale IN (0, 1));

-- Validate the legacy rows before installing guards. Existing compatible rows keep
-- their IDs, revisions, confirmation state and idempotency keys.
CREATE TEMP TABLE delivery_upgrade_check (valid INTEGER NOT NULL CHECK (valid = 1));

INSERT INTO delivery_upgrade_check
SELECT NOT EXISTS (
    SELECT 1 FROM delivery_attempts a
    LEFT JOIN context_packages p USING (context_id, context_revision)
    WHERE p.context_id IS NULL OR p.workspace_id <> a.workspace_id
       OR p.auth_revision <> a.auth_revision OR p.content_hash <> a.content_hash
       OR (a.state IN ('PREPARED', 'FAILED', 'CANCELLED') AND a.transport_written <> 0)
       OR (a.state = 'CONFIRMED' AND NOT COALESCE(
            (a.transport_mode = 'structured' AND a.transport_written = 1
             AND a.confirmation_source = 'protocol_ack' AND length(a.protocol_message_id) > 0)
            OR (a.transport_mode IN ('pty', 'manual')
                AND a.confirmation_source = 'user_manual_confirm'), 0))
);

DROP TABLE delivery_upgrade_check;

CREATE UNIQUE INDEX delivery_attempts_one_active ON delivery_attempts (context_id, context_revision, session_id)
    WHERE state IN ('PREPARED', 'DISPATCHING');

CREATE TRIGGER context_package_revision_guard
BEFORE UPDATE ON context_packages
WHEN NEW.context_id IS NOT OLD.context_id
  OR NEW.context_revision IS NOT OLD.context_revision
  OR NEW.workspace_id IS NOT OLD.workspace_id
  OR NEW.snapshot_id IS NOT OLD.snapshot_id
  OR NEW.source_manifest_hash IS NOT OLD.source_manifest_hash
  OR NEW.auth_revision IS NOT OLD.auth_revision
  OR NEW.content_hash IS NOT OLD.content_hash
  OR NEW.payload_json IS NOT OLD.payload_json
  OR NEW.budget_mode IS NOT OLD.budget_mode
  OR NEW.estimated IS NOT OLD.estimated
  OR NEW.tokenizer_id IS NOT OLD.tokenizer_id
  OR NEW.estimator_version IS NOT OLD.estimator_version
  OR NEW.token_budget IS NOT OLD.token_budget
  OR NEW.tokens_used IS NOT OLD.tokens_used
  OR NEW.degraded IS NOT OLD.degraded
  OR NEW.created_at IS NOT OLD.created_at
  OR (NEW.review_state IS NOT OLD.review_state AND NOT (
      (OLD.review_state = 'DRAFT' AND NEW.review_state IN ('REVIEWED', 'SUPERSEDED'))
      OR (OLD.review_state = 'REVIEWED' AND NEW.review_state = 'SUPERSEDED')
  ))
BEGIN
    SELECT RAISE(ABORT, 'context revisions are immutable');
END;

CREATE TRIGGER delivery_attempt_insert_guard
BEFORE INSERT ON delivery_attempts
BEGIN
    SELECT CASE WHEN NEW.state <> 'PREPARED' OR NEW.transport_written <> 0
        OR NEW.confirmation_source IS NOT NULL OR NEW.protocol_message_id IS NOT NULL
        OR NEW.error_code IS NOT NULL OR NEW.error_message IS NOT NULL
        THEN RAISE(ABORT, 'delivery must start prepared') END;
    SELECT CASE WHEN NOT EXISTS (
        SELECT 1 FROM context_packages p
        WHERE p.context_id = NEW.context_id AND p.context_revision = NEW.context_revision
          AND p.workspace_id = NEW.workspace_id AND p.auth_revision = NEW.auth_revision
          AND p.content_hash = NEW.content_hash AND p.review_state = 'REVIEWED'
    ) THEN RAISE(ABORT, 'delivery requires its bound reviewed revision') END;
    SELECT CASE WHEN NEW.user_confirmed_resend = 0 AND EXISTS (
        SELECT 1 FROM delivery_attempts a
        WHERE a.context_id = NEW.context_id AND a.context_revision = NEW.context_revision
          AND a.session_id = NEW.session_id AND a.state = 'UNKNOWN'
    ) THEN RAISE(ABORT, 'unknown delivery requires user confirmation') END;
END;

CREATE TRIGGER delivery_attempt_update_guard
BEFORE UPDATE ON delivery_attempts
BEGIN
    SELECT CASE WHEN NEW.attempt_id IS NOT OLD.attempt_id
        OR NEW.idempotency_key IS NOT OLD.idempotency_key
        OR NEW.context_id IS NOT OLD.context_id OR NEW.context_revision IS NOT OLD.context_revision
        OR NEW.content_hash IS NOT OLD.content_hash OR NEW.workspace_id IS NOT OLD.workspace_id
        OR NEW.session_id IS NOT OLD.session_id OR NEW.auth_revision IS NOT OLD.auth_revision
        OR NEW.transport_mode IS NOT OLD.transport_mode OR NEW.allow_stale IS NOT OLD.allow_stale
        OR NEW.user_confirmed_resend IS NOT OLD.user_confirmed_resend OR NEW.created_at IS NOT OLD.created_at
        OR NEW.transport_written < OLD.transport_written
        THEN RAISE(ABORT, 'delivery request binding is immutable') END;

    SELECT CASE WHEN NOT COALESCE(
        (OLD.state = 'PREPARED' AND NEW.state = 'DISPATCHING' AND NEW.transport_written = 0
         AND NEW.confirmation_source IS NULL AND NEW.protocol_message_id IS NULL
         AND NEW.error_code IS NULL AND NEW.error_message IS NULL
         AND EXISTS (SELECT 1 FROM context_packages p
             WHERE p.context_id = NEW.context_id AND p.context_revision = NEW.context_revision
               AND p.review_state = 'REVIEWED'))
        OR
        (OLD.state = 'DISPATCHING' AND NEW.state = 'DISPATCHING'
         AND NEW.confirmation_source IS NULL AND NEW.protocol_message_id IS NULL
         AND NEW.error_code IS NULL AND NEW.error_message IS NULL)
        OR
        (OLD.state IN ('PREPARED', 'DISPATCHING') AND NEW.state = 'CANCELLED' AND NEW.transport_written = 0
         AND NEW.confirmation_source IS NULL AND NEW.protocol_message_id IS NULL)
        OR
        (OLD.state = 'DISPATCHING' AND NEW.state = 'FAILED' AND NEW.transport_written = 0
         AND length(NEW.error_code) > 0 AND NEW.confirmation_source IS NULL AND NEW.protocol_message_id IS NULL)
        OR
        (OLD.state = 'DISPATCHING' AND NEW.state = 'UNKNOWN' AND NEW.protocol_message_id IS NULL
         AND NEW.confirmation_source IN ('transport_uncertain', 'crash_recovery'))
        OR
        (OLD.state IN ('DISPATCHING', 'UNKNOWN') AND NEW.state = 'CONFIRMED'
         AND NEW.error_code IS NULL AND NEW.error_message IS NULL AND (
            (NEW.transport_mode = 'structured' AND NEW.transport_written = 1
             AND NEW.confirmation_source = 'protocol_ack' AND length(NEW.protocol_message_id) > 0)
            OR (OLD.state = 'UNKNOWN' AND NEW.transport_mode IN ('pty', 'manual')
                AND NEW.confirmation_source = 'user_manual_confirm' AND NEW.protocol_message_id IS NULL)))
        , 0) THEN RAISE(ABORT, 'invalid delivery transition or receipt') END;
END;

-- REPLACE must never remove reviewed content or a previous delivery attempt.
CREATE TRIGGER context_package_no_replacement
BEFORE INSERT ON context_packages
WHEN EXISTS (SELECT 1 FROM context_packages
             WHERE context_id = NEW.context_id AND context_revision = NEW.context_revision)
BEGIN
    SELECT RAISE(ABORT, 'context revision already exists');
END;

CREATE TRIGGER delivery_attempt_no_replacement
BEFORE INSERT ON delivery_attempts
WHEN EXISTS (SELECT 1 FROM delivery_attempts
             WHERE attempt_id = NEW.attempt_id OR idempotency_key = NEW.idempotency_key
                OR (context_id = NEW.context_id AND context_revision = NEW.context_revision
                    AND session_id = NEW.session_id AND state IN ('PREPARED', 'DISPATCHING')))
BEGIN
    SELECT RAISE(ABORT, 'delivery attempt or active binding already exists');
END;

CREATE TRIGGER delivery_attempt_no_delete
BEFORE DELETE ON delivery_attempts
BEGIN
    SELECT RAISE(ABORT, 'delivery history is append-only');
END;

CREATE TRIGGER context_package_no_delete
BEFORE DELETE ON context_packages
BEGIN
    SELECT RAISE(ABORT, 'context revision history is append-only');
END;

COMMIT;
