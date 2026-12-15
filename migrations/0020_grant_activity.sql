-- Authenticated MCP requests, separate from credential issuance and rotation.
alter table access_grant add column last_activity_at timestamptz;
