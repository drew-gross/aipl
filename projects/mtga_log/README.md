# mtga_log

Lists the matches recorded in the logs Magic: The Gathering Arena writes while it runs, and in the
copies this program keeps of them: when each was first logged, who it was against, how it ended and
its id, then the hand kept in each game.

```sh
$ ./aipl run
+---------------------+----------+-------+-------+--------+--------------------------------------+
| Started             | Opponent | Hands | Games | Result | Match id                             |
+=====================+==========+=======+=======+========+======================================+
| 1/2/2026 9:47:21 PM | Bob      | 7 6 7 | WLW   | Won    | 5b0f4c52-0000-0000-0000-000000000001 |
| 1/3/2026 8:00:00 AM | Carol    |       |       |        | 5b0f4c52-0000-0000-0000-000000000002 |
+---------------------+----------+-------+-------+--------+--------------------------------------+

1/2/2026 9:47:21 PM vs Bob
  Game 1: Forest, Forest, Forest, Island, Island, Llanowar Elves, Lightning Bolt
  Game 2: Forest, Forest, Island, Island, Llanowar Elves, Lightning Bolt
  Game 3: Forest, Forest, Forest, Island, Island, Llanowar Elves, Lightning Bolt
1/3/2026 8:00:00 AM vs Carol
```

## Usage

```
mtga_log [Player.log]
```

With no argument it reads `~/Library/Logs/Wizards Of The Coast/MTGA/Player.log`.

The matches of the backups (below) are listed with it, so the table is every match any kept log
holds, oldest first. A session's log can be read more than once (as `Player.log` and as its backup,
or a copy made while a match was still going and a later one), so the entries of a match are merged
by its id: the earliest time, the first opponent and result any names, the games of one that has
them and the most hands.

A match is found from the log's `MatchGameRoomStateChangedEvent` entries, two for each match: one
when it starts and one when it ends. The time is the one in the first entry that mentions it. The
opponent is the other of the two players the entry names, the player being the one the entry is
logged for (`Match to <user id>`). The result is the winner of the match as a whole, in the second
entry, as seen by that player: `Won`, `Lost` or `Drew`. The games are the game results in the same
entry, in the order played, one letter each (`W`, `L` or `D`): `WLW` is a match won by taking the
first and third game. Both are blank while the match is still going (or the log ends first).

The hands are the cards kept in each game, in the order played. A game starts with a full game
state whose stage is `GameStage_Start` (a full state later in a game is a reconnect, and does not
start another). The cards offered are the objects in the player's hand zone, a new seven after each
mulligan, and the hand kept is the hand zone in the first game state of turn 1, once the cards
bottomed after a mulligan are gone. The Hands column is how many cards that is, so `7 6 7` is a
mulligan to six in the second game; a game whose start the log does not hold, or a match it ends
partway through, shows fewer hands than games.

The cards are listed by name, sorted. Names come from the card database Arena keeps under
`~/Library/Application Support` (a SQLite file, read through the `sqlite3` command). The standalone
install and the Steam install each keep one, and one may be older than the other, so the most
recently modified is read (its time is asked of `stat`). A card the database does not know is listed
by its number (`#103489`), and when no database can be read a note says why and every card is a
number.

## Backups

Arena starts a new `Player.log` each time it runs, moves the old one to `Player-prev.log` and
deletes the `Player-prev.log` that was there, so a session's log lasts one more run of the game. Each
run of this program copies both to `~/Library/Application Support/mtga_log/logs`, one file for each
session, named for the time of its first entry (`Player 12-27-2026 7-33-57 PM.log`). A session still
being played is copied again once its log has grown, and a copy as long as the log is left alone. The
first copy of a log is announced (`mtga_log: backed up Player.log as ..`). The table is made from
the log named on the command line, or else `Player.log`, and every copy in that folder.

Build a native binary with `./aipl build main.aipl`, and run the project's checks with
`./aipl check`.
