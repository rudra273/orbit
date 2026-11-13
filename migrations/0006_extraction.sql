-- Phase 1: extraction by connected AI clients, and the owner's review queue.
--
-- Orbit holds no model of its own for extraction (owner's decision, 2026-11-13). A connected AI
-- asks for the next unprocessed stretch of a conversation, proposes claims with exact quotes,
-- and Orbit verifies every quote before admitting anything.

-- How far extraction has got in each source, and who is working on it now.
create table extraction_progress (
  tenant_id     uuid   not null,
  source_id     uuid   not null,
  done_seq      int    not null default -1,      -- every turn with seq <= done_seq has been processed
  task_id       uuid,                            -- the task handed out, while leased
  task_from_seq int,
  task_to_seq   int,
  leased_until  timestamptz,
  leased_to     text,                            -- the client that took the task
  updated_at    timestamptz not null default now(),
  primary key (tenant_id, source_id),
  foreign key (tenant_id, source_id) references source
);

-- What revision could not settle alone: disputes and corrections from weaker sources.
create table review_item (
  tenant_id   uuid not null,
  review_id   uuid not null default uuidv7(),
  claim_id    uuid not null,
  version_key uuid not null,                     -- the belief version it concerns
  reason      text not null check (reason in ('dispute', 'weak_correction')),
  created_at  timestamptz not null default now(),
  resolved_at timestamptz,
  resolution  text,
  primary key (tenant_id, review_id),
  unique (tenant_id, claim_id, version_key, reason),
  foreign key (tenant_id, claim_id) references claim
);

alter table extraction_progress enable row level security;
alter table extraction_progress force row level security;
alter table review_item         enable row level security;
alter table review_item         force row level security;
create policy tenant_isolation on extraction_progress using (tenant_id = current_setting('orbit.tenant_id', true)::uuid);
create policy tenant_isolation on review_item         using (tenant_id = current_setting('orbit.tenant_id', true)::uuid);

-- Erasure reaches claims too: a claim anchored only in erased evidence is retracted, and its
-- beliefs are recomputed by the engine on the next revision of that slot.
create or replace function evidence_erase_derived() returns trigger language plpgsql as $$
begin
  delete from evidence_embedding where tenant_id = new.tenant_id and evidence_id = new.evidence_id;
  delete from evidence_search    where tenant_id = new.tenant_id and evidence_id = new.evidence_id;
  update claim c set retracted_at = now(), retract_reason = 'evidence_erased'
   where c.tenant_id = new.tenant_id and c.retracted_at is null
     and exists (select 1 from claim_anchor a where a.tenant_id = c.tenant_id and a.claim_id = c.claim_id
                  and a.evidence_id = new.evidence_id and a.role = 'content')
     and not exists (select 1 from claim_anchor a join evidence e using (tenant_id, evidence_id)
                      where a.tenant_id = c.tenant_id and a.claim_id = c.claim_id and a.role = 'content'
                        and e.erased_at is null and e.evidence_id <> new.evidence_id);
  return new;
end $$;
