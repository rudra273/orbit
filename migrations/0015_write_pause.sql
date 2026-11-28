create table orbit_write_pause (
  tenant_id uuid primary key,
  paused boolean not null
);

alter table orbit_write_pause enable row level security;
alter table orbit_write_pause force row level security;

create policy tenant_isolation on orbit_write_pause
  using (tenant_id = nullif(current_setting('orbit.tenant_id', true), '')::uuid);
