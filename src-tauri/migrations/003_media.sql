CREATE TABLE media_files (
    id TEXT PRIMARY KEY,
    metadata TEXT NOT NULL
);
CREATE TABLE media_jobs (
    id TEXT PRIMARY KEY,
    payload TEXT NOT NULL
);
-- An empty JSON array is a successfully processed silent interval.
CREATE TABLE media_blocks (
    cache_key TEXT NOT NULL,
    block INTEGER NOT NULL,
    cues TEXT NOT NULL,
    PRIMARY KEY (cache_key, block)
) WITHOUT ROWID;
