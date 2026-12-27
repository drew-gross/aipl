# mtga_log

Lists the matches recorded in the log Magic: The Gathering Arena writes while it runs: when each
was first logged, who it was against, how it ended and its id. That is all it reads so far.

```sh
$ ./aipl run
+---------------------+----------+-------+--------+--------------------------------------+
| Started             | Opponent | Games | Result | Match id                             |
+=====================+==========+=======+========+======================================+
| 1/2/2026 9:47:21 PM | Bob      | WLW   | Won    | 5b0f4c52-0000-0000-0000-000000000001 |
| 1/3/2026 8:00:00 AM | Carol    |       |        | 5b0f4c52-0000-0000-0000-000000000002 |
+---------------------+----------+-------+--------+--------------------------------------+
```

## Usage

```
mtga_log [Player.log]
```

With no argument it reads `~/Library/Logs/Wizards Of The Coast/MTGA/Player.log`.

A match is found from the log's `MatchGameRoomStateChangedEvent` entries, two for each match: one
when it starts and one when it ends. The time is the one in the first entry that mentions it. The
opponent is the other of the two players the entry names, the player being the one the entry is
logged for (`Match to <user id>`). The result is the winner of the match as a whole, in the second
entry, as seen by that player: `Won`, `Lost` or `Drew`. The games are the game results in the same
entry, in the order played, one letter each (`W`, `L` or `D`): `WLW` is a match won by taking the
first and third game. Both are blank while the match is still going (or the log ends first).

Build a native binary with `./aipl build main.aipl`, and run the project's checks with
`./aipl check`.
