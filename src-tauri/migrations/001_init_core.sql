-- 001_init_core.sql: Core metadata and multi-profile glossary tables

CREATE TABLE IF NOT EXISTS app_meta (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS glossary_profiles (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    is_active INTEGER NOT NULL DEFAULT 0 CHECK (is_active IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_glossary_profiles_single_active
    ON glossary_profiles (is_active)
    WHERE is_active = 1;

CREATE TABLE IF NOT EXISTS glossary_entries (
    id TEXT PRIMARY KEY NOT NULL,
    profile_id TEXT NOT NULL,
    term TEXT NOT NULL,
    reading TEXT,
    translation TEXT NOT NULL,
    category TEXT,
    note TEXT,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    FOREIGN KEY (profile_id) REFERENCES glossary_profiles(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_glossary_entries_profile_enabled
    ON glossary_entries (profile_id, enabled);
