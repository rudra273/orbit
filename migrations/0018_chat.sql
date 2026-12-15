-- Private owner transcripts are deliberately outside the evidence and extraction pipelines.
create table orbit_chat (
    tenant_id uuid not null,
    id uuid not null,
    project text,
    turns jsonb not null check (jsonb_typeof(turns) = 'array' and jsonb_array_length(turns) between 1 and 60),
    updated_at timestamptz not null default now(),
    primary key (tenant_id, id)
);
create index orbit_chat_recent on orbit_chat (tenant_id, updated_at desc);
alter table orbit_chat enable row level security;
alter table orbit_chat force row level security;
create policy tenant_isolation on orbit_chat
    using (tenant_id = nullif(current_setting('orbit.tenant_id', true), '')::uuid);
create policy owner_only on orbit_chat as restrictive for all to orbit_client using (false);
