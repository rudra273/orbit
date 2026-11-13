-- Phase 1: OAuth and grants v1 (docs/architecture/11-security-privacy.md §4,
-- docs/architecture/10-interop-mcp-apis.md §6).
--
-- Two parts:
--   1. The grant mask. A request made under a client's grant runs as the role `orbit_client`, with
--      the grant in transaction settings. Restrictive policies hide every row outside the grant,
--      so every query (search, slot lookups, the graph load) sees a copy of the brain with that
--      data deleted. The owner and Orbit's own workers never take the role.
--   2. The authorization server's state: clients, grants, tokens (hashes only), and an audit log.
--
-- Labels. A row's compartments are the projects it belongs to (empty = general) and its
-- sensitivity. Evidence takes its compartment from its source (`source.project_id`); a claim from
-- its source; a belief from every claim that justifies or attacks it, plus its subject, object or
-- scope when that is a project; its sensitivity is the highest of its claims'. An item is inside a
-- grant when its sensitivity is at or below the ceiling and every one of its compartments is
-- granted (general items only when the grant includes general memory).

-- 1. The restricted role ------------------------------------------------------------------------

-- Roles are cluster-wide, so this tolerates a role created by another database's migration,
-- including one running at the same moment (tests create databases in parallel).
do $$ begin
  create role orbit_client nologin nobypassrls;
exception when duplicate_object or unique_violation then null;
end $$;
do $$ begin
  execute format('grant orbit_client to %I', current_user);
exception when duplicate_object or unique_violation then null;
end $$;

grant usage on schema public to orbit_client;
grant select on all tables in schema public to orbit_client;
-- What read paths write: the disclosure log, and how often an intention was brought up.
grant insert on disclosure to orbit_client;
grant update (surfaced_count, last_surfaced_at) on intention to orbit_client;

-- 2. Grant settings, set per transaction by orbit_core::access ---------------------------------
--
-- orbit.grant_id        the grant's id; empty or unset = not under a grant (owner or system)
-- orbit.grant_projects  '*' (every project) or a uuid[] literal
-- orbit.grant_general   'on' | 'off': whether memory belonging to no project is included
-- orbit.grant_ceiling   the highest sensitivity the grant may see

create function orbit_granted() returns boolean language sql stable as $$
  select coalesce(current_setting('orbit.grant_id', true), '') <> ''
$$;

-- An optional project as a compartment set.
create function orbit_compartment(project uuid) returns uuid[] language sql immutable as $$
  select case when project is null then '{}'::uuid[] else array[project] end
$$;

-- Whether an item with these compartments and this sensitivity is inside the current grant.
create function orbit_admits(compartments uuid[], sens sensitivity) returns boolean language sql stable as $$
  select case
    when not orbit_granted() then true
    when sens is null or compartments is null then false
    when sens > current_setting('orbit.grant_ceiling', true)::sensitivity then false
    when cardinality(compartments) = 0 then current_setting('orbit.grant_general', true) = 'on'
    when current_setting('orbit.grant_projects', true) = '*' then true
    else compartments <@ current_setting('orbit.grant_projects', true)::uuid[]
  end
$$;

-- The label functions below are SECURITY DEFINER: they read the rows that decide a label
-- whether or not those rows are visible themselves, so a label never depends on the mask.
-- They are owned by the migrating role, to which the grant policies do not apply.

create function orbit_source_project(t uuid, s uuid) returns uuid
language sql stable security definer set search_path = public as $$
  select project_id from source where tenant_id = t and source_id = s
$$;

create function orbit_source_admitted(t uuid, s uuid) returns boolean
language sql stable security definer set search_path = public as $$
  select coalesce((select orbit_admits(orbit_compartment(project_id), 'public')
                     from source where tenant_id = t and source_id = s), false)
$$;

create function orbit_evidence_admitted(t uuid, e uuid) returns boolean
language sql stable security definer set search_path = public as $$
  select coalesce((select orbit_admits(orbit_compartment(s.project_id), v.sensitivity)
                     from evidence v join source s on s.tenant_id = v.tenant_id and s.source_id = v.source_id
                    where v.tenant_id = t and v.evidence_id = e), false)
$$;

create function orbit_claim_admitted(t uuid, c uuid) returns boolean
language sql stable security definer set search_path = public as $$
  select coalesce((select orbit_admits(orbit_compartment(s.project_id), cl.sensitivity)
                     from claim cl join source s on s.tenant_id = cl.tenant_id and s.source_id = cl.source_id
                    where cl.tenant_id = t and cl.claim_id = c), false)
$$;

-- A project entity's id when the entity is a project.
create function orbit_project_of(t uuid, e uuid) returns uuid
language sql stable security definer set search_path = public as $$
  select entity_id from entity where tenant_id = t and entity_id = e and type = 'project'
$$;

