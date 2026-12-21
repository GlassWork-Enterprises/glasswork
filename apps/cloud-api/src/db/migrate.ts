import { readFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { Pool } from 'pg';
import { resolveDatabaseUrl } from './client.js';

const migrationName = '001_initial_schema';

async function main(): Promise<void> {
  const connectionString = resolveDatabaseUrl();
  if (!connectionString) {
    throw new Error('DATABASE_URL is not configured.');
  }

  const pool = new Pool({
    connectionString,
    max: 1,
    ssl: connectionString.includes('sslmode=require')
      ? { rejectUnauthorized: false }
      : undefined,
  });

  const client = await pool.connect();
  try {
    await client.query('BEGIN');
    await client.query('SELECT pg_advisory_xact_lock(hashtext($1))', ['glasswork_cloud_migrations']);
    await client.query(`
      CREATE TABLE IF NOT EXISTS schema_migrations (
        name TEXT PRIMARY KEY,
        applied_at TIMESTAMPTZ NOT NULL DEFAULT now()
      )
    `);

    const existing = await client.query('SELECT 1 FROM schema_migrations WHERE name = $1', [
      migrationName,
    ]);
    const alreadyApplied = existing.rowCount && existing.rowCount > 0;

    const currentDir = dirname(fileURLToPath(import.meta.url));
    const schemaSql = await readFile(join(currentDir, 'schema.sql'), 'utf8');
    await client.query(schemaSql);
    if (!alreadyApplied) {
      await client.query('INSERT INTO schema_migrations (name) VALUES ($1)', [migrationName]);
    }
    await client.query('COMMIT');
    console.log(alreadyApplied ? `${migrationName} checked` : `${migrationName} applied`);
  } catch (error) {
    await client.query('ROLLBACK');
    throw error;
  } finally {
    client.release();
    await pool.end();
  }
}

main().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
