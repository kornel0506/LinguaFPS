CREATE TABLE translation_memory(
    scope TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    source TEXT NOT NULL,
    value TEXT NOT NULL,
    word_count INTEGER NOT NULL,
    char_count INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY(scope, fingerprint)
);
CREATE INDEX translation_memory_lookup
    ON translation_memory(scope, word_count, char_count, updated_at DESC);