-- A belief's compartments: its claims' sources, and the project it is about, points at or is
-- scoped to. The scope names a project the way entity resolution does (orbit-memory `entity::norm`).
create function orbit_belief_compartments(t uuid, b uuid) returns uuid[]
language sql stable security definer set search_path = public as $$
  select coalesce(array_agg(distinct p) filter (where p is not null), '{}'::uuid[]) from (
    select s.project_id as p
      from justification j
      join claim c  on c.tenant_id = j.tenant_id and c.claim_id = j.claim_id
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

-- The highest sensitivity among a belief and the claims behind it.
create function orbit_belief_sensitivity(t uuid, b uuid) returns sensitivity
language sql stable security definer set search_path = public as $$
  select greatest(
    (select sensitivity from belief where tenant_id = t and belief_id = b),
    (select max(c.sensitivity) from justification j
       join claim c on c.tenant_id = j.tenant_id and c.claim_id = j.claim_id
      where j.tenant_id = t and j.belief_id = b))
$$;

create function orbit_belief_admitted(t uuid, b uuid) returns boolean
language sql stable security definer set search_path = public as $$
  select case when not orbit_granted() then true
              else coalesce(orbit_admits(orbit_belief_compartments(t, b), orbit_belief_sensitivity(t, b)), false) end
$$;

-- An entity is visible when it is a granted project, or an admitted claim or piece of evidence
-- names it. Entities nothing visible names do not exist for the client.
create function orbit_entity_admitted(t uuid, e uuid) returns boolean
language sql stable security definer set search_path = public as $$
  select case
    when not orbit_granted() then true
    when orbit_project_of(t, e) is not null then orbit_admits(array[e], 'public')
    else exists (select 1 from claim c where c.tenant_id = t and c.subject_id = e and orbit_claim_admitted(t, c.claim_id))
      or exists (select 1 from claim c where c.tenant_id = t and c.object_entity_id = e and orbit_claim_admitted(t, c.claim_id))
      or exists (select 1 from mention m where m.tenant_id = t and m.entity_id = e and orbit_evidence_admitted(t, m.evidence_id))
  end
$$;

-- A literal is visible when admitted evidence contains it or an admitted claim states it.
create function orbit_literal_admitted(t uuid, l uuid) returns boolean
language sql stable security definer set search_path = public as $$
  select case
    when not orbit_granted() then true
    else exists (select 1 from literal_occurrence o where o.tenant_id = t and o.literal_id = l
                   and orbit_evidence_admitted(t, o.evidence_id))
      or exists (select 1 from claim c where c.tenant_id = t and c.object_literal_id = l
                   and orbit_claim_admitted(t, c.claim_id))
  end
$$;

-- 3. The mask: one restrictive policy per table, for orbit_client only --------------------------
--
-- Restrictive policies are ANDed with tenant_isolation. A table added later must get one too;
-- evals/invariants `every_table_is_masked` fails until it does.

create policy grant_mask on source as restrictive for all to orbit_client
  using (orbit_admits(orbit_compartment(project_id), 'public'));
create policy grant_mask on evidence as restrictive for all to orbit_client
  using (orbit_admits(orbit_compartment(orbit_source_project(tenant_id, source_id)), sensitivity));
create policy grant_mask on episode as restrictive for all to orbit_client
  using (source_id is null and orbit_admits('{}', 'public') or orbit_source_admitted(tenant_id, source_id));

do $$
declare t text;
begin
  foreach t in array array['evidence_search', 'evidence_embedding', 'literal_occurrence', 'mention', 'claim_anchor']
  loop
    execute format('create policy grant_mask on %I as restrictive for all to orbit_client
                      using (orbit_evidence_admitted(tenant_id, evidence_id))', t);
  end loop;
  foreach t in array array['justification', 'intention', 'review_item']
  loop
    execute format('create policy grant_mask on %I as restrictive for all to orbit_client
                      using (orbit_claim_admitted(tenant_id, claim_id))', t);
  end loop;
  -- Orbit's own working state: never read on a client's behalf.
  foreach t in array array['outbox', 'feed_cursor', 'judgment', 'consolidation_task']
  loop
    execute format('create policy grant_mask on %I as restrictive for all to orbit_client using (false)', t);
  end loop;
  -- Catalogues with no memory content.
  foreach t in array array['predicate_def', 'embedding_space']
  loop
    execute format('create policy grant_mask on %I as restrictive for all to orbit_client using (true)', t);
  end loop;
end $$;

create policy grant_mask on claim as restrictive for all to orbit_client
  using (orbit_admits(orbit_compartment(orbit_source_project(tenant_id, source_id)), sensitivity));
create policy grant_mask on belief as restrictive for all to orbit_client
  using (orbit_belief_admitted(tenant_id, belief_id));
create policy grant_mask on disclosure as restrictive for all to orbit_client
  using (orbit_belief_admitted(tenant_id, belief_id));
create policy grant_mask on entity as restrictive for all to orbit_client
  using (orbit_entity_admitted(tenant_id, entity_id));
create policy grant_mask on entity_alias as restrictive for all to orbit_client
  using (orbit_entity_admitted(tenant_id, entity_id));
create policy grant_mask on entity_link as restrictive for all to orbit_client
  using (orbit_entity_admitted(tenant_id, a_id) and orbit_entity_admitted(tenant_id, b_id));
create policy grant_mask on literal as restrictive for all to orbit_client
  using (orbit_literal_admitted(tenant_id, literal_id));
create policy grant_mask on extraction_progress as restrictive for all to orbit_client
  using (orbit_source_admitted(tenant_id, source_id));
create policy grant_mask on project_binding as restrictive for all to orbit_client
  using (orbit_admits(array[project_id], 'public'));
create policy grant_mask on checkpoint as restrictive for all to orbit_client
  using (orbit_admits(orbit_compartment(project_id), 'work') and orbit_evidence_admitted(tenant_id, evidence_id));
create policy grant_mask on consolidation_judgment as restrictive for all to orbit_client
  using (case kind when 'associate' then orbit_belief_admitted(tenant_id, a_id) and orbit_belief_admitted(tenant_id, b_id)
                   else orbit_entity_admitted(tenant_id, a_id) and orbit_entity_admitted(tenant_id, b_id) end);

-- The disclosure log records which grant each item was served under (null: the owner).
alter table disclosure add column grant_id uuid default nullif(current_setting('orbit.grant_id', true), '')::uuid;

-- Sources take a project when their folder is bound later (see orbit-memory `project`).
create index source_project on source (tenant_id, project_id);

-- 4. The authorization server ------------------------------------------------------------------

-- A client that may ask for a grant: a Client ID Metadata Document URL, or one the owner
-- registered by hand (including clients that cannot do OAuth and get a static token).
create table oauth_client (
  tenant_id     uuid not null,
  client_id     text not null,
  kind          text not null check (kind in ('metadata_document', 'registered')),
  client_name   text not null,
  redirect_uris text[] not null default '{}',
  metadata      jsonb not null default '{}',
  fetched_at    timestamptz,
  created_at    timestamptz not null default now(),
  primary key (tenant_id, client_id)
);

-- What the owner allowed one client to see and do.
create table access_grant (
  tenant_id       uuid not null,
  grant_id        uuid not null default uuidv7(),
  client_id       text not null,
  profile         text not null,
  scopes          text[] not null,
  projects        uuid[],                        -- null: every project
  include_general boolean not null,
  ceiling         sensitivity not null,
  created_at      timestamptz not null default now(),
  expires_at      timestamptz not null,
  revoked_at      timestamptz,
  primary key (tenant_id, grant_id),
  foreign key (tenant_id, client_id) references oauth_client (tenant_id, client_id)
);
create index access_grant_client on access_grant (tenant_id, client_id);

-- Every credential, by the SHA-256 of its value; the value itself is never stored.
-- A refresh token and the access tokens and refresh tokens it leads to share a family: presenting
-- a used refresh token again revokes the whole family.
create table oauth_token (
  tenant_id      uuid not null,
  token_hash     bytea not null,
  kind           text not null check (kind in ('code', 'access', 'refresh', 'static')),
  grant_id       uuid not null,
  family_id      uuid not null,
  resource       text not null,                 -- the audience (RFC 8707)
  redirect_uri   text,                          -- codes only
  code_challenge text,                          -- codes only (PKCE S256)
  created_at     timestamptz not null default now(),
  expires_at     timestamptz not null,
  used_at        timestamptz,
  revoked_at     timestamptz,
  primary key (tenant_id, token_hash),
  foreign key (tenant_id, grant_id) references access_grant (tenant_id, grant_id)
);
create index oauth_token_family on oauth_token (tenant_id, family_id);
create index oauth_token_grant  on oauth_token (tenant_id, grant_id);

-- Authentication and grant events, append-only.
create table auth_event (
  tenant_id uuid not null,
  event_id  uuid not null default uuidv7(),
  at        timestamptz not null default now(),
  kind      text not null,                      -- grant_issued | grant_revoked | token_issued | refresh_reuse | …
  client_id text,
  grant_id  uuid,
  detail    jsonb not null default '{}',
  primary key (tenant_id, event_id)
);

do $$
declare t text;
begin
  foreach t in array array['oauth_client', 'access_grant', 'oauth_token', 'auth_event']
  loop
    execute format('alter table %I enable row level security', t);
    execute format('alter table %I force row level security', t);
    execute format('create policy tenant_isolation on %I using (tenant_id = current_setting(''orbit.tenant_id'', true)::uuid)', t);
    -- Credentials and grants are never readable on a client's behalf.
    execute format('revoke all on %I from orbit_client', t);
    execute format('create policy grant_mask on %I as restrictive for all to orbit_client using (false)', t);
  end loop;
end $$;
