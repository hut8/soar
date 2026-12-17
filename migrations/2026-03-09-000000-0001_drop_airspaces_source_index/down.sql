-- safety-assured:start
CREATE INDEX IF NOT EXISTS idx_airspaces_source ON airspaces (source);
-- safety-assured:end
