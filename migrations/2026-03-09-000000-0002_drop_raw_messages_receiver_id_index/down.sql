-- safety-assured:start
CREATE INDEX IF NOT EXISTS idx_raw_messages_receiver_id ON raw_messages (receiver_id);
-- safety-assured:end
