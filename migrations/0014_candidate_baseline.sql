-- Baseline hashes come from exact approved raw blobs during manager provisioning.
ALTER TABLE execution_repositories ADD COLUMN base_manifest_json TEXT CHECK(base_manifest_json IS NULL OR json_valid(base_manifest_json));
ALTER TABLE execution_repositories ADD COLUMN base_manifest_hash TEXT CHECK(base_manifest_hash IS NULL OR length(base_manifest_hash)=64);
CREATE TRIGGER repo_base_manifest_guard BEFORE UPDATE OF base_manifest_json,base_manifest_hash ON execution_repositories
WHEN (NEW.base_manifest_json IS NULL)!=(NEW.base_manifest_hash IS NULL)
 OR (OLD.base_manifest_json IS NOT NULL AND (NEW.base_manifest_json IS NOT OLD.base_manifest_json OR NEW.base_manifest_hash IS NOT OLD.base_manifest_hash))
 OR (OLD.base_manifest_json IS NULL AND NEW.base_manifest_json IS NOT NULL AND (OLD.provisioning_status!='PENDING' OR NEW.provisioning_status!='CREATED'))
BEGIN SELECT RAISE(ABORT,'repository baseline manifest immutable'); END;
CREATE TRIGGER repo_base_manifest_insert_guard BEFORE INSERT ON execution_repositories
WHEN NEW.base_manifest_json IS NOT NULL OR NEW.base_manifest_hash IS NOT NULL
BEGIN SELECT RAISE(ABORT,'repository baseline requires provisioning proof'); END;
CREATE TRIGGER artifact_bytes_immutable BEFORE UPDATE ON artifacts
BEGIN SELECT RAISE(ABORT,'artifact metadata immutable'); END;
CREATE TRIGGER evidence_no_update BEFORE UPDATE ON evidence
BEGIN SELECT RAISE(ABORT,'evidence immutable'); END;
CREATE TRIGGER evidence_no_delete BEFORE DELETE ON evidence
BEGIN SELECT RAISE(ABORT,'evidence immutable'); END;
CREATE TRIGGER criterion_evidence_no_update BEFORE UPDATE ON criterion_evidence
BEGIN SELECT RAISE(ABORT,'criterion evidence immutable'); END;
CREATE TRIGGER criterion_evidence_no_delete BEFORE DELETE ON criterion_evidence
BEGIN SELECT RAISE(ABORT,'criterion evidence immutable'); END;
CREATE TRIGGER acceptance_no_update BEFORE UPDATE ON manual_acceptances
BEGIN SELECT RAISE(ABORT,'acceptance immutable'); END;
CREATE TRIGGER acceptance_no_delete BEFORE DELETE ON manual_acceptances
BEGIN SELECT RAISE(ABORT,'acceptance immutable'); END;
