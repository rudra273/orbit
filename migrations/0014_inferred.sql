-- Inferred beliefs (docs/architecture/05-memory-model.md §3.1, 07-consolidation.md §9).
--
-- Orbit finds the same choice made for several things in the user's own words or files (three
-- projects on one database); a connected AI judges whether it is a pattern; Orbit then stores its
-- own claim, speaker 'system', which revision labels `inferred`. The claim records the claims it
-- rests on, and is visible only where every one of them is.

alter table consolidation_task drop constraint consolidation_task_kind_check;
alter table consolidation_task add constraint consolidation_task_kind_check
  check (kind in ('associate', 'entity', 'induce'));

alter table review_item drop constraint review_item_reason_check;
alter table review_item add constraint review_item_reason_check
  check (reason in ('dispute', 'weak_correction', 'inference'));

-- One judgement per repeated choice, so it is never asked twice. Dropped when an inferred
-- claim loses its support, so the pattern can be judged again if it returns.
create table induction (
  tenant_id        uuid not null,
  predicate        text not null,                 -- the choice generalised over, such as database
  object_entity_id uuid not null,                 -- what was chosen each time
  verdict          text not null check (verdict in ('pattern', 'coincidence')),
  claim_id         uuid,                          -- for a pattern: Orbit's claim
  client           text not null,
  derivation_id    uuid not null references derivation,
  created_at       timestamptz not null default now(),
  primary key (tenant_id, predicate, object_entity_id),
  foreign key (tenant_id, claim_id) references claim
);

-- The user's claims an inferred claim rests on: its recorded derivation.
create table claim_support (
  tenant_id        uuid not null,
  claim_id         uuid not null,
  support_claim_id uuid not null,
  primary key (tenant_id, claim_id, support_claim_id),
  foreign key (tenant_id, claim_id) references claim,
  foreign key (tenant_id, support_claim_id) references claim
);
create index claim_support_by_support on claim_support (tenant_id, support_claim_id);

alter table induction     enable row level security;
alter table induction     force row level security;
alter table claim_support enable row level security;
alter table claim_support force row level security;
create policy tenant_isolation on induction     using (tenant_id = current_setting('orbit.tenant_id', true)::uuid);
create policy tenant_isolation on claim_support using (tenant_id = current_setting('orbit.tenant_id', true)::uuid);

-- A claim is admitted when its own source is, and, for an inferred claim, every claim it rests
-- on is: a pattern across three projects is not shown to a grant that covers one of them.
create or replace function orbit_claim_admitted(t uuid, c uuid) returns boolean
language sql stable security definer set search_path = public as $$
  select coalesce((select orbit_admits(orbit_compartment(s.project_id), cl.sensitivity)
                     from claim cl join source s on s.tenant_id = cl.tenant_id and s.source_id = cl.source_id
                    where cl.tenant_id = t and cl.claim_id = c), false)
     and not exists (select 1 from claim_support cs
                       join claim sc  on sc.tenant_id = cs.tenant_id and sc.claim_id = cs.support_claim_id
                       join source ss on ss.tenant_id = sc.tenant_id and ss.source_id = sc.source_id
                      where cs.tenant_id = t and cs.claim_id = c
                        and not orbit_admits(orbit_compartment(ss.project_id), sc.sensitivity))
$$;

drop policy grant_mask on claim;
create policy grant_mask on claim as restrictive for all to orbit_client
  using (orbit_admits(orbit_compartment(orbit_source_project(tenant_id, source_id)), sensitivity)
         and (speaker_role <> 'system' or orbit_claim_admitted(tenant_id, claim_id)));

-- A belief's compartments now include those of the claims behind an inferred claim.
create or replace function orbit_belief_compartments(t uuid, b uuid) returns uuid[]
language sql stable security definer set search_path = public as $$
  select coalesce(array_agg(distinct p) filter (where p is not null), '{}'::uuid[]) from (
    select s.project_id as p
      from justification j
      join claim c  on c.tenant_id = j.tenant_id and c.claim_id = j.claim_id
      join source s on s.tenant_id = c.tenant_id and s.source_id = c.source_id
     where j.tenant_id = t and j.belief_id = b
    union all
    select s.project_id
      from justification j
      join claim_support cs on cs.tenant_id = j.tenant_id and cs.claim_id = j.claim_id
      join claim c  on c.tenant_id = cs.tenant_id and c.claim_id = cs.support_claim_id
      join source s on s.tenant_id = c.tenant_id and s.source_id = c.source_id
     where j.tenant_id = t and j.belief_id = b
    union all
    select orbit_project_of(t, bl.subject_id) from belief bl where bl.tenant_id = t and bl.belief_id = b
    union all
    select orbit_project_of(t, bl.object_entity_id) from belief bl where bl.tenant_id = t and bl.belief_id = b
    union all
    select pe.entity_id
      from belief bl
      join entity_alias a on a.tenant_id = bl.tenant_id
                         and a.norm = lower(regexp_replace(btrim(bl.scope->>'project'), '\s+', ' ', 'g'))
      join entity pe on pe.tenant_id = a.tenant_id and pe.entity_id = a.entity_id and pe.type = 'project'
     where bl.tenant_id = t and bl.belief_id = b and bl.scope ? 'project'
  ) x
$$;

-- Under a grant: the derivation is visible with its claim; judgements are Orbit's working state.
create policy grant_mask on claim_support as restrictive for all to orbit_client
  using (orbit_claim_admitted(tenant_id, claim_id));
create policy grant_mask on induction as restrictive for all to orbit_client using (false);
