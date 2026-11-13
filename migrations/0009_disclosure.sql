-- Phase 2: the disclosure log, for the Echo Guard (docs/architecture/07-consolidation.md §4).
--
-- What Orbit served, and when. An assistant claim that matches a belief served shortly before is
-- an echo: Orbit's own output coming back, which must not corroborate itself into a fact.
create table disclosure (
  tenant_id  uuid not null,
  belief_id  uuid not null,
  served_at  timestamptz not null default now(),
  primary key (tenant_id, belief_id, served_at),
  foreign key (tenant_id, belief_id) references belief (tenant_id, belief_id)
);
create index disclosure_recent on disclosure (tenant_id, served_at desc);

alter table disclosure enable row level security;
alter table disclosure force row level security;
create policy tenant_isolation on disclosure using (tenant_id = current_setting('orbit.tenant_id', true)::uuid);
