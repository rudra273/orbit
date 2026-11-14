-- Phase 1: segmentation and salience (docs/architecture/06-memory-formation.md §3 and §6).
--
-- A conversation is cut into episodes where its topic changes. Each episode has a salience and
-- a processing tier, and extraction works through episodes: the most salient first, the raw
-- tier only once it is promoted. Episodes are derived state: dropping these rows and reading the
-- ledger again rebuilds them, apart from what extraction has already processed.

alter table episode
  add column seq_from      int,                       -- first and last evidence of the source in it
  add column seq_to        int,
  add column boundary      text not null default 'start'
                           check (boundary in ('start', 'time_gap', 'topic_shift', 'length', 'reported')),
  add column done_seq      int,                       -- every turn up to here has been through extraction
  add column promoted_tier smallint check (promoted_tier between 0 and 2),
  add column promoted_at   timestamptz;               -- recalled, so worth more processing

create unique index episode_source_start on episode (tenant_id, source_id, seq_from) where level = 'episode';
create index episode_queue on episode (tenant_id, tier desc, salience desc)
  where level = 'episode' and done_seq < seq_to;
create index evidence_episode on evidence (tenant_id, episode_id);

-- Salience of each conversation turn, and the features that produced it (for fitting weights).
create table turn_salience (
  tenant_id   uuid   not null,
  evidence_id uuid   not null,
  score       real   not null,
  features    text[] not null default '{}',
  primary key (tenant_id, evidence_id),
  foreign key (tenant_id, evidence_id) references evidence
);

-- Topic boundaries reported by connected AIs during extraction: the turn that starts a new topic.
-- A judgement, not derived from the ledger alone, so it is kept when episodes are rebuilt.
create table episode_boundary (
  tenant_id  uuid not null,
  source_id  uuid not null,
  seq        int  not null,
  client     text not null,
  created_at timestamptz not null default now(),
  primary key (tenant_id, source_id, seq),
  foreign key (tenant_id, source_id) references source
);

alter table turn_salience    enable row level security;
alter table turn_salience    force row level security;
alter table episode_boundary enable row level security;
alter table episode_boundary force row level security;
create policy tenant_isolation on turn_salience    using (tenant_id = current_setting('orbit.tenant_id', true)::uuid);
create policy tenant_isolation on episode_boundary using (tenant_id = current_setting('orbit.tenant_id', true)::uuid);

-- Under a grant: a turn's salience is visible with its turn; reported boundaries are Orbit's own
-- working state.
grant select on turn_salience to orbit_client;
create policy grant_mask on turn_salience as restrictive for all to orbit_client
  using (orbit_evidence_admitted(tenant_id, evidence_id));
create policy grant_mask on episode_boundary as restrictive for all to orbit_client using (false);
