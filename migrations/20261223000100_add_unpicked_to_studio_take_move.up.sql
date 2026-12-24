-- A take no run picked up goes back to `cooking` by home's own move
-- (paulgsc/server#1706). The mailbox lets a pickup go 30 days after it took
-- it (paulgsc/server#850), and no run can answer one it can't see, so the
-- take would say "ready for pickup" for good.
--
--   unpicked -- 1 on that move alone, so the phone can say why the take is
--               back; 0 on every move the owner or the routine's answer made,
--               those already here included.
--
-- `comment` stays the owner's, and `from_station`/`to_station` keep their
-- CHECKs: the move is one the owner could have made (docs/conveyor.md
-- invariant 4). The table stays append-only.
ALTER TABLE studio_take_move ADD COLUMN unpicked INTEGER NOT NULL DEFAULT 0
    CHECK (unpicked = 0 OR (unpicked = 1 AND from_station = 'ready-for-pickup' AND to_station = 'cooking'));
