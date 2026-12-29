-- Imported skills are immutable UTF-8 text, never an executable extension or path.
CREATE TABLE skill_contents (
  content_hash TEXT PRIMARY KEY CHECK(length(content_hash)=64),
  content TEXT NOT NULL CHECK(length(CAST(content AS BLOB)) BETWEEN 1 AND 65536)
);
CREATE TRIGGER skill_content_no_update BEFORE UPDATE ON skill_contents BEGIN SELECT RAISE(ABORT,'skill content immutable'); END;
CREATE TRIGGER skill_content_no_delete BEFORE DELETE ON skill_contents BEGIN SELECT RAISE(ABORT,'skill content immutable'); END;
CREATE TRIGGER skill_version_content_required BEFORE INSERT ON skill_versions WHEN NEW.trusted_content_ref <> 'sha256:' || NEW.content_hash OR NOT EXISTS(SELECT 1 FROM skill_contents WHERE content_hash=NEW.content_hash) BEGIN SELECT RAISE(ABORT,'trusted skill content required'); END;
