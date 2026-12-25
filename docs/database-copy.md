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
4. If what comes does not plainly go on from that folder, the folder is **closed** as it is and a
   new one begins.
5. A closed folder is restored once more, within about two hours, and its rows are listed. If the
   newest proven one lacks a row of it, it is **set aside**. If not, it goes once it is over 71
   hours old.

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
  its receipt in `session_deletion`, which says which and when and no more. A copy proven before
  home left those lists only the sessions it had when it was closed, or none, so one lost before that
  is not noticed. A row about a recording is accounted for by the receipt that it was deleted, which every deletion leaves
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
- **It never judges what comes, only divides** (paulgsc/server#1715, call C2943). An older database
  put in place of home's, with Litestream's replica left where it was, would write itself into the
  day's folder, and what had come since the morning would go with it. From the outside that looks as
  a `VACUUM` or a restart does: Litestream (0.5.21) writes the whole database once more, in one file.
  So `copy.sh` does not try to tell them apart. A folder takes only what plainly goes on from it:
  every file it took is still in the backup (but for the smallest, which Litestream lets go once
  merged) and the same, by its size and its first 4 KiB; and no new one could be a whole database.
  Anything else, for whatever reason, begins a new folder of the same snapshot (`…-02`), with hard
  links to the files the two share. Where nothing was wrong that costs two restores, and room only for
  what is new, or for a whole database once more. A file is linked only if it is the same as the
  backup's, compared whole, so one that went bad here is taken anew.
- **At most 12 folders of one snapshot** (`MOST`), and one a pass. Then nothing more is copied until the
  next snapshot, and `DatabaseCopyStale` tells. None is removed to make way.
- **Those of the last two proven snapshots stay, however old.** While Litestream takes no new snapshot,
  none follows the last. Two folders of one snapshot share their files, so they are no two copies.
- **No version reads the lists of another that says other things in them** (`rows.sql`): they get other
  names, as when study sessions came (`rows2`, `last2`, `listed2`, for `rows`, `last`, `listed`). The old
  ones are left where they are, unread, and go with their folder; a version put back still has them.
  In the first hours the folder in use is proven again, and the closed ones are listed again, each as it
  last was. So a row lost from a folder before then, even earlier the same day, is not noticed unless
  an older folder still has it. None goes until
  two snapshots are proven with the new lists, so the oldest stay some hours longer, a day at most as a
  rule: about four whole ones of 6 GB (2026-12-23), well within `LIMIT`, unless Litestream wrote the
  whole database again many times in those days. If there is no room before then, see "no room",
  below. One already set aside is not listed again: `restore.sh` gives a WARNING that it can't read
  that one's list.
- **Inside a folder nothing is removed or written over,** and a linked file is the same bytes in each
  folder that has it: every file arrives under another name and is moved in. A damaged snapshot, a
  file missing, no room, a list it can't read: the last proven one stays as it was.
- **Damage in the backup spoils nothing that was good.** What came before it stays restorable. When a
  file that was copied is cut short in the backup, or loses its first bytes, the folder is closed, and
  `DatabaseCopyStale` tells after 3 hours unless the next one restores. Damage inside a file can go
  unseen for longer (below).
- **It never fills the disk home runs from.** `LIMIT`, 60 GiB, bounds what the copies take: about
  four whole ones of 6 GB each on 2026-12-23, and what is written in between; a file that folders share
  counts once. Each time Litestream writes the whole database again, the day takes as much again, and
  once more if it merges that file with others before midnight. `SPARE`, 20 GiB, is
  what it leaves free for all else that runs there (171 GB was free that day). Those set aside
  count, a whole copy each, and are never removed to make room. Short of either bound it copies
  nothing new, and `DatabaseCopyStale` tells; what is past its time still goes. Restoring one also needs the
  database's size, 17 GB that day, for some minutes, twice for each folder. Where the
  disk can't link, a new folder copies everything and is counted whole.
- **Nothing that failed is done over and over.** A snapshot that can't be read, or does not restore, is
  tried three times, an hour apart, and then no more until the next folder. A comparison that fails for
  a reason of its own is tried again each hour, and sets nothing aside.
- **On the database's own drive it refuses**, by the device its folder is really on, since that is
  no second copy.
- **A recording may be on the data disk alone for up to about an hour.** A phone lets it go on
  home's word, not on this copy's. Decided with the session coordinating
  paulgsc/some-ui#4193, 2026-12-23.

What it can't see:

- A row that came and was gone again, with no receipt, between two passes: within about an hour, or
  for as long as it copied nothing.
- An older `hopium.db` put in with the newer one's `-wal` left beside it. Litestream goes by the
  `-wal`, so it writes nothing whole, and the folder takes in a mix of the two databases. If a row
  that was there when the folder was proven is missing, the folder is set aside; one that came after
  that can go with it.
- A storage folder put back as it was within about half a minute of the last pass, or minutes while
  Litestream was writing the whole database. Until then its smallest files are not merged, and it
  lets those go soon after, so none is missed.
- A row deleted by hand from the database in use, that came after its folder was proven.
- Damage inside a file, its size as it was, unless it reaches the first 4 KiB of a file already copied.
  Comparing the copy's with the backup's does not say which is the good one; only reading it whole
  through Litestream does, and this does that only when it restores:
  - **In the folder in use,** damaged in the backup when it was copied, or gone bad on the copy's own
    disk since: the hours go on saying that the copy holds everything. It is seen when that folder is
    next restored, once a newer one is proven: up to about a day later while snapshots are daily, and
    not for as long as none is (`DatabaseCopyStale` tells of that after 50 hours). Until then nothing
    from that file on can be restored from it, and what came between its proof and that file only by
    hand ("The hours in between", below). If the file was there at the proof, `restore.sh` gives nothing of that folder,
    and by hand only what came before the file is to be had; if it is the snapshot, nothing. That is
    lost if the data disk dies meanwhile, or the database is replaced or loses it. Putting the backup
    right does not by itself mend that folder; the next one takes the file anew, or has no need of it.
    But either way it can mend itself, if the backup's is good or is put right: Litestream may still
    merge that one into a larger file, which is copied into the same folder and used in its place.
    A snapshot, or a whole database, already damaged when it was copied is seen at once, since its
    folder is restored then.
  - **In the backup alone, after it was copied:** the copy keeps the good one, and all of it can be
    restored. But if the day is divided while the backup is so, the new folder takes the damaged one
    and does not restore: `DatabaseCopyStale` tells after 3 hours, the folder before still gives what
    it held, and what comes after can be restored from the next folder, with the next daily snapshot
    as a rule.
- Any damage to a file of a folder that was closed and listed, a changed size too; only a file that is
  gone is seen. Restoring that folder shows it, and what it alone held is lost with it.
- A folder dated in the future, by a clock that was ahead, is not held against another until its date.
  If newer snapshots were copied meanwhile, then from that date until the next daily one nothing is
  copied, and `DatabaseCopyStale` tells; `restore.sh` gives that older one, with a WARNING if another
  holds rows it lacks; and those that do are then set aside, as below.

README.md's steps for putting an older backup back move the `-wal` away and set every copy aside
first, so nothing goes.

Held by `infra/database-copy/copy.test.sh`, whose parts (`copy.test/`) CI runs side by side in the
image home runs (`run-tests.sh`), on each pull request that changes what they read
(`scripts/test_inputs.py`).

## What is told

| Alert | When |
|---|---|
| `DatabaseCopyStale` | for 3 hours no proven copy has held what the backup did, none was proven for 50 hours, or a closed one could not be looked at |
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
The log's line gives both bounds: if what is free is what is short, free some, since `LIMIT` changes
nothing then. Just after a version that gave the lists other names, copies stay longer, so `LIMIT` can be
reached with nothing wrong: the log says "no room: it needs …" each hour, `DatabaseCopyStale` tells after 3
hours, and what was copied stays. That does not pass by itself before a second snapshot is proven, and
with no room none is: raise `LIMIT`.

## When a copy was set aside

It holds a row that the newest proven copy lacks, with no receipt that it was deleted, or it could not
be restored in three tries to see that. The alert names it, and `docker logs database-copy` says of
which records, and how many.

- **You deleted an account:** let it go, and the deletion is whole.
- **You put a backup back, or began again, on purpose:** let it go once the database home has now is
  confirmed good and you miss nothing.
- **A deploy just dropped or renamed one of those tables, or changed its key, its columns or its trigger:** its rows look lost. If
  the log names that table alone, let it go.
- **It names only `sessions`, and home was rolled back for a while to a version from before their
  receipts:** a session you deleted then left none. Let it go, if home still has the sessions you
  know of.
- **It could not be restored to see all it holds:** the backup was damaged for a while, or this disk is
  failing. If the log says so, none of the rows listed when it was proven is missing; what came after
  that is not known. Look when you can, before you let it go: restore it by its name, as below.
- **Home was just rolled back to a version from before divisions, and forward again:** that one copies
  into the day's first folder, so it can hold rows the next one was proven without. They are in the
  newest one all the same. Let it go once `restore.sh` gives them back.
- **Home's clock was wrong for a while, and then set right:** a copy is held against one that is dated later
  but is older, so it holds rows that one never had. Nothing is lost. Let it go
  once `restore.sh`, with no name, gives a copy that lacks nothing of it.
- **It is a surprise:** restore it by its name, as below, and look.

Let go of that one, by its name:

```sh
docker exec database-copy rm -r /copy/before-...
```

## Restoring from it

When the data disk is lost, or its files are. Mount a disk where the old one was (`/mnt/storage` on
home on 2026-12-23), and from the checkout on home (the scripts are those the container ran, not the
checkout's, which may be of another version: one can't read the lists of another, and may give an emptier
copy without a WARNING):

```sh
docker stop file-host litestream file-host-backup-watch database-copy
storage=/mnt/storage/...   # the folder the database is in: STORAGE in deploy/home/compose.sops.env
sudo mkdir -p "$storage" && sudo chown 10000:10001 "$storage"
image=$(docker inspect -f '{{.Config.Image}}' database-copy)
scripts=$(docker inspect -f '{{range .Mounts}}{{if eq .Destination "/database-copy"}}{{.Source}}{{end}}{{end}}' database-copy)
ls "$scripts/restore.sh"
docker run --rm --user 10000:10001 --entrypoint sh \
  -v home-database-copy:/copy:ro -v "$storage":/out \
  -v "$scripts:/database-copy:ro" \
  "$image" /database-copy/restore.sh /copy /out/restored.db
```

If the container is gone, or `ls` finds nothing, take both from the release home ran, before `docker run`:

```sh
release=~/.local/state/server-deploy/releases/$(jq -r .commit ~/.local/state/server-deploy/applied.json)
image=$(jq -r '.services["database-copy"].image' "$release/deploy/home/release.json")
scripts=$release/infra/database-copy
```

It writes `restored.db` in that folder, checks it whole, and says what came out: which copy and from
when, how many recordings and the newest one's time, and which other copies there are. It takes the
newest that restores and lacks no row the newest proven one had, proven itself or not. **If it says
WARNING, another copy holds rows this one lacks:** home may have begun again before the disk was
lost. Restore that one instead, to another file: add its name at the end. If it says instead that it
can't read what another holds, that one is no better for being named: keep this one, restore the other
beside it by its name, and compare how many recordings each has and the newest one's time. No WARNING says nothing of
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
