-- The web study nudge and presence retire (the owner, 2026-12-05: "Phone only,
-- retire presence and the web nudge"; paulgsc/some-ui#3690 and #3691). The
-- phone schedules its own study notifications; nothing in any client writes a
-- presence lease, a push subscription or a signal any more (some-ui#3692,
-- #3693), and home's waker, which read these tables, is gone with them.
--
-- Each drop is a discard of what these tables held, ruled by that call
-- (docs/schema.md, "Discard sites"). None is the owner's record:
--
--   presence_leases        which session a browser was looking at, renewed
--                          every 45 s and stale after 75 s;
--   push_subscriptions     each browser's web-push endpoint and keys, with
--                          its delivery counters;
--   engagement_charge      the engine's charge per (subject, class), derived
--                          from signals and recomputable from nothing;
--   engagement_gate        the waker's due index, one row per subject;
--   curriculum_publication the nudge's "new material" epochs, derived from
--                          the catalogue and the corpus, read only by the
--                          waker.
--
-- `intervention_log` stays: what the waker decided is kept for good (the
-- owner, 2026-11-29, S12 call 1 #492: "Stop deleting, keep all"). Nothing
-- writes it any more; it still leaves with its account.
--
-- No trigger or reference names any of the five, so dropping a table drops
-- its indexes and nothing else.
DROP TABLE presence_leases;
DROP TABLE push_subscriptions;
DROP TABLE engagement_charge;
DROP TABLE engagement_gate;
DROP TABLE curriculum_publication;
