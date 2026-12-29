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
mtga_log [--json [--format NAME] [--deck NAME]] [Player.log]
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
bottomed after a mulligan are gone; the seat whose turn that state says it is, when it is the player's, is
the play. The Hands column is how many cards that is, so `7 6 7` is a
mulligan to six in the second game; a game whose start the log does not hold, or a match it ends
partway through, shows fewer hands than games.

The cards are listed by name, sorted. Names come from the card database Arena keeps under
`~/Library/Application Support` (a SQLite file, read through the `sqlite3` command). The standalone
install and the Steam install each keep one, and one may be older than the other, so the most
recently modified is read (its time is asked of `stat`). A card the database does not know is listed
by its number (`#103489`), and when no database can be read a note says why and every card is a
number.

## Pasting into Log a Match

`--json` writes the matches that have ended as the JSON the paste box of the site's Log a
Match page reads, in place of the table: a list of match objects, in a paste of at most 20 matches
(the most the box takes), so a longer history is several pastes, each a list of its own and
separated by a blank line. Nothing else is printed, so the output can be copied or piped as it is.
A match pasted twice makes two drafts there, so paste what is new.

```json
[
  {
    "kind": "online",
    "format": "Standard",
    "opponent": "Bob",
    "date": "2026-01-02",
    "where": "arena",
    "bestOf": 3,
    "games": [
      {
        "result": "won",
        "first": "me",
        "myKept": 7,
        "hands": [
          {
            "kept": true,
            "cards": [{ "name": "Forest", "bottomed": false }, { "name": "Island", "bottomed": false }]
          }
        ]
      },
      { "result": "lost" }
    ]
  }
]
```

What each key is made from:

- `kind`: a match played by challenging a named player (the event `DirectGame`) is a
  `playtest`, which has no `where` or `bestOf`; any other event is an `online` match on Arena.
- `format`: from the event when it names one the site takes (`Ladder` and `Traditional_Ladder` are Standard,
  `Explorer_Ladder` and `Traditional_Explorer_Ladder` Pioneer), else the one given with `--format`. The
  site needs one, so when a match has neither, nothing is written and the error names the events
  that did not say. `--deck` names the saved list the matches were played with instead, and then the match carries
  the deck and no format (the list brings its own).
- `opponent`, `date`: the other player's name, and the day the match was first logged. The log writes the
  time month first (`1/2/2026`); a time written another way has no date, which the site fills with today.
- `bestOf`: 1 for a match of one game, else 3 (a best of three is not over before the second game).
- `games`: how each game ended for the player, in order. `first` is who was on the play, and
  `myKept` the size of the hand kept. `hands` is that hand, by card name, left out when no card database could
  be read. Mulligans, the opponent's hand sizes, sideboarding, notes and key cards are not in
  the log in a form this reads, so they are left for the draft.

A match that has not ended is left out, and the notes the table mode prints about backups and the
card database are not printed.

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
