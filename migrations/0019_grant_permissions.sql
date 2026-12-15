-- Remember the upper bound requested at OAuth authorization, separately from
-- the permissions the owner currently allows. Older OAuth requests are unknown.
alter table access_grant add column requested_scopes text[];
