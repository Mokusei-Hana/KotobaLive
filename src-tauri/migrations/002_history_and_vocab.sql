-- 002_history_and_vocab.sql: Session history, utterances with FTS5 search, and pre-provisioned vocab/FSRS tables for T12

CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY NOT NULL,
    title TEXT NOT NULL,
    source_label TEXT NOT NULL DEFAULT '',
    source_mode TEXT NOT NULL DEFAULT 'system_device',
    asr_provider TEXT NOT NULL DEFAULT 'local_whisper',
    glossary_profile_id TEXT,
    started_at INTEGER NOT NULL,
    ended_at INTEGER,
    utterance_count INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_sessions_started_at
    ON sessions (started_at DESC);

CREATE TABLE IF NOT EXISTS utterances (
    id TEXT PRIMARY KEY NOT NULL,
    session_id TEXT NOT NULL,
    timestamp_ms INTEGER NOT NULL,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    text_ja TEXT NOT NULL,
    tokens_json TEXT NOT NULL DEFAULT '[]',
    translation TEXT,
    audio_clip_path TEXT,
    audio_clip_bytes INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_utterances_session_time
    ON utterances (session_id, timestamp_ms ASC, created_at ASC);

CREATE INDEX IF NOT EXISTS idx_utterances_audio_lru
    ON utterances (created_at ASC, timestamp_ms ASC)
    WHERE audio_clip_path IS NOT NULL;

-- Trigram FTS5 enables substring matching for continuous Japanese and Chinese text without whitespace tokenization.
-- Queries shorter than 3 characters fall back to escaped LIKE queries in the repository layer.
CREATE VIRTUAL TABLE IF NOT EXISTS utterances_fts USING fts5(
    text_ja,
    translation,
    content='utterances',
    content_rowid='rowid',
    tokenize='trigram'
);

CREATE TRIGGER IF NOT EXISTS utterances_ai AFTER INSERT ON utterances BEGIN
    INSERT INTO utterances_fts(rowid, text_ja, translation)
    VALUES (new.rowid, new.text_ja, COALESCE(new.translation, ''));
END;

CREATE TRIGGER IF NOT EXISTS utterances_ad AFTER DELETE ON utterances BEGIN
    INSERT INTO utterances_fts(utterances_fts, rowid, text_ja, translation)
    VALUES ('delete', old.rowid, old.text_ja, COALESCE(old.translation, ''));
END;

CREATE TRIGGER IF NOT EXISTS utterances_au AFTER UPDATE OF text_ja, translation ON utterances BEGIN
    INSERT INTO utterances_fts(utterances_fts, rowid, text_ja, translation)
    VALUES ('delete', old.rowid, old.text_ja, COALESCE(old.translation, ''));
    INSERT INTO utterances_fts(rowid, text_ja, translation)
    VALUES (new.rowid, new.text_ja, COALESCE(new.translation, ''));
END;

-- Pre-provisioned vocabulary and FSRS review log tables for T12
CREATE TABLE IF NOT EXISTS vocab_items (
    id TEXT PRIMARY KEY NOT NULL,
    lemma TEXT NOT NULL,
    surface TEXT NOT NULL,
    reading TEXT NOT NULL DEFAULT '',
    pos TEXT NOT NULL DEFAULT '',
    meaning_summary TEXT NOT NULL DEFAULT '',
    ai_note TEXT,
    example_sentence_ja TEXT NOT NULL DEFAULT '',
    example_translation TEXT,
    utterance_id TEXT,
    audio_clip_path TEXT,
    tags_json TEXT NOT NULL DEFAULT '[]',
    anki_note_id INTEGER,
    state INTEGER NOT NULL DEFAULT 0 CHECK (state IN (0, 1, 2, 3)),
    due_at INTEGER NOT NULL,
    stability REAL NOT NULL DEFAULT 0.0,
    difficulty REAL NOT NULL DEFAULT 0.0,
    reps INTEGER NOT NULL DEFAULT 0,
    lapses INTEGER NOT NULL DEFAULT 0,
    last_review_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    FOREIGN KEY (utterance_id) REFERENCES utterances(id) ON DELETE SET NULL
);

CREATE INDEX IF NOT EXISTS idx_vocab_items_lemma
    ON vocab_items (lemma);

CREATE INDEX IF NOT EXISTS idx_vocab_items_due
    ON vocab_items (due_at ASC);

CREATE INDEX IF NOT EXISTS idx_vocab_items_utterance
    ON vocab_items (utterance_id)
    WHERE utterance_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS review_logs (
    id TEXT PRIMARY KEY NOT NULL,
    vocab_id TEXT NOT NULL,
    rating INTEGER NOT NULL CHECK (rating BETWEEN 1 AND 4),
    state_before INTEGER NOT NULL CHECK (state_before IN (0, 1, 2, 3)),
    state_after INTEGER NOT NULL CHECK (state_after IN (0, 1, 2, 3)),
    stability_before REAL NOT NULL DEFAULT 0.0,
    stability_after REAL NOT NULL DEFAULT 0.0,
    difficulty_before REAL NOT NULL DEFAULT 0.0,
    difficulty_after REAL NOT NULL DEFAULT 0.0,
    scheduled_days REAL NOT NULL DEFAULT 0.0,
    elapsed_days REAL NOT NULL DEFAULT 0.0,
    reviewed_at INTEGER NOT NULL,
    FOREIGN KEY (vocab_id) REFERENCES vocab_items(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_review_logs_vocab_time
    ON review_logs (vocab_id, reviewed_at DESC);
