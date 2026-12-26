"""Rehearse a trusted Orbit backup in a disposable, network-isolated PostgreSQL instance."""
import argparse
import os
from pathlib import Path
import secrets
import subprocess
import time
import uuid

IMAGE = "pgvector/pgvector:pg18-trixie"


def docker(*args, source=None, timeout=120, endpoint=None):
    """Never print SQL diagnostics that could contain restored data."""
    result = subprocess.run(
        ["docker", *([f"--host={endpoint}"] if endpoint else []), *args], stdin=source if source else subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=timeout, check=False,
    )
    if result.returncode:
        raise RuntimeError(f"Docker {args[0]} failed. Check the local engine, image and archive.")
    return result.stdout.decode().strip()


def verify(archive, tenant):
    with archive.open("rb") as stream:
        if stream.read(5) != b"PGDMP":
            raise ValueError("Expected a PostgreSQL custom archive.")
        stream.seek(0)
        endpoint = os.environ.get("DOCKER_HOST") or docker(
            "context", "inspect", "--format", "{{.Endpoints.docker.Host}}"
        )
        if not endpoint.startswith("unix:///") or os.environ.get("DOCKER_CONTEXT"):
            raise ValueError("Select a local Unix socket before verifying a private backup.")
        def local(*args, **kwargs):
            return docker(*args, endpoint=endpoint, **kwargs)

        name = "orbit-restore-" + secrets.token_hex(10)
        cid = local("run", "--pull=never", "--rm", "-d", "--network=none",
                     "--name", name, "--tmpfs", "/var/lib/postgresql:rw",
                     "-e", "POSTGRES_USER=orbit", "-e", "POSTGRES_DB=restore_check",
                     "-e", "POSTGRES_HOST_AUTH_METHOD=trust", IMAGE)
        try:
            prefix = ("exec", "-i", cid)
            sql = (*prefix, "psql", "-X", "-qAt", "-v", "ON_ERROR_STOP=1",
                   "-U", "orbit", "-d", "restore_check", "-c")
            for _ in range(60):
                try:
                    if local(*sql, "select not pg_is_in_recovery() and current_setting('listen_addresses') <> ''") == "t":
                        break
                except RuntimeError:
                    pass
                time.sleep(1)
            else:
                raise RuntimeError("Disposable PostgreSQL instance did not become ready.")
            local(*sql, "create role orbit_client nologin nobypassrls; grant orbit_client to orbit;")
            local(*prefix, "pg_restore", "--exit-on-error", "--single-transaction", "--no-owner",
                   "--username=orbit", "--dbname=restore_check", source=stream, timeout=1800)
            counts = local(*sql, f"""
              select
                (select count(*) from source where tenant_id='{tenant}'),
                (select count(*) from evidence where tenant_id='{tenant}'),
                (select count(*) from belief where tenant_id='{tenant}'),
                (select count(*) from evidence where tenant_id='{tenant}' and content is not null
                  and sha256(content) is distinct from content_sha256),
                (select count(*) from orbit_owner_sessions) + (select count(*) from orbit_owner_passkeys)
                  + (select count(*) from orbit_owner_settings) + (select count(*) from orbit_write_pause),
                (select count(*) from _sqlx_migrations where not success)
            """)
            sources, evidence, beliefs, corrupt, private, failed = map(int, counts.split("|"))
            if not sources or corrupt or private or failed:
                raise ValueError("Unexpected tenant, evidence digest, private state or migration result.")
            return sources, evidence, beliefs
        finally:
            local("rm", "-f", cid)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("tenant", type=uuid.UUID)
    args = parser.parse_args()
    try:
        print("Verified source, evidence and belief counts", verify(args.archive, args.tenant))
    except (OSError, ValueError, RuntimeError, subprocess.TimeoutExpired) as error:
        parser.error(str(error))
