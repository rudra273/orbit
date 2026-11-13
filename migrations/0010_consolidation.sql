-- Phase 2: consolidation by connected AI clients (docs/architecture/07-consolidation.md §5).
--
-- Orbit picks candidates mechanically; a connected AI judges them; Orbit validates the answer
-- and stores it. Inferred links only rank memories: they are never served as facts.

-- A batch of candidates handed to a client.
create table consolidation_task (
  tenant_id  uuid not null,
  task_id    uuid not null default uuidv7(),
  kind       text not null check (kind in ('associate', 'entity')),
  pairs      jsonb not null,                    -- [[a_id, b_id], …]
  client     text not null,
  created_at timestamptz not null default now(),
  done_at    timestamptz,
  primary key (tenant_id, task_id)
);

-- Every judgement, including "unrelated", so a pair is never asked twice.
create table consolidation_judgment (
  tenant_id     uuid not null,
  kind          text not null,
  a_id          uuid not null,
  b_id          uuid not null,
  verdict       text not null check (verdict in ('related', 'unrelated', 'same', 'different', 'unsure')),
  statement_tpl text,                           -- for related: one sentence, handle-locked, citing both beliefs
  client        text not null,
  derivation_id uuid not null references derivation,
  created_at    timestamptz not null default now(),
  primary key (tenant_id, kind, a_id, b_id)
);

alter table consolidation_task     enable row level security;
alter table consolidation_task     force row level security;
alter table consolidation_judgment enable row level security;
alter table consolidation_judgment force row level security;
create policy tenant_isolation on consolidation_task     using (tenant_id = current_setting('orbit.tenant_id', true)::uuid);
create policy tenant_isolation on consolidation_judgment using (tenant_id = current_setting('orbit.tenant_id', true)::uuid);
