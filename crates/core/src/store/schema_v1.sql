-- user_version = 1
CREATE TABLE items (
  id               INTEGER PRIMARY KEY,
  application      TEXT,                 -- app id of the focused window at copy time (Maccy: bundle id); NULL if unknown
  first_copied_at  INTEGER NOT NULL,     -- Unix epoch milliseconds
  last_copied_at   INTEGER NOT NULL,
  number_of_copies INTEGER NOT NULL DEFAULT 1 CHECK (number_of_copies >= 1),
  pin              TEXT CHECK (pin IS NULL OR pin = '' OR (length(pin) = 1 AND pin GLOB '[a-z]')),
                                          -- NULL unpinned · '' pinned without a key · one letter (§5.5)
  title            TEXT NOT NULL DEFAULT '', -- generated (§5.3) or the user's alias (§5.11 editor)
  title_is_alias   INTEGER NOT NULL DEFAULT 0 CHECK (title_is_alias IN (0, 1))
                                          -- 1 once the user set an alias: generation never overwrites it
);
CREATE INDEX items_last  ON items(last_copied_at DESC);
CREATE INDEX items_first ON items(first_copied_at DESC);
CREATE INDEX items_count ON items(number_of_copies DESC);
CREATE INDEX items_pin   ON items(pin) WHERE pin IS NOT NULL;

CREATE TABLE contents (
  id         INTEGER PRIMARY KEY,
  item_id    INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  mime_type  TEXT NOT NULL,              -- normalised (§4.3)
  hash       BLOB NOT NULL,              -- BLAKE3 of the full value, 32 bytes
  size       INTEGER NOT NULL,           -- bytes
  value      BLOB,                       -- inline when size <= 262144 (256 KiB), else NULL
  UNIQUE (item_id, mime_type)
);
CREATE INDEX contents_hash ON contents(mime_type, hash);

CREATE TABLE meta (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
-- meta rows: 'pin_order' → JSON array of pin letters, Maccy's PinOrder (§5.5)
