ALTER TABLE providers ADD COLUMN created_at TEXT NOT NULL DEFAULT '';
UPDATE providers SET created_at=updated_at WHERE created_at='';
