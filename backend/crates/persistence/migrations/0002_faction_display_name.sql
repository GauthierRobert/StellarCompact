-- =============================================================================
-- Sovereign display names.
--
-- A seat owner may name their Sovereign. The name is presentation metadata: it
-- lives beside the Sovereign configuration, outside the hashed GameState, and
-- never reaches the resolver or an agent's prompt.
--
--   display_name      the name as shown (validated and normalised by the server)
--   display_name_key  its comparison key (case-folded, separators removed); the
--                     unique index makes names unique within a game even if two
--                     writers race or bypass the server's own check
--
-- Existing rows keep NULL: the seat is shown under its default "Sovereign-N".
-- =============================================================================

ALTER TABLE faction_config
    ADD COLUMN display_name text
        CONSTRAINT faction_config_display_name_chk
        CHECK (display_name IS NULL
               OR (length(btrim(display_name)) > 0 AND char_length(display_name) <= 64)),
    ADD COLUMN display_name_key text
        CONSTRAINT faction_config_display_name_key_chk
        CHECK ((display_name IS NULL) = (display_name_key IS NULL)
               AND (display_name_key IS NULL OR length(display_name_key) > 0));

CREATE UNIQUE INDEX faction_config_display_name_uq
    ON faction_config (game_id, display_name_key)
    WHERE display_name_key IS NOT NULL;
