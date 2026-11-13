-- Phase 2: prospective memory — what the user said they would do, and when to bring it up
-- (docs/system-design/13-data-model.md §8).
--
-- The intention itself is an ordinary belief (predicate `intends`, about the owner); this table
-- adds the trigger and its status. Triggers: {"due": "<RFC 3339>"} (time) and/or
-- {"project": "<name>"} / {"entity": "<name>"} (it comes up). No trigger means "whenever relevant".
create table intention (
  tenant_id        uuid not null,
  intention_id     uuid not null default uuidv7(),
  claim_id         uuid not null,              -- the claim that opened it; the belief follows from it
  trigger          jsonb not null default '{}',
  status           text not null default 'open' check (status in ('open', 'done', 'cancelled')),
  surfaced_count   int  not null default 0,
  last_surfaced_at timestamptz,
  created_at       timestamptz not null default now(),
  closed_at        timestamptz,
  primary key (tenant_id, intention_id),
  unique (tenant_id, claim_id),
  foreign key (tenant_id, claim_id) references claim
);

alter table intention enable row level security;
alter table intention force row level security;
create policy tenant_isolation on intention using (tenant_id = current_setting('orbit.tenant_id', true)::uuid);
