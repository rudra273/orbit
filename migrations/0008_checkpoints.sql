-- Phase 2: working memory — where work on a project stands, written by the agent doing it.
--
-- A checkpoint is a handoff note between agents and sessions. Its words are also stored as
-- evidence (integrity `agent`), so they are searchable and erasable like everything else; this
-- table only indexes the latest notes per project. Decisions in it are the agent's account, not
-- the user's: they become beliefs only through the user's own words.
create table checkpoint (
  tenant_id     uuid not null,
  checkpoint_id uuid not null default uuidv7(),
  project_id    uuid,
  client        text not null,
  summary       text not null,
  next_steps    jsonb not null default '[]',
  decisions     jsonb not null default '[]',
  artefacts     jsonb not null default '[]',
  evidence_id   uuid not null,
  created_at    timestamptz not null default now(),
  primary key (tenant_id, checkpoint_id),
  foreign key (tenant_id, project_id) references entity (tenant_id, entity_id),
  foreign key (tenant_id, evidence_id) references evidence (tenant_id, evidence_id)
);
create index checkpoint_latest on checkpoint (tenant_id, project_id, created_at desc);

alter table checkpoint enable row level security;
alter table checkpoint force row level security;
create policy tenant_isolation on checkpoint using (tenant_id = current_setting('orbit.tenant_id', true)::uuid);
