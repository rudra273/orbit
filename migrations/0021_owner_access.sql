create table orbit_owner_settings (
    tenant_id uuid primary key,
    password_hash text,
    remember_days integer not null default 30 check (remember_days between 1 and 90)
);
create table orbit_owner_passkeys (
    tenant_id uuid not null,
    id uuid primary key,
    credential_id bytea not null,
    credential jsonb not null,
    label text not null,
    created_at timestamptz not null default now(),
    unique (tenant_id, credential_id)
);
create table orbit_owner_sessions (
    tenant_id uuid not null,
    id uuid primary key,
    digest bytea unique not null,
    csrf text not null,
    device text not null,
    method text not null,
    passkey uuid references orbit_owner_passkeys(id) on delete cascade,
    verified_at timestamptz not null default now(),
    last_seen timestamptz not null default now(),
    expires_at timestamptz not null
);
create index orbit_owner_sessions_expiry on orbit_owner_sessions(tenant_id, expires_at);
do $$
declare t text;
begin
    foreach t in array array['orbit_owner_settings','orbit_owner_passkeys','orbit_owner_sessions'] loop
        execute format('alter table %I enable row level security', t);
        execute format('alter table %I force row level security', t);
        execute format('create policy tenant_isolation on %I using (tenant_id = nullif(current_setting(''orbit.tenant_id'',true),'''')::uuid)',t);
    end loop;
end $$;
