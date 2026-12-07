# scenario_engine

What can be happening now in an NFL game, and what just happened, as
scenarios from the fixed set (`crates/game_scenarios`). Game Week Bites,
paulgsc/some-ui#2074, story GWB3 (requirements GW7, GW8, GW11).

```rust
offer(&game, &log, now, Mode::Standard, Watching::Unknown) -> Offer
```

- `game`: the teams, kickoff, status as of `now`, the next snap's
  `Situation`, the forecast, and the `Reading`: the team every game is read
  through (`SF`) and the side it wants to win (itself in its own game; in
  another, the side Playoff Delta's pieces want, `want` in
  `story::NextPiece`; `None` for a game that cannot move it).
- `log`: the play log as `game_feed_repo::log` reads it back
  (`nfl_feed::log::Entry`).
- `now`: the time, with the owner's UTC offset (it places Full mode's 8 AM).
- `Mode`: Light, Standard or Full: cards 2/4/6, "just happened" 1/2/3 kept
  60 s/90 s/3 min, pregame from 1 h/3 h/8 AM on game day before kickoff.
- `Watching`: the phone's flag for the game.

The `Offer` carries the live strip (clock, possession, down and distance,
score), the scenarios that fit the moment with a line each, most specific
first, "just happened" (recent plays as scenarios, with how long ago), and
`engine_version` with `catalog_version`. It serializes to JSON for GWB4's
socket; a scenario is written as its catalog id.

## The moment rules

One rule per catalog `Moment` (`src/rules.rs`). A rule's weight, kept
there, is its specificity; the offer lists the heaviest first, ties in
catalog order.

