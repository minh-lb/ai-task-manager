-- Durable saga start and completion markers. A crash never authorizes another provisioner.
ALTER TABLE executions ADD COLUMN provisioning_token TEXT;
ALTER TABLE executions ADD COLUMN provisioned_at TEXT;
CREATE UNIQUE INDEX execution_provisioning_token ON executions(provisioning_token)
  WHERE provisioning_token IS NOT NULL;
