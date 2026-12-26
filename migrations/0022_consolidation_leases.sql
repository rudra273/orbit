-- Only unfinished batches participate in the short replay lease.
create index consolidation_open_tasks on consolidation_task (tenant_id, kind, created_at desc)
  where done_at is null;
