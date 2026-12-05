# pd_fill_repo

Home's record of Playoff Delta's fills (paulgsc/some-ui#2647, FEED4):
`pd_fill`, which `file_host`'s `pd_fills` worker filled until the owner
retired the legacy show's intake and render on 2026-12-05
(paulgsc/some-ui#3598). The rows are kept, append-only, and nothing adds to
them now; `file_host` reads them to list, bring, link and let go the
episodes rendered before (`feeds::videos`, `video`). The rules are in
`migrations/20261108000200_create_pd_fill.up.sql`.
