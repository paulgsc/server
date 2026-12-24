# The second copy of home's database

Home's database and its backup, Litestream's replica, are on one disk. The second copy is on
the computer's other disk, so losing either disk loses at most about an hour (paulgsc/server#1664,
part 2). The owner, 2026-12-23: "yes, set up the second copy on the other disk".

It holds the whole database, the recordings included: their audio is in it
(`voice_note_audio`). It does not hold what home makes from the database and keeps as files
(renders, essay inputs), and it is no cover for theft, fire, or a deletion, which reaches it
with the next hour.

`infra/database-copy/copy.sh` makes it, in a container of its own
(`infra/compose/database-copy.yml`), every hour:

1. Litestream says which finished files of its replica make a whole copy (`restore -dry-run`), and
   refuses if one is missing.
2. Those not yet held are copied to the volume `home-database-copy`, into a folder for the
   newest of Litestream's daily snapshots.
3. A new snapshot, so about once a day, is **proven**: the whole of it is restored to a file,
   SQLite checks that, and its rows are listed.
4. A folder over 71 hours old goes, if the newest proven one holds every row it does. It is
   restored once more to see that. If not, it is **set aside**.

## Invariants

- **It never opens the database, and tells Litestream nothing.** It reads finished files.
- **A folder stays 71 hours,** as the backup's own snapshots do (`infra/litestream/litestream.yml`;
  the owner, 2026-12-23: "yes, delete old backup copies after 71 hours"). So rows leave here as
  they leave the replica (docs/identity.md, invariant 9), and a mistake can be undone for as long.
