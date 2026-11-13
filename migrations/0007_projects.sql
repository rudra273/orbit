-- Phase 2: binding repositories and folders to projects (docs/architecture/09-project-memory.md §4).
--
-- MCP 2026-07-28 no longer lets a server ask for workspace roots, so clients pass hints and
-- Orbit resolves them. Several fingerprints may bind to one project.
create table project_binding (
  tenant_id   uuid not null,
  kind        text not null check (kind in ('git_remote', 'root_commit', 'folder')),
  fingerprint text not null,                 -- normalised: lower case, no trailing ".git" or "/"
  project_id  uuid not null,                 -- an entity of type `project`
  created_at  timestamptz not null default now(),
  primary key (tenant_id, kind, fingerprint),
  foreign key (tenant_id, project_id) references entity (tenant_id, entity_id)
);

alter table project_binding enable row level security;
alter table project_binding force row level security;
create policy tenant_isolation on project_binding using (tenant_id = current_setting('orbit.tenant_id', true)::uuid);