| Moment | Scenarios | On offer now when | "Just happened" from a play that |
| --- | --- | --- | --- |
| `pregame` | `pre.stakes`, `pre.weather`, `pre.injury-report`, `pre.venue` | the mode's window is open and no play is in the log (stakes only with a side wanted) | |
| `kickoff` | `pre.coin-toss` | 15 min before kickoff until the opening kickoff is in the log | is the opening kickoff |
| `opening-drive` | `in.first-drive` | the team with the ball is on its first possession of the game | ends a team's first possession |
| `lead-change` | `in.fell-behind` | the latest score put the side wanted behind, or back ahead, and at most 3 snaps followed | is that score |
| `third-and-long` | `in.third-long` | 3rd down, 7 or more to go | was snapped on one: converted or stopped |
| `fourth-down` | `in.fourth-down` | 4th down | was snapped on one: went for it, field goal, punted |
| `try` | `in.two-point` | the latest snap is a touchdown whose try is not in the log | is a touchdown |
| `snap` | `in.play-call` | any snap; 3rd or 4th and 2 or less, or 3 yards from the goal line, weighs more | was such a short-yardage call |
| `red-zone` | `in.red-zone` | inside the 20 | ended a trip inside the 20 |
| `two-minute` | `in.two-minute` | 2nd or 4th quarter, 2:00 or less | |
| `kick` | `in.kick` | the try is to come, or 4th down within a 57-yard field goal | is a field goal, or a missed extra point |
| `turnover`, `sack`, `penalty`, `injury` | `in.turnover`, `in.sack`, `in.penalty`, `in.injury` | never ahead of time | was an interception or lost fumble, a sack, a flag, a player hurt or back |
| `big-play` | `in.big-play` | never ahead of time | gained 20+, or was a turnover or a special-teams touchdown, by the big-play algebra (below) |
| `halftime` | `in.halftime` | from ESPN's end of the half until the second half's kickoff | |
| `onside-kick` | `in.onside-kick` | never ahead of time | was a kickoff ESPN calls onside, with who recovered it (ESPN's "recovered by", else the receivers) |
| `final` | `post.result`, `post.paths`, `post.pattern` | the game is final (paths only with a side wanted) | |
| `watching` | `you.*` | the game is final, a side is wanted, the result is not a tie, and the phone has said whether the owner watched | |

### The big-play algebra (#3048)

A big play in "just happened" carries a `BigPlay` beside its line: its
`size` (`big` 20+, `huge` 40+, `memorable` 60+), its `kind` (`pass`, `run`,
`kick-return`, `punt-return`, `interception-return`, `fumble-return`), `by`
(the side that gained: the returner's on a return, so a pick-six is the
defense's, never the offense's pass), `yards`, `scored`, and `good` (for the
side wanted; none without one). Sizes and kinds are `game_scenarios`'
closed enums, and the catalog dump lists them. A kick return is big from
`huge`: 20 to 39 yards is the ordinary one, out of the end zone to about
the 25 (`Kind::least`). `read::gain_by` reads which side gained and how far.

Any turnover (an interception, or a fumble lost, a muffed kick the kickers
recover included) and any special-teams touchdown (a kick, punt or
blocked-kick return) is a big play whatever its yards: big at least, and
bigger if its yards earn it (the owner, 2026-11-21, C967). A turnover on
downs is not one (the owner, C967 closed), nor is a field goal kicked,
made or missed: the kick stays out, and one run back is its kick return,
a missed one too (the owner, C1840). Everything else is big by its yards alone (D8). A blocked punt the
other side runs back is its punt return, a blocked field goal its kick
return (#3334), big from 20 yards as a blocked punt's is: a blocked kick
has no ordinary return for the kickoff's 40-yard bar (the owner, C1842).
The kickers' own recovery of their blocked kick gains nothing.

A kick is read against the kickers, since ESPN gives them the ball
(#1092): the returners' muff or fumble after the kick that the kickers
have at the end (the last "recovered by") is a turnover, the returners'
fumble lost, its return the kickers' and its unit their special teams',
both sides of it (the owner, C1841); a ball the returners kept, or a
blocked kick the other side ran back, is none. A turnover is read as the
play stood, like every other reading (#1093). ESPN's scoring-summary
texts ("50 Yd pass from …", "76 Yd Return of Blocked Field Goal (… Kick)")
give their yards, kind and distance, and carry their try (#1089).

A play is read as it stood. After a review that reversed it, only ESPN's
ruling after "REVERSED." counts, so a return touchdown taken back is not
big, and a pass reversed into an interception is. A fumble before the kick
(the punter's, a bad snap) is the kicking team's play from scrimmage, a
turnover only if the other side recovers it (ESPN marks it "(Aborted)").
A return touchdown under an accepted flag on the returners was not the
play. Whether it scored is read as it stood too.

A touchdown's try is not its play (#1103). ESPN writes the try into the
touchdown's own text ("extra point", "TWO-POINT CONVERSION", "kick is"), and
nothing after those words is read for the play: not a No-Play flag, a
fumble, an interception, a sack, a review, or the try's own yards. So a
60-yard run whose try was flagged is still a 60-yard run, and an
interception on the try is not a pick-six. Only the moments about the try
read it: `try`, `kick`, and a flag or an injury on it (`penalty`, `injury`).

### One ranked list, and what a bite is about (#3049)

`Offer::ranked` holds every scenario of the set once, for the phone's "what
was that about" list: the cards on offer now, exactly as `scenarios` lists
them (`now`); then the always plausible, what the game means for the paths
and whether it fits a pattern (`always`); then the rest in the set's order,
least plausible last but still pickable (`rest`). Code ranks it, never a
model.

Each entry carries its default unit (`game_scenarios::Unit`) and whose, the
team's code (`unit_side`), never ours or theirs (the phone reads that from
the side wanted, and a game with none still has a defense). Each play in
`just_happened` carries its own, read off that play, because one scenario
can be about two teams at once: NE's 4th down just happened while CHI's is
to come.

- a call (4th down, the try, the two-minute drill) is the deciding team's
  `coaching`; halftime is the side wanted's, or no one team's;
- a kick is the kicking team's `special-teams` (the scorer's, on a try); a
  kick or punt return, the returners';
- a score is the scorer's `offense`, or its `defense` or `special-teams`
  when it returned the ball; a lead change is the score that changed it,
  however many plays on;
- anything else in the game is, with a side wanted, its `offense` when it
  had the ball and its `defense` when the other team did; with none, the
  `offense` of the team with the ball.

On the list, what the moment's rule offers ahead goes by the snap to come.
What only ever just happened (a turnover, a flag, a sack, an injury, a lead
change, a big play) is the latest such play's default, and an onside kick
is the team that kicks off next: the latest onside kick's while nothing has
scored since, else the last scorer's. None before kickoff (until the log
holds the opening kickoff, whatever ESPN's state says) or after the final,
for a pregame, final or owner's scenario, or when the team it would name is
unknown. A play in "just happened" (and the moment log) keeps the unit read
off it after the final, a fact about the play (C1020). A unit with no side
is about no one team. Units are catalogue v2's
(C873): a bite said under catalogue 1 carries none. The owner can change
it with one tap; home keeps what the phone sends, once, with the bite.

A game ESPN calls over that was not completed (postponed or cancelled), with
no play in the log, offers nothing, and its strip says "Not played".

"Tuned in late" is offered when the owner started watching after kickoff
with the side wanted behind.

Every line and the strip come from `src/words.rs`, in the register of the
canvas board `Say it: what can be happening now`: "3rd and 8, down 4",
"1:52 left, 1 timeout", "NE, 4th and 2 at the CHI 43, up 6", "Flag on NE,
false start". A line about the team with the ball names it unless it is the
side wanted; a margin is that team's. Timeouts left are counted from the
log's timeout plays in the half.

## A game's moment log

```rust
moment_log(&game, &log, now) -> Vec<Logged>
```

Every play of the game in ESPN's order, each as every scenario it was, most
specific first within a play: a `Happened`, exactly as "just happened"
carries it at `now`, with the quarter and clock of its snap. "Just
happened" is one reading of it (the newest few, within the mode's window);
the log is the same rule (`rules::Cx::was`) over every play, with no window
and no count, so the two cannot disagree about a play (tested:
`just_happened_is_the_newest_of_the_log`). It is read in Full mode, which
only moves the pregame window, never what a play was. Which entries are big,
or have a bite beside them, is the reader's to choose: the engine serves the
log, not a policy. An entry's unit is read off its play, as in "just happened",
and is a fact about the play: it holds after the final too (C1020), where
the default for a new bite on the ranked list is the game's, none. One pass over the log, each play read against every scenario (a
few rules look back over the log, so it grows faster than the plays): about 3 ms
for the recorded game's 180 plays in a release build. `file_host` serves it
to the phone as `GET /games/:id/moments`.

## The next snap is not in the log

The log holds each play as it stood at its own snap, so the snap still to
come is not in it. `Game::situation` carries it; without one, the engine
offers nothing that needs the down (third and long, fourth down, red zone,
the opening drive, a play call, a field goal try) and the strip leaves
possession and the down out.

Live, it is ESPN's: `game_feed_repo::situation(conn, game, now)` reads it
from the newest summary home kept (`nfl_feed::situation`, paulgsc/server#570),
and `Situation::from(&live)` converts it. ESPN marks no team between a
kickoff or a score and the next snap, and then neither does the situation,
so the down rules wait for the snap after. A replay, which knows the next
play, passes `Situation::before(next)`. ESPN's timeouts left are carried by
`nfl_feed` but not read here: the two-minute line still counts them from the
log's timeout plays. ESPN's play text spells six teams otherwise than its header
(`HST` for HOU, `BLT` BAL, `ARZ` ARI, `CLV` CLE, `LA` LAR, `WAS` WSH);
`read::team` reads each as the header's, so a flag says "Flag on HOU".

## Which play a bite is about (#3040)

The reconciler (GWB7, `file_host`'s `reconcile`) matches each bite to a
play with three calls here:

```rust
on_offer(&game_then, &log, t, scenario) -> bool        // which offer the bite took
offered_said(&game_then, &log, offered, scenario) -> Said
its_play(&game, &log, now, scenario, said, bite_at, offered, window) -> Option<(Was, gap)>
```

A bite taken on an offer is said **before** its play when the moment's rule
offers the snap to come, and **after** it when the rule offers a play already
in the log. `rules::offered_said` has one arm per `Moment`, so a new moment
must say which. A bite from "just happened" is said after. One picked from
the whole set, or said first and mapped later, is `Either`: nothing says
which side of its play it was said on, so it takes the nearer in time of
the nearest accepted play before it and the first after it.

| Moment | An offered bite is said | Its play |
| --- | --- | --- |
| `third-and-long`, `fourth-down`, `snap`, `kick` on 4th down | before the snap (`BeforeTheSnap`) | the snap to come, if the rule accepts it; else none |
| `kickoff` | before the kickoff (`BeforeTheKickoff`) | the opening kickoff, however long after: it is offered up to a quarter hour ahead |
| `opening-drive`, `red-zone` | before the drive (`BeforeTheDrive`) | the first play the rule accepts from the snap to come on, in that possession, however long after |
| `kick` while a try is to come, `try`, `lead-change` | after (`After`) | the nearest the rule accepts at or before the bite (the try is written into its touchdown's own play) |
| the rest | never offered ahead of time, or about no one play | |

A possession is the snaps one team has in a row with no kickoff between
them, within one half (#1077): a kickoff (an onside kick the kickers get
back included) or the end of a half ends it even when the same team snaps
next, so a drive bite late in the 2nd quarter is never about the third's
score, and the drive after a recovered onside kick is not the first. A
snap in a different half from the last snap with a known period ends it
too, which matters when the log lacks both the kickoff and the half's end
(a snap ESPN gave no period keeps the last known half). All of overtime is
one half here, so regulation's end splits a drive, at the first overtime
snap with a known period, but an overtime period's break does not:
possession carries over it, as in the playoffs.

The snap to come is the first play from scrimmage (never a kickoff) that home
had not seen when the offer was on its screen and that no flag wiped out (a
false start replays the down). Its time must be within `window` of the
bite's start either side (a delayed broadcast can put it before); a drive's
end and the opening kickoff are not bounded by it. The gap is
the bite's start minus the play's time, so negative for a play after.

**BM5** (the promise #3040 declared): every bite said on an offer of the
snap to come is matched to that snap when its scenario's rule accepts it,
to none when the rule does not, and never to a play before it; every bite
offered on a drive to a play of that possession from the snap on; every
bite from just happened to the nearest play at or before it, and every bite
not tied to an offer to the nearer of the plays either side. Family: when a bite is said
relative to its snap, by the moment's rule. Proof: `tests/its_play.rs`, every
snap of the recorded game with every scenario offered before it in Full
mode, and every touchdown with its try to come. Tolerance: in
`reconcile::LAG` after home sees a snap, a scenario still on offer for the
next one (a play call, a drive) is read as the newer offer; nothing the bite
keeps says which the phone showed.

## Invariants

- **SE1: pure.** No I/O, no clock, no randomness: `now` is an argument, and
  the same arguments always give the same offer. The crate depends on
  `chrono`, `serde`, `game_scenarios` and `nfl_feed`, none of which does I/O.
- **SE2: replayable at any time.** An entry home saw after `now`, or of
  another game, is left out, and each play is read at its latest version
  seen by `now`; "just happened" counts from when home first saw a play. So
  the whole log replayed at a bite's time gives the offer the phone could
  have shown then (GWB7). Tested: `the_whole_log_at_a_time_offers_what_the_log_held_then`.
  **One exception, the matcher's** (C1843, paulgsc/server#1349): to find
  the snap an offer was about (`its_play`'s snap to come and opening
  kickoff), a play home first saw more than two minutes after ESPN's time
  for it (a backfill: home was down when it happened) counts as seen when
  home would have seen it had it been up, ESPN's time plus 20 s
  (`read::Seen::sighted`). Nothing that says what the phone was shown
  reads it, `could_be` included: a said-first proposal across an outage is
  refused, so the bite stays unmapped, never mislabelled. Tested:
  `a_bite_on_the_snap_to_come_across_an_outage_is_about_that_snap`.
- **SE3: one rule per moment.** Whether a scenario is offered is decided only
  by the rule for its catalog `Moment`, in `src/rules.rs`; a scenario added
  to the catalog with an existing moment is offered by that moment's rule.
- **SE4: the person's terms.** Every string in an offer comes from
  `src/words.rs`, and none says a field name, an id, `None`, or ESPN's
  spelling of a play type. Tested over every play of the recorded game in
  every mode: `every_line_is_in_the_persons_terms`.
- **SE5: read through one team.** Nothing that needs a side wanted (stakes,
  fell behind, paths, `you.*`) is offered for a game with none.
- **SE6: the try is not its touchdown's play.** No reading of a touchdown
  (whether it scored, its big play's kind, side, yards and size, a turnover,
  a sack, and every other moment but `try`, `kick`, `penalty` and `injury`)
  changes with what its try's text says. Family: each try outcome (made or
  missed, either kind; a No-Play flag on either side; a fumble either side
  recovers; an interception; a sack; a review that reversed it) after each
  touchdown (run, pass, kick, onside kick, punt, blocked-punt,
  blocked-field-goal, interception and fumble returns, big or not). Proof:
  `tests/moments.rs`' `the_try_never_changes_its_touchdowns_reading`, which
  reads each pair against the same touchdown with its try to come. The
  score is ESPN's, not the text's: a lead change reads the score after the
  play, which counts the try, and SE6 does not cover it.

## Tests replay a recorded game

`tests/replay.rs` replays NE at CHI (2026-10-22, `401873010`, GWB2's
recorded fixture in `crates/nfl_feed/testdata`) through the play log's own
rule as the poller would have kept it: a summary every 15 s, ESPN 5 s behind.
Before every snap, and 20 s after every play home saw, it takes the offer in
Standard mode, read through SF wanting CHI. It checks that every snap whose
own fields make it a moment has that moment's scenario on offer and the most
specific first, and that every play ESPN typed as an event shows up in "just
happened" as its scenario: the moments at least 7 times in 10 (the beta's
bar), the events at least 8 times in 10.

The whole replay is written to `testdata/replay-401873010.txt`, one line per
moment, so a rule change shows in its PR as the lines it changed on a real
game, and the owner can step through it. After a deliberate change, rebuild
it and read the diff:

```sh
BLESS_REPLAY=1 cargo test -p scenario_engine --test replay
```

Changing a rule or a line is a change to what a bite was offered under: bump
`ENGINE_VERSION` in the same change.
