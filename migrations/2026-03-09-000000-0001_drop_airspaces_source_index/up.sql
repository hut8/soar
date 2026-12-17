-- Drop idx_airspaces_source (source) which is redundant because
-- idx_airspaces_source_source_id (source, source_id) covers single-column lookups on source.
-- Note: this must stay the only statement in the file. Postgres runs a multi-statement
-- batch in an implicit transaction, which CONCURRENTLY does not allow.
DROP INDEX CONCURRENTLY IF EXISTS idx_airspaces_source;
