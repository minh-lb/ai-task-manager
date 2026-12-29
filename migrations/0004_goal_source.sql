-- Origin is independent from the immutable approval envelope; fixture proposals cannot authorize real execution.
ALTER TABLE goal_versions ADD COLUMN source TEXT NOT NULL DEFAULT 'manual'
  CHECK(source IN ('manual','development_fixture','pi'));
CREATE TRIGGER no_fixture_goal_approval BEFORE INSERT ON goal_approvals
WHEN EXISTS(SELECT 1 FROM goal_versions WHERE id=NEW.goal_id AND source='development_fixture')
BEGIN SELECT RAISE(ABORT,'development fixture cannot authorize execution'); END;
ALTER TABLE tasks ADD COLUMN scope_feedback TEXT;