- **Past that, no recording and no written record goes with it.** Every row it holds of the
  account's records that are only ever added to must be in the newest proven copy. That is every
  table with a `subject_id` that aborts an update (docs/schema.md, invariant 2), found in the
  database itself (`rows.sql`), so a new one is covered from its first day: recordings and what was
  heard in them, reflections, notes, Clock's records, conversations, answers. Study sessions
  (`sessions`) are held to it too, though they are rewritten in place: that each is there, not that
  it is its newest version (paulgsc/server#1717). A session the owner deleted is accounted for by
  its receipt in `session_deletion`, which says which and when and no more; a copy from before
  home left those lists no session, so one lost from it is not noticed. A row about a
  recording is accounted for by the receipt that it was deleted, which every deletion leaves
  (`voice_repo::delete`: a take deleted from My data or from what needs attention, and an interview
  retake let go at the week's close). So nothing the owner or home deletes as it should keeps a copy
  back. If a row is missing with no receipt (home began again with an empty database, or an older
  backup was put back), or it can't be told because the folder did not restore in three tries,
  proven or not, it is set aside (`before-…`) and stays until a person lets it go (the owner,
  2026-12-23: "yes, keep the previous copy until I remove it", server#1664). Deleting an account
  takes its records and their receipts, so it does that too: let that copy go for the deletion to be
  whole.
- **What it does not compare:** what is rewritten in place or deleted by its owner, so has no one
  right version (a week's draft, the shelf); what is under no account (the game
  feed, the call's weeks, cards essays' cut lists, the programs of Rust Rounds, home's own
  settings); and what a row says, only that it is there. A session deleted, made anew under its id
  and then lost is not missed: its receipt stands for it. A receipt accounts for every row about that
  recording, those a deletion leaves included. A row known by a number within something else (a
  revision, a conversation's event) that was lost, and whose number was given out again, is not
  missed. Whatever put an older database there lost other rows too, and one missed row is enough.
- **The last two proven stay, however old.** While Litestream takes no new snapshot, none follows
  the last, and it is proven once.
- **Inside a folder nothing is removed or written over.** A damaged snapshot, a file missing, no
  room, a list it can't read: the last proven one stays as it was.
- **It never fills the disk home runs from.** `LIMIT`, 60 GiB, bounds what the copies take: about
  four whole ones of 6 GB each on 2026-12-23, and what is written in between. `SPARE`, 20 GiB, is
  what it leaves free for all else that runs there (171 GB was free that day). Those set aside
  count, a whole copy each, and are never removed to make room. Short of either bound it copies
  nothing new, removes nothing, and `DatabaseCopyStale` tells. Restoring one also needs the
  database's size, 17 GB that day, for some minutes, about twice a day.
- **Nothing that failed is done over and over.** A snapshot that can't be read, or does not restore, is
  tried three times, an hour apart, and then no more until the next.
- **On the database's own drive it refuses**, by the device its folder is really on, since that is
  no second copy.
- **A recording may be on the data disk alone for up to about an hour.** A phone lets it go on
  home's word, not on this copy's. Decided with the session coordinating
  paulgsc/some-ui#4193, 2026-12-23.

What it can't see: a row that came after its day's folder was last looked at, and was gone again,
with no receipt, before the next look. A folder is looked at when it is proven, about once a day, or
later if that failed, and when it goes. In practice that is an older backup put back by hand, which
lacks the hours, or days if none could be proven, before it. README.md's steps for that set every
copy aside first, so nothing goes.

Held by `infra/database-copy/copy.test.sh`, which CI runs in the image home runs.

## What is told

| Alert | When |
|---|---|
| `DatabaseCopyStale` | for 3 hours no proven copy has held what the backup did, none was proven for 50 hours, or one past its time could not be looked at |
| `DatabaseCopyMissing` | nothing has said there is one for 3 hours |
| `DatabaseCopyAside` | a copy was set aside, until it is let go; one alert for each |

`docker logs database-copy` gives the reason, hour by hour. Whether the backup it copies keeps up
with the database is another question, `DatabaseBackupStale`'s.
STORAGE's last row shows the copy's age, when it was last proven, and what it takes.

**Killed for memory** (512 MiB; a 9.1 GiB database took 90 on 2026-12-24): the log says `Killed` and
"it does not restore … try 1 of 3", or stops in the middle; `docker inspect -f
'{{.State.OOMKilled}}' database-copy` may say `true`. Nothing is removed, and `DatabaseCopyStale`
tells within about 3 hours (`DatabaseCopyMissing`, if none was ever proven). `mem_limit` in
`infra/compose/database-copy.yml` is what to raise.

**"no room":** `docker exec database-copy sh -c 'du -sh /copy/*; ls /copy/*/proven'` shows what
takes it, and which are proven. Let go of one set aside, as below. If proving failed for days,
copies never proven can fill it: put right what the log says, then let go of the oldest of those, by
name, so that a new one fits. Or raise `LIMIT` in `copy.sh` if the disk has the room.

## When a copy was set aside

It holds a row home's database lacks, with no receipt that it was deleted. The alert names it, and
`docker logs database-copy` says of which records, and how many.

- **You deleted an account:** let it go, and the deletion is whole.
- **You put a backup back, or began again, on purpose:** let it go once the database home has now is
  confirmed good and you miss nothing.
- **A deploy just dropped or renamed one of those tables, or changed its key, its columns or its trigger:** its rows look lost. If
  the log names that table alone, let it go.
- **It names only `sessions` or `session_deletion`, and home was rolled back past the version that
  brought their receipts, or forward to it again:** the two versions list sessions differently, and
  what you deleted between left no receipt. Let it go, if home still has the sessions you know of.
- **It is a surprise:** restore it by its name, as below, and look.

Let go of that one, by its name:

```sh
docker exec database-copy rm -r /copy/before-...
```

## Restoring from it

When the data disk is lost, or its files are. Mount a disk where the old one was (`/mnt/storage` on
home on 2026-12-23), and from the checkout on home:

```sh
docker stop file-host litestream file-host-backup-watch database-copy
storage=/mnt/storage/...   # the folder the database is in: STORAGE in deploy/home/compose.sops.env
sudo mkdir -p "$storage" && sudo chown 10000:10001 "$storage"
image=$(jq -r '.services["database-copy"].image' deploy/home/release.json)
docker run --rm --user 10000:10001 --entrypoint sh \
  -v home-database-copy:/copy:ro -v "$storage":/out \
  -v "$PWD/infra/database-copy:/database-copy:ro" \
  "$image" /database-copy/restore.sh /copy /out/restored.db
```

It writes `restored.db` in that folder, checks it whole, and says what came out: which copy and from
when, how many recordings and the newest one's time, and which other copies there are. It takes the
newest that restores and lacks no row the newest proven one had, proven itself or not. **If it says
WARNING, another copy holds rows this one lacks:** home may have begun again before the disk was
lost. Restore that one instead, to another file: add its name at the end. No WARNING says nothing of
a copy that was never proven, nor of what a proven one took in after its proof: it only lists those
copies.

Put `restored.db` in place as README.md, "Deploying to home", does with one restored from the
replica: move aside the old `hopium.db`, its `-wal` and `-shm`, **and** `litestream/` and
`.hopium.db-litestream`, whatever is left of them. Litestream then begins a new replica, which
is copied like any other.

### The hours in between

If it says that something was left out, the files copied after that day's proof are damaged, or are
another database's. What was there up to an hour may still restore. List the files, and take one's
second number (16 digits), latest first:

```sh
docker run --rm --entrypoint sh -v home-database-copy:/copy:ro "$image" -c 'ls -l /copy/<folder>/ltx/*'
docker run --rm --user 10000:10001 -v home-database-copy:/copy:ro -v "$storage":/out \
  "$image" restore -integrity-check full -txid <those 16 digits> -o /out/hour.db file:///copy/<folder>
```
