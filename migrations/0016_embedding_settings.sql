create table orbit_embedding_settings (
  tenant_id uuid primary key,
  enabled boolean not null
);

alter table orbit_embedding_settings enable row level security;
alter table orbit_embedding_settings force row level security;

create policy tenant_isolation on orbit_embedding_settings
  using (tenant_id = nullif(current_setting('orbit.tenant_id', true), '')::uuid);
