-- user_version = 2 (TASK-3.1.4; PROJECT-PLAN §5.3-A): OCR state per item.
-- 0 waiting · 1 recognised (the title was replaced) · 2 nothing to recognise, skipped or failed.
ALTER TABLE items ADD COLUMN ocr_state INTEGER NOT NULL DEFAULT 0 CHECK (ocr_state IN (0, 1, 2));

-- Everything that is not an image has nothing to recognise.
UPDATE items
   SET ocr_state = 2
 WHERE id NOT IN (SELECT item_id FROM contents WHERE mime_type LIKE 'image/%');
