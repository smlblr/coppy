-- user_version = 3 (TASK-2.1.3-R1; Maccy 2.8.0 `22bd466`): a pin key may also be one of nine
-- symbols. SQLite cannot widen a CHECK in place, so `items` is rebuilt; `migrations::run` turns
-- foreign keys off around the steps, or dropping `items` would cascade into `contents`.
CREATE TABLE items_v3 (
  id               INTEGER PRIMARY KEY,
  application      TEXT,
  first_copied_at  INTEGER NOT NULL,
  last_copied_at   INTEGER NOT NULL,
  number_of_copies INTEGER NOT NULL DEFAULT 1 CHECK (number_of_copies >= 1),
  pin              TEXT CHECK (pin IS NULL OR pin = '' OR (length(pin) = 1 AND (pin GLOB '[a-z]'
                     OR pin IN ('''', '-', '.', '/', ';', '=', '[', '\', ']')))),
                                          -- NULL unpinned · '' pinned without a key · one key (§5.5)
  title            TEXT NOT NULL DEFAULT '',
  title_is_alias   INTEGER NOT NULL DEFAULT 0 CHECK (title_is_alias IN (0, 1)),
  ocr_state        INTEGER NOT NULL DEFAULT 0 CHECK (ocr_state IN (0, 1, 2))
);
INSERT INTO items_v3 (id, application, first_copied_at, last_copied_at, number_of_copies, pin,
                      title, title_is_alias, ocr_state)
  SELECT id, application, first_copied_at, last_copied_at, number_of_copies, pin,
         title, title_is_alias, ocr_state
    FROM items;
DROP TABLE items;
ALTER TABLE items_v3 RENAME TO items;
CREATE INDEX items_last  ON items(last_copied_at DESC);
CREATE INDEX items_first ON items(first_copied_at DESC);
CREATE INDEX items_count ON items(number_of_copies DESC);
CREATE INDEX items_pin   ON items(pin) WHERE pin IS NOT NULL;
